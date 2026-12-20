//! Keep each account's calendars in step with its server (CalDAV or
//! Microsoft Graph), and send event changes made in Rustle.

use std::sync::PoisonError;
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use rustle_accounts::CredentialSource;
use rustle_calendar::{Answer, EventFields, complete_calendar_file, new_event_ics, update_event_ics};
use rustle_domain::{Account, AccountId, AuthKind, CalendarId, Provider, folder_label};
use rustle_protocol::caldav::{DavClient, DavObject, RemoteCalendar};
use rustle_protocol::graph::{GRAPH_BASE, GraphClient};
use rustle_storage::Store;
use tracing::{debug, info, instrument, warn};

use crate::EngineError;
use crate::backend::MailBackend;

/// Key for the calendar server in the store's endpoint table.
pub const CALDAV: &str = "caldav";
/// Key for a calendar address the user typed (iCloud and other servers on
/// another domain than the mail).
pub const CALDAV_MANUAL: &str = "caldav-manual";
/// After finding no calendar server, look again after this long.
pub const RETRY_MISSING_SECS: i64 = 7 * 24 * 60 * 60;

/// Talking to one account's calendar server.
#[async_trait]
pub trait DavSession: Send + Sync {
    async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, EngineError>;
    async fn find_calendar_homes(&self, start: &str, cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        if let Some(home) = cached {
            return Ok(vec![home.to_owned()]);
        }
        Ok(self.find_calendar_home(start).await?.into_iter().collect())
    }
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
    /// Write a whole event file: a change (`etag` of the stored copy) or a new
    /// file (`None`, refused when one is there already). CalDAV only.
    async fn put_ics(&self, url: &str, ics: &str, etag: Option<&str>) -> Result<DavObject, EngineError> {
        let _ = (url, ics, etag);
        Err(EngineError::Server("this calendar takes no event files".into()))
    }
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
    async fn find_calendar_homes(&self, start: &str, _cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        Ok(DavClient::find_calendar_homes(self, start).await?)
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
    async fn put_ics(&self, url: &str, ics: &str, etag: Option<&str>) -> Result<DavObject, EngineError> {
        let etag = self.put_event(url, ics, etag).await?;
        Ok(DavObject { url: url.into(), etag: etag.unwrap_or_default(), ics: Some(ics.into()) })
    }
}

/// Check a calendar address the user typed. Empty means "find it myself".
/// Only https: the address gets the account's password.
pub fn check_calendar_address(text: &str) -> Result<Option<String>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let with_scheme = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let url = reqwest::Url::parse(&with_scheme).map_err(|_| "That is not a web address.".to_string())?;
    if url.scheme() != "https" {
        return Err("The address must start with https:// so your password stays private.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the user name and password out of the address.".into());
    }
    match url.host_str() {
        Some(h) if h.contains('.') || h == "localhost" => {}
        _ => return Err("The address needs a server name, like caldav.icloud.com.".into()),
    }
    Ok(Some(url.to_string()))
}

/// The calendar address the user typed for this account, if any.
pub fn calendar_address(store: &Store, account: AccountId) -> Result<Option<String>, EngineError> {
    Ok(store.dav_endpoint(account, CALDAV_MANUAL)?.and_then(|e| e.url))
}

/// Keep (or clear, with empty text) the calendar address the user typed. The
/// next sync looks for the calendars again from there. Returns what was stored.
#[instrument(skip_all, fields(account = %account))]
pub fn set_calendar_address(store: &Store, account: AccountId, text: &str) -> Result<Option<String>, String> {
    let url = check_calendar_address(text)?;
    let save = || -> Result<(), EngineError> {
        if calendar_address(store, account)? == url {
            return Ok(());
        }
        store.set_dav_endpoint(account, CALDAV_MANUAL, url.as_deref(), now_secs())?;
        // Forget what discovery found and the calendars of the old server, so
        // the next sync starts from the new address.
        store.forget_dav_endpoint(account, CALDAV)?;
        store.remove_calendars_except(account, &[])?;
        Ok(())
    };
    save().map_err(|e| format!("Could not save the calendar address: {e}"))?;
    info!(manual = url.is_some(), "calendar address saved");
    Ok(url)
}

/// Where to start looking for the account's calendars. `None`: this account
/// has no calendar Rustle can reach this way.
pub fn start_url(account: &Account) -> Option<String> {
    start_url_with(account, None)
}

