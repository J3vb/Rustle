//! Keep a copy of each account's address book, for address suggestions.
//! Read-only: CardDAV for most servers, the People API for Gmail and
//! Microsoft Graph for Outlook. Synced at most every half hour.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use rustle_accounts::CredentialSource;
use rustle_domain::{Account, AuthKind, Provider};
use rustle_protocol::caldav::DavClient;
use rustle_protocol::contacts::{RemoteContact, parse_vcard};
use rustle_protocol::graph::{GRAPH_BASE, GraphClient};
use rustle_protocol::people::{PEOPLE_BASE, PeopleClient};
use rustle_storage::Store;
use tracing::{debug, info, instrument};

use crate::EngineError;
use crate::backend::MailBackend;

/// Key for the address book server in the store's endpoint table.
pub const CARDDAV: &str = "carddav";
/// Key for when contacts were last synced.
const SYNCED: &str = "contacts-synced";
/// Contacts sync at most this often.
pub const CONTACTS_EVERY_SECS: i64 = 30 * 60;
/// After finding no address book server, look again after this long.
pub const RETRY_MISSING_SECS: i64 = 7 * 24 * 60 * 60;

#[async_trait]
pub trait ContactSession: Send + Sync {
    /// The address book home, from the start address. `None`: there is none.
    async fn find_home(&self, start: &str) -> Result<Option<String>, EngineError>;
    /// Single-home providers can reuse their cached endpoint.
    async fn find_homes(&self, start: &str, cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        if let Some(home) = cached {
            return Ok(vec![home.to_owned()]);
        }
        Ok(self.find_home(start).await?.into_iter().collect())
    }

    /// Every contact as (source, etag).
    async fn contact_versions(&self, home: &str) -> Result<Vec<(String, String)>, EngineError>;

    async fn contact_versions_for_homes(&self, homes: &[String]) -> Result<Vec<(String, String)>, EngineError> {
        let mut versions = Vec::new();
        for home in homes {
            versions.extend(self.contact_versions(home).await?);
        }
        Ok(versions)
    }

    /// The contacts with these sources from the combined listing.
    async fn fetch_contacts(&self, sources: &[String]) -> Result<Vec<RemoteContact>, EngineError>;
}

/// Where to start looking for the account's address book.
pub fn start_url(account: &Account) -> Option<String> {
    let cfg = &account.config;
    let domain = cfg.email.rsplit_once('@').map(|(_, d)| d.trim().to_ascii_lowercase())?;
    match (cfg.provider, cfg.auth) {
        (Provider::Gmail, AuthKind::OAuth2) => Some(PEOPLE_BASE.into()),
        (Provider::Microsoft, AuthKind::OAuth2) => Some(format!("{GRAPH_BASE}/me")),
        (Provider::Gmail | Provider::Microsoft, AuthKind::Password) => None,
        _ if domain.is_empty() => None,
        _ => Some(format!("https://{domain}/.well-known/carddav")),
    }
}

/// CardDAV: remembers which address book each card is in.
pub struct CardDavSession {
    client: DavClient,
    books: Mutex<HashMap<String, String>>,
}

impl CardDavSession {
    pub fn new(client: DavClient) -> Self {
        Self { client, books: Default::default() }
    }
}

#[async_trait]
impl ContactSession for CardDavSession {
    async fn find_home(&self, start: &str) -> Result<Option<String>, EngineError> {
        Ok(self.client.find_addressbook_home(start).await?)
    }

    async fn find_homes(&self, start: &str, _cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        Ok(self.client.find_addressbook_homes(start).await?)
    }

    async fn contact_versions(&self, home: &str) -> Result<Vec<(String, String)>, EngineError> {
        self.contact_versions_for_homes(&[home.to_owned()]).await
    }

    async fn contact_versions_for_homes(&self, homes: &[String]) -> Result<Vec<(String, String)>, EngineError> {
        let mut out = Vec::new();
        let mut books = HashMap::new();
        let mut seen_books = std::collections::HashSet::new();
        for home in homes {
            for book in self.client.list_addressbooks(home).await? {
                if !seen_books.insert(book.clone()) {
                    continue;
                }
                for card in self.client.list_cards(&book).await? {
                    books.insert(card.url.clone(), book.clone());
                    out.push((card.url, card.etag));
                }
            }
        }
        *self.books.lock().unwrap_or_else(PoisonError::into_inner) = books;
        Ok(out)
    }

    async fn fetch_contacts(&self, sources: &[String]) -> Result<Vec<RemoteContact>, EngineError> {
        let mut by_book: HashMap<String, Vec<String>> = HashMap::new();
        {
            let books = self.books.lock().unwrap_or_else(PoisonError::into_inner);
            for s in sources {
                if let Some(book) = books.get(s) {
                    by_book.entry(book.clone()).or_default().push(s.clone());
                }
            }
        }
        let mut out = Vec::new();
        for (book, urls) in by_book {
            for card in self.client.fetch_cards(&book, &urls).await? {
                let (name, emails) = card.ics.as_deref().and_then(parse_vcard).ok_or_else(incomplete)?;
                out.push(RemoteContact { source: card.url, etag: card.etag, name, emails });
            }
        }
        Ok(out)
    }
}

