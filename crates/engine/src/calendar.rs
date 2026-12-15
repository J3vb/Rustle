//! Keep each account's calendars in step with its server (CalDAV or
//! Microsoft Graph), and send event changes made in Rustle.

use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use rustle_accounts::CredentialSource;
use rustle_calendar::{EventFields, new_event_ics, update_event_ics};
use rustle_domain::{Account, AccountId, AuthKind, CalendarId, Provider};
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
    /// Create an event in `calendar`, or change `existing`. `change_times`
    /// false keeps the times (repeating events). Returns what to store.
    async fn save_event(
        &self,
        calendar: &str,
        existing: Option<&DavObject>,
        fields: &EventFields,
        change_times: bool,
    ) -> Result<DavObject, EngineError>;
    /// Delete an event file. One that is gone already counts as deleted.
    async fn remove_event(&self, url: &str, etag: &str) -> Result<(), EngineError>;
}

/// A new, unique event id.
pub fn new_uid() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{nanos:x}-{:x}-{:x}@rustle", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed))
}

/// Where a new event file goes in a CalDAV calendar.
pub fn event_url(calendar: &str, uid: &str) -> String {
    let name: String = uid.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    format!("{}/{name}.ics", calendar.trim_end_matches('/'))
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
    async fn save_event(
        &self,
        calendar: &str,
        existing: Option<&DavObject>,
        fields: &EventFields,
        change_times: bool,
    ) -> Result<DavObject, EngineError> {
        let now = chrono::Utc::now();
        let (url, ics, etag) = match existing {
            Some(old) => (
                old.url.clone(),
                update_event_ics(old.ics.as_deref().unwrap_or_default(), fields, change_times, now),
                Some(old.etag.as_str()),
            ),
            None => {
                let uid = new_uid();
                (event_url(calendar, &uid), new_event_ics(&uid, fields, now), None)
            }
        };
        let etag = self.put_event(&url, &ics, etag).await?;
        // No etag back: store an empty one, so the next sync downloads the server's copy.
        Ok(DavObject { url, etag: etag.unwrap_or_default(), ics: Some(ics) })
    }
    async fn remove_event(&self, url: &str, etag: &str) -> Result<(), EngineError> {
        Ok(self.delete_event(url, Some(etag).filter(|e| !e.is_empty())).await?)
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

/// The hosts allowed to see the account's login during calendar and contacts sync:
/// the IMAP and SMTP servers themselves, and the hosts under the IMAP server's
/// domain (`imap.example.org` trusts `dav.example.org`).
///
/// Never the email domain's own website (`example.org`, `www.example.org`), where
/// discovery starts: that is often run by a web agency or a site builder, not by
/// the mail provider. Discovery asks there without the login and follows the redirect.
pub fn trusted_hosts(account: &Account) -> Vec<String> {
    match account.config.provider {
        Provider::Gmail => vec!["apidata.googleusercontent.com".into()],
        _ => {
            let imap = host_name(&account.config.imap.host);
            let mut hosts = vec![imap.clone(), host_name(&account.config.smtp.host)];
            if let Some(base) = registrable_domain(&imap) {
                hosts.push(format!("*.{base}"));
            }
            hosts.retain(|h| !h.is_empty());
            hosts.dedup();
            hosts
        }
    }
}

fn host_name(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// `imap.mail.example.org` → `example.org`; `mail.example.co.uk` → `example.co.uk`;
/// `mail.jan.me.uk` → `jan.me.uk`. Uses the public suffix list, so a domain that
/// anyone can register under (like `me.uk`) is never returned. None for an IP address.
fn registrable_domain(host: &str) -> Option<String> {
    if host.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    let domain = psl::domain_str(host)?;
    Some(domain.to_string())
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
    async fn save_event(
        &self,
        calendar: &str,
        existing: Option<&DavObject>,
        fields: &EventFields,
        change_times: bool,
    ) -> Result<DavObject, EngineError> {
        Ok(match existing {
            Some(old) => self.client.update_event(&old.url, fields, change_times).await?,
            None => self.client.create_event(calendar, fields).await?,
        })
    }
    async fn remove_event(&self, url: &str, _etag: &str) -> Result<(), EngineError> {
        Ok(self.client.delete_event(url).await?)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CalendarReport {
    pub calendars: usize,
    /// Event files downloaded because they were new or changed.
    pub fetched: usize,
    pub removed: usize,
    /// Calendars that could not be synced this round (logged, tried again next time).
    pub failed: usize,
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
        match sync_one_calendar(store, dav.as_ref(), account.id, cal).await {
            Ok((fetched, removed)) => {
                report.fetched += fetched;
                report.removed += removed;
            }
            // The login is the same for every calendar: stop and ask to sign in again.
            Err(e) if e.is_auth() => return Err(e),
            // One broken calendar must not stop the others; it is tried again next round.
            Err(e) => {
                report.failed += 1;
                warn!(calendar = %cal.name, error = %e, "calendar skipped");
            }
        }
    }
    info!(
        calendars = report.calendars,
        fetched = report.fetched,
        removed = report.removed,
        failed = report.failed,
        "calendars synced"
    );
    Ok(Some(report))
}

/// Bring one calendar up to date. Returns (downloaded, removed). The ctag is
/// only stored when everything worked, so a calendar cut off halfway is
/// looked at again in full next time.
#[instrument(skip_all, fields(calendar = %cal.name))]
async fn sync_one_calendar(
    store: &Store,
    dav: &dyn DavSession,
    account: AccountId,
    cal: &RemoteCalendar,
) -> Result<(usize, usize), EngineError> {
    let id = store.upsert_calendar(account, &cal.url, &cal.name, cal.color.as_deref())?;
    if cal.ctag.is_some() && store.calendar_ctag(id)? == cal.ctag {
        return Ok((0, 0));
    }
    let local = store.calendar_etags(id)?;
    let listed = dav.list_events(&cal.url).await?;
    let changed: Vec<String> =
        listed.iter().filter(|o| local.get(&o.url) != Some(&o.etag)).map(|o| o.url.clone()).collect();
    let gone: Vec<String> = local.keys().filter(|url| !listed.iter().any(|o| &o.url == *url)).cloned().collect();
    let mut fetched = 0;
    if !changed.is_empty() {
        for obj in dav.fetch_events(&cal.url, &changed).await? {
            match &obj.ics {
                Some(ics) => {
                    store.upsert_calendar_object(id, &obj.url, &obj.etag, ics)?;
                    fetched += 1;
                }
                None => warn!("server sent an event without content"),
            }
        }
    }
    let removed = store.delete_calendar_objects(id, &gone)?;
    store.set_calendar_ctag(id, cal.ctag.as_deref())?;
    debug!(fetched = changed.len(), removed = gone.len(), "calendar synced");
    Ok((fetched, removed))
}

/// A new or changed event, as the event form sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDraft {
    pub calendar: CalendarId,
    /// The stored event file being changed. `None`: a new event.
    pub url: Option<String>,
    pub fields: EventFields,
    /// False for repeating events: only the text changes, not the times.
    pub change_times: bool,
}

async fn open_calendar(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    calendar: CalendarId,
) -> Result<(rustle_domain::Calendar, Box<dyn DavSession>), EngineError> {
    let cal = store.calendar(calendar)?.ok_or_else(|| EngineError::Server("that calendar is gone".into()))?;
    let account = store.get_account(cal.account_id)?;
    let creds = match credentials.calendar_credentials(&account).await {
        Ok(c) => c,
        Err(e) if account.config.auth == AuthKind::OAuth2 => {
            return Err(EngineError::Auth(format!("no calendar access: {e}")));
        }
        Err(e) => return Err(e.into()),
    };
    let dav = backend.dav(&account, creds).await?;
    Ok((cal, dav))
}

fn stored(store: &Store, calendar: CalendarId, url: &str) -> Result<DavObject, EngineError> {
    let (etag, ics) = store
        .calendar_object(calendar, url)?
        .ok_or_else(|| EngineError::Server("that event is gone; it may have been deleted elsewhere".into()))?;
    Ok(DavObject { url: url.into(), etag, ics: Some(ics) })
}

/// Send a new or changed event to the server, then store it. Returns the account.
#[instrument(skip_all, fields(calendar = draft.calendar.0, new = draft.url.is_none()))]
pub async fn save_event(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    draft: &EventDraft,
) -> Result<AccountId, EngineError> {
    let (cal, dav) = open_calendar(store, backend, credentials, draft.calendar).await?;
    let existing = draft.url.as_deref().map(|u| stored(store, cal.id, u)).transpose()?;
    let saved = dav.save_event(&cal.url, existing.as_ref(), &draft.fields, draft.change_times).await?;
    if let Some(ics) = &saved.ics {
        store.upsert_calendar_object(cal.id, &saved.url, &saved.etag, ics)?;
    }
    // The calendar changed: the next sync looks at it again.
    store.set_calendar_ctag(cal.id, None)?;
    info!("event saved");
    Ok(cal.account_id)
}

/// Delete an event on the server, then locally. Returns the account.
#[instrument(skip_all, fields(calendar = calendar.0))]
pub async fn delete_event(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    calendar: CalendarId,
    url: &str,
) -> Result<AccountId, EngineError> {
    let (cal, dav) = open_calendar(store, backend, credentials, calendar).await?;
    let etag = store.calendar_object(cal.id, url)?.map(|(etag, _)| etag).unwrap_or_default();
    dav.remove_event(url, &etag).await?;
    store.delete_calendar_objects(cal.id, &[url.to_string()])?;
    store.set_calendar_ctag(cal.id, None)?;
    info!("event deleted");
    Ok(cal.account_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domains() {
        assert_eq!(registrable_domain("imap.telenet.be").as_deref(), Some("telenet.be"));
        assert_eq!(registrable_domain("imap.mail.example.org").as_deref(), Some("example.org"));
        assert_eq!(registrable_domain("mail.example.co.uk").as_deref(), Some("example.co.uk"));
        assert_eq!(registrable_domain("mail.jan.me.uk").as_deref(), Some("jan.me.uk"));
        assert_eq!(registrable_domain("mail.gemeente.gv.at").as_deref(), Some("gemeente.gv.at"));
        assert_eq!(registrable_domain("example.org").as_deref(), Some("example.org"));
        assert_eq!(registrable_domain("127.0.0.1"), None);
    }

    /// Security review finding 3: with IMAP at mail.example.be, the password went
    /// with the first discovery request to https://example.be, the company website.
    #[test]
    fn the_login_never_goes_to_the_email_domains_website() {
        let mut account = rustle_accounts::preset(Provider::Custom, "jan@example.be", "Jan");
        account.imap.host = "mail.example.be".into();
        account.smtp.host = "smtp.example.be".into();
        let account = Account { id: rustle_domain::AccountId(1), config: account };
        let trusted = trusted_hosts(&account);
        assert_eq!(trusted, ["mail.example.be", "smtp.example.be", "*.example.be"]);
        let ok = |h: &str| rustle_protocol::caldav::host_is_trusted(h, &trusted);
        assert!(!ok("example.be"), "where discovery starts");
        assert!(!ok("www.example.be"));
        assert!(ok("mail.example.be") && ok("dav.example.be"));
        assert!(!ok("attacker.be") && !ok("example.be.attacker.be"));

        let mut uk = account.clone();
        uk.config.imap.host = "mail.jan.me.uk".into();
        let trusted = trusted_hosts(&uk);
        assert!(!rustle_protocol::caldav::host_is_trusted("attacker.me.uk", &trusted), "me.uk is open to anyone");
    }

    #[test]
    fn new_event_files_get_safe_names() {
        assert_eq!(
            event_url("https://dav.example.org/cal/", "a1-b2@rustle"),
            "https://dav.example.org/cal/a1-b2_rustle.ics"
        );
        assert_eq!(event_url("https://dav.example.org/cal", "x/y"), "https://dav.example.org/cal/x_y.ics");
        assert_ne!(new_uid(), new_uid());
    }
}