/// Can this account use a calendar address the user typed? Not Gmail and
/// Outlook: their calendars always come from Google and Microsoft, and their
/// sign-in token must never go to another server.
pub fn takes_calendar_address(account: &Account) -> bool {
    !matches!(account.config.provider, Provider::Gmail | Provider::Microsoft)
}

/// Like `start_url`, with the address the user typed taking the lead.
pub fn start_url_with(account: &Account, manual: Option<&str>) -> Option<String> {
    let cfg = &account.config;
    if let Some(m) = manual
        && takes_calendar_address(account)
    {
        return Some(m.to_string());
    }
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

/// `trusted_hosts`, plus the host of a calendar address the user typed (only
/// an https address is ever stored) and its subdomains. Not its whole domain:
/// on shared hosting (`me.duckdns.org`) that would trust other people's
/// servers. iCloud is the one known exception: it sends each user on to
/// `pNN-caldav.icloud.com`, so every host under `icloud.com` is trusted.
pub fn trusted_hosts_with(account: &Account, manual: Option<&str>) -> Vec<String> {
    let mut hosts = trusted_hosts(account);
    if !takes_calendar_address(account) {
        return hosts;
    }
    let typed = manual.and_then(|m| reqwest::Url::parse(m).ok()).and_then(|u| u.host_str().map(host_name));
    if let Some(host) = typed.filter(|h| !h.is_empty()) {
        let email_domain = account.config.email.rsplit_once('@').map(|(_, d)| host_name(d));
        let below = if host == "icloud.com" || host.ends_with(".icloud.com") {
            Some("*.icloud.com".to_string())
        } else if psl::suffix_str(&host) == Some(host.as_str()) || email_domain.as_deref() == Some(host.as_str()) {
            // A name anyone can register under (`duckdns.org`), or the mail domain's own
            // website: only that host itself, never everything below it.
            None
        } else {
            Some(format!("*.{host}"))
        };
        for h in std::iter::once(host).chain(below) {
            if !hosts.contains(&h) {
                hosts.push(h);
            }
        }
    }
    hosts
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
        let mut cache = self.fetched.lock().unwrap_or_else(PoisonError::into_inner);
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
        let cache = self.fetched.lock().unwrap_or_else(PoisonError::into_inner);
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
            Some(old) => self.client.update_event(old, fields, change_times).await?,
            None => self.client.create_event(calendar, fields).await?,
        })
    }
    async fn remove_event(&self, url: &str, etag: &str) -> Result<(), EngineError> {
        Ok(self.client.delete_event(url, etag).await?)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CalendarReport {
    pub calendars: usize,
    /// Calendar additions, removals, renames and colour changes count even without events.
    pub calendars_changed: bool,
    /// Event files downloaded because they were new or changed.
    pub fetched: usize,
    pub removed: usize,
    /// Calendars that could not be synced this round (logged, tried again next time).
    pub failed: usize,
}

impl CalendarReport {
    pub fn changed(&self) -> bool {
        self.calendars_changed || self.fetched > 0 || self.removed > 0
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
    // The user saved another calendar address while this round ran: start
    // over from the new one (a few times at most).
    for _ in 0..3 {
        match sync_calendars_round(store, backend, credentials, account, now).await? {
            Round::Done(report) => return Ok(report),
            Round::AddressChanged => info!("calendar address changed during sync; starting over"),
        }
    }
    Ok(None)
}

enum Round {
    Done(Option<CalendarReport>),
    AddressChanged,
}

async fn sync_calendars_round(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: &Account,
    now: i64,
) -> Result<Round, EngineError> {
    let manual = calendar_address(store, account.id)?;
    let known = store.dav_endpoint(account.id, CALDAV)?;
    if let Some(e) = &known
        && e.url.is_none()
        && now - e.checked_at < RETRY_MISSING_SECS
    {
        return Ok(Round::Done(None));
    }
    let Some(start) = start_url_with(account, manual.as_deref()) else { return Ok(Round::Done(None)) };
    let manual = manual.filter(|_| takes_calendar_address(account));
    // The user may save another address while this sync waits on the network:
    // then nothing this sync found may be stored.
    let address_changed = || -> Result<bool, EngineError> {
        Ok(takes_calendar_address(account) && calendar_address(store, account.id)? != manual)
    };
    let oauth = account.config.auth == AuthKind::OAuth2;
    let creds = match credentials.calendar_credentials(account).await {
        Ok(c) => c,
        // Only missing/expired OAuth credentials require signing in again; transient network
        // errors propagate as ordinary failures without falsely prompting re-sign-in.
        Err(e) if oauth && is_oauth_sign_in_error(&e) => {
            return Err(EngineError::Auth(format!("no calendar access: {e}")));
        }
        Err(e) => return Err(e.into()),
    };
    let dav = backend.dav(account, creds, trusted_hosts_with(account, manual.as_deref())).await?;

    let cached = known.as_ref().and_then(|e| e.url.as_deref());
    let homes = match dav.find_calendar_homes(&start, cached).await {
        _ if address_changed()? => return Ok(Round::AddressChanged),
        Ok(homes) if !homes.is_empty() => homes,
        Ok(_) if cached.is_some() => return Err(EngineError::Server("calendar discovery incomplete".into())),
        Ok(_) if manual.is_some() => {
            return Err(EngineError::Server("no calendars found at the calendar address you typed".into()));
        }
        Ok(_) if !takes_calendar_address(account) => return Ok(Round::Done(None)),
        Err(e) if cached.is_some() || oauth || manual.is_some() => {
            if e.is_auth() {
                credentials.invalidate(account.id);
            }
            return Err(e);
        }
        Err(e) if !e.is_auth() => {
            debug!(error = %e, "calendar server discovery failed temporarily; will retry");
            return Ok(Round::Done(None));
        }
        _ => {
            debug!("no calendar server");
            store.set_dav_endpoint(account.id, CALDAV, None, now)?;
            return Ok(Round::Done(None));
        }
    };
    let mut remote = Vec::new();
    let mut seen = std::collections::HashMap::new();
    for home in &homes {
        let listing = dav.list_calendars(home).await.inspect_err(|e| {
            if e.is_auth() {
                credentials.invalidate(account.id);
            }
        })?;
        if address_changed()? {
            return Ok(Round::AddressChanged);
        }
        for cal in listing {
            if let Some(index) = seen.get(&cal.url) {
                if remote[*index] != cal {
                    return Err(EngineError::Server("conflicting calendar listings".into()));
                }
                continue;
            }
            seen.insert(cal.url.clone(), remote.len());
            remote.push(cal);
        }
    }
    let first = homes.first().map(String::as_str);
    if first != cached {
        store.set_dav_endpoint(account.id, CALDAV, first, now)?;
        if address_changed()? {
            store.forget_dav_endpoint(account.id, CALDAV)?;
            return Ok(Round::AddressChanged);
        }
    }
    let before = store.list_calendars(account.id)?;
    let mut report = CalendarReport { calendars: remote.len(), ..Default::default() };
    for cal in &remote {
        if address_changed()? {
            return Ok(Round::AddressChanged);
        }
        match sync_one_calendar(store, dav.as_ref(), account.id, cal, &address_changed).await {
            Ok(None) => return Ok(Round::AddressChanged),
            Ok(Some((fetched, removed))) => {
                report.fetched += fetched;
                report.removed += removed;
            }
            // The login is the same for every calendar: stop and ask to sign in again.
            Err(e) if e.is_auth() => {
                credentials.invalidate(account.id);
                return Err(e);
            }
            // One broken calendar must not stop the others; it is tried again next round.
            Err(e) => {
                report.failed += 1;
                warn!(calendar = %folder_label(&cal.name), error = %e, "calendar skipped");
            }
        }
    }
    // A moved calendar must be readable before we remove the copy at its old URL.
    if address_changed()? {
        return Ok(Round::AddressChanged);
    }
    if report.failed == 0 {
        let keep: Vec<&str> = remote.iter().map(|c| c.url.as_str()).collect();
        store.remove_calendars_except(account.id, &keep)?;
    }
    report.calendars_changed = before != store.list_calendars(account.id)?;
    info!(
        calendars = report.calendars,
        fetched = report.fetched,
        removed = report.removed,
        failed = report.failed,
        "calendars synced"
    );
    Ok(Round::Done(Some(report)))
}

/// True when an OAuth credential error means the user must sign in again (not a temporary network error).
pub(crate) fn is_oauth_sign_in_error(e: &rustle_accounts::AccountsError) -> bool {
    matches!(
        e,
        rustle_accounts::AccountsError::MissingSecret { .. }
            | rustle_accounts::AccountsError::OAuth(rustle_accounts::oauth::OAuthError::Expired(_))
    )
}

/// Bring one calendar up to date. Returns `Ok(None)` if the manual address changed mid-sync,
/// or `Ok(Some((downloaded, removed)))`. The ctag is only stored when everything worked.
#[instrument(skip_all, fields(calendar = %folder_label(&cal.name)))]
async fn sync_one_calendar(
    store: &Store,
    dav: &dyn DavSession,
    account: AccountId,
    cal: &RemoteCalendar,
    address_changed: &(dyn Fn() -> Result<bool, EngineError> + Sync),
) -> Result<Option<(usize, usize)>, EngineError> {
    if address_changed()? {
        return Ok(None);
    }
    let id = store.upsert_calendar(account, &cal.url, &cal.name, cal.color.as_deref())?;
    if cal.ctag.is_some() && store.calendar_ctag(id)? == cal.ctag {
        return Ok(Some((0, 0)));
    }
    let local = store.calendar_etags(id)?;
    let listed = dav.list_events(&cal.url).await?;
    if address_changed()? {
        return Ok(None);
    }
    let changed: Vec<String> =
        listed.iter().filter(|o| local.get(&o.url) != Some(&o.etag)).map(|o| o.url.clone()).collect();
    let listed_urls: std::collections::HashSet<&str> = listed.iter().map(|o| o.url.as_str()).collect();
    if listed_urls.len() != listed.len() || listed.iter().any(|o| o.url.is_empty() || o.etag.trim().is_empty()) {
        return Err(EngineError::Server("invalid calendar listing".into()));
    }
    let gone: Vec<String> = local.keys().filter(|url| !listed_urls.contains(url.as_str())).cloned().collect();
    let mut fetched = 0;
    if !changed.is_empty() {
        let events = dav.fetch_events(&cal.url, &changed).await?;
        if address_changed()? {
            return Ok(None);
        }
        // A missing, extra or duplicate resource makes the snapshot unsafe for removal.
        let mut wanted: std::collections::HashSet<_> = changed.iter().map(String::as_str).collect();
        if events.len() != changed.len()
            || events.iter().any(|o| {
                !wanted.remove(o.url.as_str())
                    || o.etag.trim().is_empty()
                    || !o.ics.as_deref().is_some_and(complete_calendar_file)
            })
        {
            return Err(EngineError::Server("incomplete calendar download".into()));
        }
        for obj in events {
            if let Some(ics) = &obj.ics {
                store.upsert_calendar_object(id, &obj.url, &obj.etag, ics)?;
                fetched += 1;
            }
        }
    }
    if address_changed()? {
        return Ok(None);
    }
    let removed = store.delete_calendar_objects(id, &gone)?;
    store.set_calendar_ctag(id, cal.ctag.as_deref())?;
    debug!(fetched, wanted = changed.len(), removed = gone.len(), "calendar synced");
    Ok(Some((fetched, removed)))
}

/// The exact file version and component that supplied the displayed fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTarget {
    pub url: String,
    pub etag: String,
    pub uid: String,
    pub recurrence_id: Option<rustle_calendar::EventTime>,
}

/// A new or changed event, as the event form sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventDraft {
    pub calendar: CalendarId,
    /// The stored event file being changed. `None`: a new event.
    pub target: Option<Box<EventTarget>>,
    /// Identifies this submission even if the form has since been closed.
    pub request: u64,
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
    // A web calendar lives on someone else's web server: never send it a
    // change, and never the account's login.
    if cal.web {
        return Err(EngineError::Server("a web calendar is read-only".into()));
    }
    let account = store.get_account(cal.account_id)?;
    let creds = match credentials.calendar_credentials(&account).await {
        Ok(c) => c,
        Err(e) if account.config.auth == AuthKind::OAuth2 && is_oauth_sign_in_error(&e) => {
            return Err(EngineError::Auth(format!("no calendar access: {e}")));
        }
        Err(e) => return Err(e.into()),
    };
    let manual = calendar_address(store, account.id)?;
    let dav = backend.dav(&account, creds, trusted_hosts_with(&account, manual.as_deref())).await?;
    Ok((cal, dav))
}

