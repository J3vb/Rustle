//! Keep each account's calendars in step with its CalDAV server. Read-only:
//! Rustle downloads events, it does not change them (yet).

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use rustle_accounts::CredentialSource;
use rustle_domain::{Account, AuthKind, Provider};
use rustle_protocol::caldav::{DavClient, DavObject, RemoteCalendar};
use rustle_protocol::graph::{GRAPH_BASE, GraphClient};
use rustle_storage::Store;
use tracing::{debug, info, instrument, warn};

use crate::EngineError;
use crate::backend::MailBackend;

/// Key for the calendar server in the store's endpoint table.
pub const CALDAV: &str = "caldav";
/// After finding no calendar server, look again after this long.
pub const RETRY_MISSING_SECS: i64 = 7 * 24 * 60 * 60;

/// Talking to one account's calendar server.
#[async_trait]
pub trait DavSession: Send + Sync {
    async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, EngineError>;
    async fn list_calendars(&self, home: &str) -> Result<Vec<RemoteCalendar>, EngineError>;
    async fn list_events(&self, calendar: &str) -> Result<Vec<DavObject>, EngineError>;
    async fn fetch_events(&self, calendar: &str, urls: &[String]) -> Result<Vec<DavObject>, EngineError>;
}

#[async_trait]
impl DavSession for DavClient {
    async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, EngineError> {
        Ok(DavClient::find_calendar_home(self, start).await?)
    }
    async fn list_calendars(&self, home: &str) -> Result<Vec<RemoteCalendar>, EngineError> {
        Ok(DavClient::list_calendars(self, home).await?)
    }
    async fn list_events(&self, calendar: &str) -> Result<Vec<DavObject>, EngineError> {
        Ok(DavClient::list_events(self, calendar).await?)
    }
    async fn fetch_events(&self, calendar: &str, urls: &[String]) -> Result<Vec<DavObject>, EngineError> {
        Ok(DavClient::fetch_events(self, calendar, urls).await?)
    }
}

/// Where to start looking for the account's calendars. `None`: this account
/// has no calendar Rustle can reach this way.
pub fn start_url(account: &Account) -> Option<String> {
    let cfg = &account.config;
    let domain = cfg.email.rsplit_once('@').map(|(_, d)| d.trim().to_ascii_lowercase())?;
    match (cfg.provider, cfg.auth) {
        // Google's CalDAV only accepts browser sign-in, never app passwords.
        (Provider::Gmail, AuthKind::OAuth2) => {
            Some(format!("https://apidata.googleusercontent.com/caldav/v2/{}/user", cfg.email.trim()))
        }
        (Provider::Gmail, AuthKind::Password) => None,
        // Outlook calendars use Microsoft Graph, not CalDAV, and need browser sign-in.
        (Provider::Microsoft, AuthKind::OAuth2) => Some(format!("{GRAPH_BASE}/me")),
        (Provider::Microsoft, AuthKind::Password) => None,
        _ if domain.is_empty() => None,
        _ => Some(format!("https://{domain}/.well-known/caldav")),
    }
}

/// The hosts allowed to see the account's login during calendar sync.
///
/// Not the email domain's own web server: that is often run by someone else
/// than the mail provider. Instead the mail server's domain: `imap.example.org`
/// trusts `example.org` and its subdomains (like `dav.example.org`).
/// Discovery that starts elsewhere follows redirects without the login.
pub fn trusted_hosts(account: &Account) -> Vec<String> {
    match account.config.provider {
        Provider::Gmail => vec!["apidata.googleusercontent.com".into()],
        _ => vec![base_domain(&account.config.imap.host)],
    }
}

/// `imap.mail.example.org` → `example.org`; `mail.example.co.uk` → `example.co.uk`.
fn base_domain(host: &str) -> String {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host;
    }
    let labels: Vec<&str> = host.split('.').filter(|l| !l.is_empty()).collect();
    if labels.len() <= 2 {
        return labels.join(".");
    }
    // Two-part public suffixes like co.uk, com.au, ac.be.
    let second = labels[labels.len() - 2];
    let short_tld = labels[labels.len() - 1].len() == 2;
    let keep = if short_tld && matches!(second, "co" | "com" | "org" | "net" | "ac" | "gov" | "edu") { 3 } else { 2 };
    labels[labels.len() - keep..].join(".")
}

/// Outlook events are fetched this far back and ahead (repeats come expanded).
pub const GRAPH_DAYS_BACK: i64 = 180;
pub const GRAPH_DAYS_AHEAD: i64 = 365;

/// Microsoft Graph behind the same calendar-session interface as CalDAV.
/// Graph lists events with their content, so listing fills a cache that
/// `fetch_events` then reads from.
pub struct GraphSession {
    client: GraphClient,
    fetched: std::sync::Mutex<std::collections::HashMap<String, DavObject>>,
}

impl GraphSession {
    pub fn new(client: GraphClient) -> Self {
        Self { client, fetched: Default::default() }
    }
}