/// Services that list whole contacts at once (Google, Graph): listing fills
/// a cache that `fetch_contacts` reads from.
pub struct ListedContacts {
    list: Box<dyn Fn() -> futures::future::BoxFuture<'static, Result<Vec<RemoteContact>, EngineError>> + Send + Sync>,
    cache: Mutex<HashMap<String, RemoteContact>>,
}

impl ListedContacts {
    pub fn google(token: String) -> Self {
        Self::new(move || {
            let token = token.clone();
            Box::pin(async move { Ok(PeopleClient::new(&token, PEOPLE_BASE)?.list_contacts().await?) })
        })
    }

    pub fn outlook(token: String) -> Self {
        Self::new(move || {
            let token = token.clone();
            Box::pin(async move { Ok(GraphClient::new(&token, GRAPH_BASE)?.list_contacts().await?) })
        })
    }

    fn new(
        list: impl Fn() -> futures::future::BoxFuture<'static, Result<Vec<RemoteContact>, EngineError>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self { list: Box::new(list), cache: Default::default() }
    }
}

#[async_trait]
impl ContactSession for ListedContacts {
    async fn find_home(&self, start: &str) -> Result<Option<String>, EngineError> {
        Ok(Some(start.to_string()))
    }

    async fn contact_versions(&self, _home: &str) -> Result<Vec<(String, String)>, EngineError> {
        let all = (self.list)().await?;
        let versions = all.iter().map(|c| (c.source.clone(), c.etag.clone())).collect();
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) =
            all.into_iter().map(|c| (c.source.clone(), c)).collect();
        Ok(versions)
    }

    async fn fetch_contacts(&self, sources: &[String]) -> Result<Vec<RemoteContact>, EngineError> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(sources.iter().filter_map(|s| cache.get(s).cloned()).collect())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContactReport {
    pub fetched: usize,
    pub removed: usize,
}

const FAILED: &str = "contacts_failed";
const FAILURE_RETRY_SECS: i64 = 15 * 60;

/// Sync the account's contacts if it is time. `Ok(None)`: not now, or the
/// account has no address book Rustle can reach.
#[instrument(skip_all, fields(account = %account.id))]
pub async fn sync_contacts_at(
    store: &Store,
    backend: &dyn MailBackend,
    credentials: &dyn CredentialSource,
    account: &Account,
    now: i64,
) -> Result<Option<ContactReport>, EngineError> {
    if recently_checked(store, account, now)? {
        return Ok(None);
    }
    let known = store.dav_endpoint(account.id, CARDDAV)?;
    if let Some(e) = &known
        && e.url.is_none()
        && now >= e.checked_at
        && now - e.checked_at < RETRY_MISSING_SECS
    {
        return Ok(None);
    }
    let Some(start) = start_url(account) else { return Ok(None) };
    let oauth = account.config.auth == AuthKind::OAuth2;
    let creds = match credentials.calendar_credentials(account).await {
        Ok(c) => c,
        Err(e) if oauth && crate::calendar::is_oauth_sign_in_error(&e) => {
            return Err(EngineError::Auth(format!("no contacts access: {e}")));
        }
        Err(e) => return Err(e.into()),
    };
    let session = backend.contacts(account, creds).await?;
    let cached = known.as_ref().and_then(|e| e.url.as_deref());
    let mut complete = true;
    let homes = match session.find_homes(&start, cached).await {
        Ok(homes) if !homes.is_empty() => homes,
        Err(e) if cached.is_some() && e.is_auth() => {
            credentials.invalidate(account.id);
            let _ = store.set_dav_endpoint(account.id, FAILED, None, now);
            return Err(e);
        }
        _ if cached.is_some() => {
            // The cached endpoint can still supply updates, never a complete set for removal.
            complete = false;
            cached.into_iter().map(str::to_owned).collect()
        }
        Err(e) if oauth => {
            if e.is_auth() {
                credentials.invalidate(account.id);
            }
            let _ = store.set_dav_endpoint(account.id, FAILED, None, now);
            return Err(e);
        }
        Ok(_) if matches!(account.config.provider, Provider::Gmail | Provider::Microsoft) => {
            debug!("address book discovery returned none; will retry");
            return Ok(None);
        }
        Err(e) if !e.is_auth() => {
            debug!(error = %e, "address book discovery failed temporarily; will retry");
            let _ = store.set_dav_endpoint(account.id, FAILED, None, now);
            return Ok(None);
        }
        _ => {
            debug!("no address book server");
            store.set_dav_endpoint(account.id, CARDDAV, None, now)?;
            return Ok(None);
        }
    };

    let result = async {
        let (homes, listed) = match session.contact_versions_for_homes(&homes).await {
            // A single cached endpoint may have moved. Never prune on a failed listing.
            Err(e) if complete && !oauth && homes.len() == 1 && homes.first().map(String::as_str) == cached => {
                let moved = match session.find_homes(&start, None).await {
                    Ok(found) if !found.is_empty() && found != homes => found,
                    Err(discovery) if !e.is_auth() => return Err(discovery),
                    _ => return Err(e),
                };
                let versions = session.contact_versions_for_homes(&moved).await?;
                info!("address book moved");
                (moved, versions)
            }
            other => (homes, other?),
        };
        let first = homes.first().map(String::as_str);
        if first != cached {
            store.set_dav_endpoint(account.id, CARDDAV, first, now)?;
        }
        apply_listing(store, account, session.as_ref(), listed, now, complete).await
    }
    .await;
    if let Err(e) = &result {
        if e.is_auth() {
            credentials.invalidate(account.id);
        }
        let _ = store.set_dav_endpoint(account.id, FAILED, None, now);
    }
    result
}