fn stored(store: &Store, calendar: CalendarId, target: &EventTarget) -> Result<(DavObject, bool), EngineError> {
    let (etag, ics) = store
        .calendar_object(calendar, &target.url)?
        .ok_or_else(|| EngineError::Server("that event is gone; it may have been deleted elsewhere".into()))?;
    if etag.trim().is_empty() || etag.trim() == "*" || etag != target.etag {
        return Err(EngineError::Server("the event changed somewhere else, sync and reopen it".into()));
    }
    let events = rustle_calendar::parse(&ics);
    let matches = events.iter().filter(|e| e.recurrence_id == target.recurrence_id).count();
    if matches != 1 || target.uid.is_empty() || events.iter().any(|e| e.uid != target.uid) {
        return Err(EngineError::Server("could not identify a single meeting in this calendar file".into()));
    }
    let repeats = events.iter().any(|e| e.rrule.is_some() || e.recurrence_id.is_some() || !e.rdates.is_empty());
    Ok((DavObject { url: target.url.clone(), etag, ics: Some(ics) }, repeats))
}

/// Send a new or changed event to the server, then store it. Returns the account.
#[instrument(skip_all, fields(calendar = draft.calendar.0, new = draft.target.is_none()))]
pub async fn save_event(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    draft: &EventDraft,
) -> Result<AccountId, EngineError> {
    let (cal, dav) = open_calendar(store, backend, credentials, draft.calendar).await?;
    let result = if let Some(target) = &draft.target {
        let (old, repeats) = stored(store, cal.id, target)?;
        if let Some(recurrence) = &target.recurrence_id {
            let changed = rustle_calendar::update_exception_ics(
                old.ics.as_deref().unwrap_or_default(),
                &target.uid,
                recurrence,
                &draft.fields,
                chrono::Utc::now(),
            )
            .ok_or_else(|| EngineError::Server("edit this exception in the original calendar".into()))?;
            dav.put_ics(&old.url, &changed, Some(&old.etag)).await
        } else {
            dav.save_event(&cal.url, Some(&old), &draft.fields, draft.change_times && !repeats).await
        }
    } else {
        dav.save_event(&cal.url, None, &draft.fields, draft.change_times).await
    };
    let saved = match result {
        Ok(s) => s,
        Err(e) => {
            if e.is_auth() {
                credentials.invalidate(cal.account_id);
            }
            return Err(e);
        }
    };
    if let Some(ics) = &saved.ics {
        store.upsert_calendar_object(cal.id, &saved.url, &saved.etag, ics)?;
    }
    // The calendar changed: the next sync looks at it again.
    store.set_calendar_ctag(cal.id, None)?;
    info!("event saved");
    Ok(cal.account_id)
}