#[async_trait]
impl DavSession for GraphSession {
    async fn find_calendar_home(&self, _start: &str) -> Result<Option<String>, EngineError> {
        Ok(Some(self.client.home()))
    }
    async fn list_calendars(&self, _home: &str) -> Result<Vec<RemoteCalendar>, EngineError> {
        Ok(self.client.list_calendars().await?)
    }
    async fn list_events(&self, calendar: &str) -> Result<Vec<DavObject>, EngineError> {
        let now = chrono::Utc::now();
        let from = now - chrono::Duration::days(GRAPH_DAYS_BACK);
        let to = now + chrono::Duration::days(GRAPH_DAYS_AHEAD);
        let events = self.client.list_events(calendar, from, to).await?;
        let mut cache = self.fetched.lock().unwrap();
        Ok(events
            .into_iter()
            .map(|e| {
                let listed = DavObject { url: e.url.clone(), etag: e.etag.clone(), ics: None };
                cache.insert(e.url.clone(), e);
                listed
            })
            .collect())
    }
    async fn fetch_events(&self, _calendar: &str, urls: &[String]) -> Result<Vec<DavObject>, EngineError> {
        let cache = self.fetched.lock().unwrap();
        Ok(urls.iter().filter_map(|u| cache.get(u).cloned()).collect())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CalendarReport {
    pub calendars: usize,
    /// Event files downloaded because they were new or changed.
    pub fetched: usize,
    pub removed: usize,
}

impl CalendarReport {
    pub fn changed(&self) -> bool {
        self.fetched > 0 || self.removed > 0
    }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Sync the account's calendars. `Ok(None)` means the account has no calendar
/// server (or we looked recently and found none).
#[instrument(skip_all, fields(account = %account.id))]
pub async fn sync_calendars(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: &Account,
) -> Result<Option<CalendarReport>, EngineError> {
    sync_calendars_at(store, backend, credentials, account, now_secs()).await
}

pub async fn sync_calendars_at(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: &Account,
    now: i64,
) -> Result<Option<CalendarReport>, EngineError> {
    let known = store.dav_endpoint(account.id, CALDAV)?;
    if let Some(e) = &known
        && e.url.is_none()
        && now - e.checked_at < RETRY_MISSING_SECS
    {
        return Ok(None);
    }
    let Some(start) = start_url(account) else { return Ok(None) };
    let oauth = account.config.auth == AuthKind::OAuth2;
    let creds = match credentials.calendar_credentials(account).await {
        Ok(c) => c,
        // A token that can't be had for the calendar means: sign in again (and agree to calendar access).
        Err(e) if oauth => return Err(EngineError::Auth(format!("no calendar access: {e}"))),
        Err(e) => return Err(e.into()),
    };
    let dav = backend.dav(account, creds).await?;

    let home = match known.and_then(|e| e.url) {
        Some(url) => url,
        None => match dav.find_calendar_home(&start).await {
            Ok(Some(home)) => {
                info!("calendar server found");
                store.set_dav_endpoint(account.id, CALDAV, Some(&home), now)?;
                home
            }
            // Gmail and Outlook always have a calendar: a refusal means the sign-in lacks calendar access.
            Err(e) if e.is_auth() && oauth => return Err(e),
            other => {
                if let Err(e) = &other {
                    debug!(error = %e, "no calendar server");
                } else {
                    debug!("no calendar server");
                }
                store.set_dav_endpoint(account.id, CALDAV, None, now)?;
                return Ok(None);
            }
        },
    };

    let remote = dav.list_calendars(&home).await?;
    let keep: Vec<&str> = remote.iter().map(|c| c.url.as_str()).collect();
    store.remove_calendars_except(account.id, &keep)?;
    let mut report = CalendarReport { calendars: remote.len(), ..Default::default() };
    for cal in &remote {
        let id = store.upsert_calendar(account.id, &cal.url, &cal.name, cal.color.as_deref())?;
        if cal.ctag.is_some() && store.calendar_ctag(id)? == cal.ctag {
            continue;
        }
        let local = store.calendar_etags(id)?;
        let listed = dav.list_events(&cal.url).await?;
        let changed: Vec<String> =
            listed.iter().filter(|o| local.get(&o.url) != Some(&o.etag)).map(|o| o.url.clone()).collect();
        let gone: Vec<String> = local.keys().filter(|url| !listed.iter().any(|o| &o.url == *url)).cloned().collect();
        if !changed.is_empty() {
            for obj in dav.fetch_events(&cal.url, &changed).await? {
                match &obj.ics {
                    Some(ics) => {
                        store.upsert_calendar_object(id, &obj.url, &obj.etag, ics)?;
                        report.fetched += 1;
                    }
                    None => warn!("server sent an event without content"),
                }
            }
        }
        report.removed += store.delete_calendar_objects(id, &gone)?;
        store.set_calendar_ctag(id, cal.ctag.as_deref())?;
        debug!(fetched = changed.len(), removed = gone.len(), "calendar synced");
    }
    info!(calendars = report.calendars, fetched = report.fetched, removed = report.removed, "calendars synced");
    Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_domains() {
        assert_eq!(base_domain("imap.telenet.be"), "telenet.be");
        assert_eq!(base_domain("imap.mail.example.org"), "example.org");
        assert_eq!(base_domain("mail.example.co.uk"), "example.co.uk");
        assert_eq!(base_domain("example.org"), "example.org");
        assert_eq!(base_domain("127.0.0.1"), "127.0.0.1");
        assert_eq!(base_domain(""), "");
    }
}