fn recently_checked(store: &Store, account: &Account, now: i64) -> Result<bool, EngineError> {
    for (key, interval) in [(SYNCED, CONTACTS_EVERY_SECS), (FAILED, FAILURE_RETRY_SECS)] {
        if let Some(last) = store.dav_endpoint(account.id, key)?
            && now >= last.checked_at
            && now - last.checked_at < interval
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn incomplete() -> EngineError {
    EngineError::Server("incomplete contact download, sync again".into())
}

async fn apply_listing(
    store: &Store,
    account: &Account,
    session: &dyn ContactSession,
    listed: Vec<(String, String)>,
    now: i64,
    complete: bool,
) -> Result<Option<ContactReport>, EngineError> {
    let local = store.contact_etags(account.id)?;
    let mut versions = HashMap::new();
    let mut changed = Vec::new();
    for (source, etag) in &listed {
        if let Some(previous) = versions.insert(source.as_str(), etag) {
            if previous != etag {
                return Err(incomplete());
            }
            continue;
        }
        if etag.trim().is_empty() || local.get(source) != Some(etag) {
            changed.push(source.clone());
        }
    }
    let gone: Vec<String> = local.keys().filter(|s| !versions.contains_key(s.as_str())).cloned().collect();
    let mut report = ContactReport::default();
    if !changed.is_empty() {
        let fetched = session.fetch_contacts(&changed).await?;
        let mut missing: std::collections::HashSet<_> = changed.iter().map(String::as_str).collect();
        if fetched.iter().any(|c| !missing.remove(c.source.as_str())) || !missing.is_empty() {
            return Err(incomplete());
        }
        for c in fetched {
            store.upsert_contact(account.id, &c.source, &c.etag, &c.name, &c.emails)?;
            report.fetched += 1;
        }
    }
    if !complete {
        // Retry discovery sooner. Unconfirmed removals stay visible meanwhile.
        store.set_dav_endpoint(account.id, FAILED, None, now)?;
        return Ok(Some(report));
    }
    report.removed = store.delete_contacts(account.id, &gone)?;
    let _ = store.forget_dav_endpoint(account.id, FAILED);
    store.set_dav_endpoint(account.id, SYNCED, None, now)?;
    info!(contacts = listed.len(), fetched = report.fetched, removed = report.removed, "contacts synced");
    Ok(Some(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_accounts::preset;

    #[tokio::test]
    async fn a_missing_card_prevents_pruning_and_empty_versions_are_refetched() {
        let store = Store::open_in_memory().unwrap();
        let id = store.insert_account(&preset(Provider::Gmail, "me@gmail.com", "Me")).unwrap();
        let account = store.get_account(id).unwrap();
        store.upsert_contact(id, "old", "", "Ann", &["old@example.org".into()]).unwrap();
        let session = ListedContacts::new(|| Box::pin(async { Ok(Vec::new()) }));
        let missing = vec![("unavailable".into(), "c1".into())];
        assert!(apply_listing(&store, &account, &session, missing, 1, true).await.is_err());
        assert!(store.contact_etags(id).unwrap().contains_key("old"));
        assert!(store.dav_endpoint(id, SYNCED).unwrap().is_none());

        let contact =
            RemoteContact { source: "old".into(), emails: vec!["new@example.org".into()], ..Default::default() };
        session.cache.lock().unwrap().insert("old".into(), contact);
        let listed = vec![("old".into(), String::new())];
        assert_eq!(apply_listing(&store, &account, &session, listed, 2, true).await.unwrap().unwrap().fetched, 1);
        assert_eq!(store.suggest_addresses("new").unwrap()[0].email, "new@example.org");
    }

    #[test]
    fn where_contacts_come_from() {
        let acc = |p, email: &str, auth| {
            let mut config = preset(p, email, "Me");
            config.auth = auth;
            Account { id: rustle_domain::AccountId(1), config }
        };
        assert_eq!(start_url(&acc(Provider::Gmail, "me@gmail.com", AuthKind::OAuth2)).as_deref(), Some(PEOPLE_BASE));
        assert_eq!(start_url(&acc(Provider::Gmail, "me@gmail.com", AuthKind::Password)), None);
        assert_eq!(
            start_url(&acc(Provider::Custom, "me@example.org", AuthKind::Password)).as_deref(),
            Some("https://example.org/.well-known/carddav")
        );
    }
}