/// What writing an invitation answer into the user's calendar did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnswerWritten {
    /// The meeting was in the calendar: it now carries the answer.
    Updated,
    /// The meeting was not there: it was added with the answer.
    Added,
    /// Nothing to do: declined and not there, or the server adds it by itself.
    Skipped,
    /// The calendar has a meeting with this id that does not fit the invitation
    /// (another organizer or start, or a newer version): it was left alone.
    NotMatching,
}

/// Keep the sender and identity that passed validation even after SMTP delivery.
pub(crate) struct QueuedReply {
    pub id: rustle_domain::OutboxId,
    pub key: String,
    pub sender: String,
}

/// After an invitation answer went out by mail: put the same answer in the user's
/// own calendar. Only for CalDAV servers other than Google's: Gmail and Outlook
/// keep invitations in their own calendar and would send a second answer.
/// The meeting already there gets the answer on the user's guest line, but only when
/// the invitation has the same organizer and start and is not older (another mail
/// cannot simply reuse the id of a real meeting); one that is not there is added to
/// the account's first calendar for an accept or maybe. An answer to one day of a
/// repeating meeting is left to the mail alone.
pub async fn write_invite_answer(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: AccountId,
    invite: &str,
    answer: Answer,
) -> Result<AnswerWritten, EngineError> {
    write_invite_answer_as(store, backend, credentials, account, invite, answer, None).await
}

#[instrument(skip_all, fields(account = account.0, answer = answer.as_str()))]
pub(crate) async fn write_invite_answer_as(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: AccountId,
    invite: &str,
    answer: Answer,
    reply: Option<&QueuedReply>,
) -> Result<AnswerWritten, EngineError> {
    let Some(inv) = rustle_calendar::read_invite(invite).filter(|i| i.method == rustle_calendar::Method::Request)
    else {
        return Err(EngineError::Server("not a meeting invitation".into()));
    };
    let acc = store.get_account(account)?;
    if matches!(acc.config.provider, Provider::Microsoft | Provider::Gmail) {
        debug!("this server keeps invitations itself; calendar left alone");
        return Ok(AnswerWritten::Skipped);
    }
    if inv.event.recurrence_id.is_some() {
        debug!("answer to one day of a repeating meeting; calendar left alone");
        return Ok(AnswerWritten::Skipped);
    }
    let mut me = vec![acc.config.email.trim().to_lowercase()];
    for alias in store.aliases(account)? {
        let addr = alias.email.trim().to_lowercase();
        if !addr.is_empty() && !me.contains(&addr) {
            me.push(addr);
        }
    }
    let Some(organizer) = inv.event.organizer.as_ref().map(|o| o.email.trim().to_lowercase()) else {
        debug!("invitation without an organizer; calendar left alone");
        return Ok(AnswerWritten::Skipped);
    };
    if me.contains(&organizer) {
        return Ok(AnswerWritten::Skipped);
    }
    // Two copies can list both addresses. Only the sender chosen for this copy
    // may change its guest line. Recheck ownership after waiting for a sync.
    let sender = reply.map(|r| r.sender.as_str());
    // Login may await a token refresh. Claim only the latest confirmed answer
    // just before either PUT, even if a replacement is still in the Outbox.
    let claim = || match reply {
        Some(r) => store.start_calendar_reply(account, &r.key, r.id),
        None => Ok(true),
    };
    let selected = me.into_iter().find(|email| {
        sender.is_none_or(|s| email.eq_ignore_ascii_case(s.trim()))
            && inv.event.attendees.iter().any(|a| a.who.email.eq_ignore_ascii_case(email))
    });
    let Some(selected) = selected else { return Ok(AnswerWritten::Skipped) };
    let me = [selected];
    let uid = inv.event.uid.clone();
    if let Some((calendar, url, etag, ics)) = store.event_by_uid(account, &uid)? {
        // Another mail could reuse the id of a real meeting: only the same organizer's
        // invitation for the same start, not older than what is stored, may change it.
        let events = rustle_calendar::parse(&ics);
        let stored = events.iter().find(|e| e.recurrence_id.is_none());
        let same = stored.is_some_and(|e| {
            e.organizer.as_ref().map(|o| o.email.trim().to_lowercase()).as_deref() == Some(organizer.as_str())
                && e.start == inv.event.start
                && inv.event.sequence >= e.sequence
                // A PUT must never change scheduling for another meeting in a bundled file.
                && events.iter().all(|other| other.uid == uid)
        });
        if !same {
            info!("the stored meeting with this id does not fit the invitation; calendar left alone");
            return Ok(AnswerWritten::NotMatching);
        }
        let Some(changed) = rustle_calendar::with_my_answer(&ics, &me, answer) else {
            info!("you are not a guest of this event; calendar left alone");
            return Ok(AnswerWritten::Skipped);
        };
        let (cal, dav) = open_calendar(store, backend, credentials, calendar).await?;
        if !claim()? {
            return Ok(AnswerWritten::Skipped);
        }
        let saved = match dav.put_ics(&url, &changed, Some(&etag)).await {
            Ok(s) => s,
            Err(e) => {
                if e.is_auth() {
                    credentials.invalidate(cal.account_id);
                }
                return Err(e);
            }
        };
        store.upsert_calendar_object(cal.id, &saved.url, &saved.etag, &changed)?;
        store.set_calendar_ctag(cal.id, None)?;
        info!("answer written into the calendar");
        return Ok(AnswerWritten::Updated);
    }
    if answer == Answer::Decline {
        debug!("declined and not in the calendar; nothing to add");
        return Ok(AnswerWritten::Skipped);
    }
    let Some(first) = store.list_calendars(account)?.into_iter().find(|c| !c.web) else {
        debug!("no calendar to add the meeting to");
        return Ok(AnswerWritten::Skipped);
    };
    let Some(ics) = rustle_calendar::invite_to_store(invite, &me, answer) else {
        info!("invitation not added: not a plain invitation for you, or it repeats too often");
        return Ok(AnswerWritten::Skipped);
    };
    let (cal, dav) = open_calendar(store, backend, credentials, first.id).await?;
    if !claim()? {
        return Ok(AnswerWritten::Skipped);
    }
    let saved = match dav.put_ics(&event_url(&cal.url, &uid), &ics, None).await {
        Ok(s) => s,
        Err(e) => {
            if e.is_auth() {
                credentials.invalidate(cal.account_id);
            }
            return Err(e);
        }
    };
    store.upsert_calendar_object(cal.id, &saved.url, &saved.etag, &ics)?;
    store.set_calendar_ctag(cal.id, None)?;
    info!("meeting added to the calendar");
    Ok(AnswerWritten::Added)
}

/// Delete an event on the server, then locally. Returns the account.
#[instrument(skip_all, fields(calendar = calendar.0))]
pub async fn delete_event(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    calendar: CalendarId,
    target: &EventTarget,
    series: bool,
) -> Result<AccountId, EngineError> {
    let (cal, dav) = open_calendar(store, backend, credentials, calendar).await?;
    let (old, repeats) = stored(store, cal.id, target)?;
    if target.recurrence_id.is_some() || repeats != series {
        return Err(EngineError::Server("deleting this file would affect the entire series".into()));
    }
    if let Err(e) = dav.remove_event(&old.url, &old.etag).await {
        if e.is_auth() {
            credentials.invalidate(cal.account_id);
        }
        return Err(e);
    }
    store.delete_calendar_objects(cal.id, &[old.url])?;
    store.set_calendar_ctag(cal.id, None)?;
    info!("event deleted");
    Ok(cal.account_id)
}

#[cfg(test)]
mod invite_tests;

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
    fn typed_calendar_addresses_are_checked() {
        assert_eq!(check_calendar_address("  "), Ok(None));
        assert_eq!(check_calendar_address("caldav.icloud.com").unwrap().as_deref(), Some("https://caldav.icloud.com/"));
        assert_eq!(
            check_calendar_address("https://dav.example.org/cal/me/").unwrap().as_deref(),
            Some("https://dav.example.org/cal/me/")
        );
        assert!(check_calendar_address("http://caldav.icloud.com/").is_err(), "no password over plain http");
        assert!(check_calendar_address("https://me:pw@caldav.icloud.com/").is_err());
        assert!(check_calendar_address("https://intranet/").is_err());
        assert!(check_calendar_address("not an address at all").is_err());
    }

    #[test]
    fn a_typed_calendar_address_is_trusted_by_its_domain_only() {
        let account =
            Account { id: AccountId(1), config: rustle_accounts::preset(Provider::Custom, "me@me.com", "Me") };
        let mut account = account;
        account.config.imap.host = "imap.mail.me.com".into();
        let base = trusted_hosts(&account);
        assert_eq!(trusted_hosts_with(&account, None), base);
        let mut icloud = base.clone();
        icloud.extend(["caldav.icloud.com".to_string(), "*.icloud.com".to_string()]);
        assert_eq!(trusted_hosts_with(&account, Some("https://caldav.icloud.com/")), icloud);
        // Another typed server: that host and its own subdomains, never its neighbours.
        let mut own = base.clone();
        own.extend(["me.duckdns.org".to_string(), "*.me.duckdns.org".to_string()]);
        assert_eq!(trusted_hosts_with(&account, Some("https://me.duckdns.org/dav/")), own);
        let trusted = trusted_hosts_with(&account, Some("https://me.duckdns.org/dav/"));
        assert!(rustle_protocol::caldav::host_is_trusted("me.duckdns.org", &trusted));
        assert!(!rustle_protocol::caldav::host_is_trusted("you.duckdns.org", &trusted));
        // Typed the shared name itself, or the mail domain: only that one host.
        assert_eq!(
            trusted_hosts_with(&account, Some("https://duckdns.org/")),
            [base.clone(), vec!["duckdns.org".to_string()]].concat()
        );
        assert_eq!(
            trusted_hosts_with(&account, Some("https://me.com/")),
            [base.clone(), vec!["me.com".to_string()]].concat()
        );
        assert_eq!(
            start_url_with(&account, Some("https://caldav.icloud.com/")).as_deref(),
            Some("https://caldav.icloud.com/")
        );
        let mut outlook = account.clone();
        outlook.config.provider = Provider::Microsoft;
        outlook.config.auth = AuthKind::OAuth2;
        assert!(
            start_url_with(&outlook, Some("https://x.example/")).unwrap().starts_with(GRAPH_BASE),
            "Outlook uses Graph"
        );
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
