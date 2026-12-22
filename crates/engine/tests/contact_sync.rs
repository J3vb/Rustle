//! Contact sync against the in-memory fake server and loopback CardDAV.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{Account, Provider};
use rustle_engine::calendar::INCOMPLETE_HOLD_SECS;
use rustle_engine::contacts::{CARDDAV, CONTACTS_EVERY_SECS, RETRY_MISSING_SECS, sync_contacts_at};
use rustle_engine::fake::FakeBackend;
use rustle_storage::Store;

#[path = "contact_sync/carddav.rs"]
mod carddav;

struct Setup {
    store: Store,
    server: FakeBackend,
    creds: Arc<StoredCredentials>,
    account: Account,
}

fn setup() -> Setup {
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("debug").try_init();
    let store = Store::open_in_memory().unwrap();
    let id = store.insert_account(&preset(Provider::Custom, "me@example.org", "Me")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &std::process::id().to_string()).unwrap();
    Setup {
        account: store.get_account(id).unwrap(),
        store,
        server: FakeBackend::new(),
        creds: Arc::new(StoredCredentials::new(secrets, OAuthClients::default())),
    }
}

impl Setup {
    async fn sync_at(
        &self,
        now: i64,
    ) -> Result<Option<rustle_engine::contacts::ContactReport>, rustle_engine::EngineError> {
        sync_contacts_at(&self.store, &self.server, self.creds.as_ref(), &self.account, now).await
    }

    fn suggested(&self, q: &str) -> Vec<String> {
        self.store.suggest_addresses(q).unwrap().into_iter().map(|a| a.email).collect()
    }
}

#[tokio::test]
async fn contacts_are_downloaded_then_only_changes() {
    let s = setup();
    s.server.serve_contacts("https://dav.example.org/contacts/");
    s.server.put_contact("1", "Ann Janssens", &["ann@example.net"]);
    s.server.put_contact("2", "Bart Peeters", &["bart@example.net"]);
    let r = s.sync_at(1000).await.unwrap().expect("has an address book");
    assert_eq!((r.fetched, r.removed), (2, 0));
    assert_eq!(s.suggested("ann"), vec!["ann@example.net"]);
    assert_eq!(
        s.store.dav_endpoint(s.account.id, CARDDAV).unwrap().unwrap().url.as_deref(),
        Some("https://dav.example.org/contacts/")
    );

    assert!(s.sync_at(1000 + 60).await.unwrap().is_none(), "not again within half an hour");

    s.server.put_contact("1", "Ann Janssens", &["ann.j@example.net"]);
    s.server.delete_contact("2");
    let fetched_before = s.server.contacts_fetched();
    let r = s.sync_at(1000 + CONTACTS_EVERY_SECS).await.unwrap().unwrap();
    assert_eq!((r.fetched, r.removed), (1, 1));
    assert_eq!(s.server.contacts_fetched() - fetched_before, 1, "only the changed contact is downloaded");
    assert_eq!(s.suggested("ann"), vec!["ann.j@example.net"]);
    assert!(s.suggested("bart").is_empty());
}

#[tokio::test]
async fn no_address_book_is_remembered_for_a_week() {
    let s = setup();
    assert!(s.sync_at(1000).await.unwrap().is_none());
    s.server.serve_contacts("https://dav.example.org/contacts/");
    assert!(s.sync_at(1000 + CONTACTS_EVERY_SECS).await.unwrap().is_none(), "not looked again yet");
    assert!(s.sync_at(1000 + RETRY_MISSING_SECS).await.unwrap().is_some());
}

#[tokio::test]
async fn a_refusing_server_is_no_address_book_but_gmail_without_a_token_must_sign_in() {
    let s = setup();
    s.server.serve_contacts("https://dav.example.org/contacts/");
    s.server.reject_contacts_login(true);
    assert!(s.sync_at(1000).await.unwrap().is_none(), "some web server on the domain said no");
    assert_eq!(s.store.dav_endpoint(s.account.id, CARDDAV).unwrap().unwrap().url, None);

    let mut gmail = preset(Provider::Gmail, "me@gmail.com", "Me");
    gmail.auth = rustle_domain::AuthKind::OAuth2;
    let id = s.store.insert_account(&gmail).unwrap();
    let account = s.store.get_account(id).unwrap();
    let err = sync_contacts_at(&s.store, &s.server, s.creds.as_ref(), &account, 1000).await.unwrap_err();
    assert!(err.is_auth(), "{err}");
    assert_eq!(s.store.dav_endpoint(id, CARDDAV).unwrap(), None, "not remembered as 'no address book'");
}

#[tokio::test]
async fn a_moved_address_book_is_discovered_again() {
    check_moved_home(false).await;
}

#[tokio::test]
async fn a_forbidden_old_home_can_be_replaced_after_successful_discovery() {
    check_moved_home(true).await;
}

async fn check_moved_home(forbidden: bool) {
    let s = setup();
    s.server.serve_contacts("https://dav.example.org/old/");
    s.sync_at(1000).await.unwrap();
    let new = "https://dav.example.org/new/";
    s.server.serve_contacts(new);
    if forbidden {
        s.server.deny_old_contact_home();
    }
    s.server.put_contact("1", "Ann", &["ann@example.net"]);
    assert_eq!(s.sync_at(1000 + CONTACTS_EVERY_SECS).await.unwrap().unwrap().fetched, 1);
    assert_eq!(s.store.dav_endpoint(s.account.id, CARDDAV).unwrap().unwrap().url.as_deref(), Some(new));
}

#[tokio::test]
async fn a_moved_address_book_keeps_cached_contacts_until_its_new_home_is_read() {
    const OLD: &str = "https://dav.example.org/old/";
    const NEW: &str = "https://dav.example.org/new/";
    let s = setup();
    let account = s.account.id;
    let old_source = format!("{OLD}book/1.vcf");
    let moved_source = format!("{NEW}book/1.vcf");
    s.server.serve_contacts(OLD);
    s.server.put_contact(&old_source, "Ann", &["ann@example.net"]);
    assert_eq!(s.sync_at(1000).await.unwrap().unwrap().fetched, 1);
    assert_eq!(s.store.dav_endpoint(account, CARDDAV).unwrap().unwrap().url.as_deref(), Some(OLD));
    let previous = s.store.contact_etags(account).unwrap();

    s.server.serve_contact_homes(&[OLD, NEW]);
    s.server.delete_contact(&old_source);
    s.server.put_contact(&moved_source, "Ann", &["ann@example.net"]);
    s.server.break_contact_home(NEW, true);
    let now = 1000 + CONTACTS_EVERY_SECS;
    let failed = s.sync_at(now).await;
    assert_eq!(s.store.contact_etags(account).unwrap(), previous);
    assert_eq!(s.suggested("ann"), ["ann@example.net"]);
    assert!(failed.is_err());

    s.server.break_contact_home(NEW, false);
    let report = s.sync_at(now + CONTACTS_EVERY_SECS).await.unwrap().unwrap();
    assert_eq!((report.fetched, report.removed), (1, 1));
    let etags = s.store.contact_etags(account).unwrap();
    assert_eq!(etags.len(), 1);
    assert!(etags.contains_key(&moved_source));
    assert_eq!(s.suggested("ann"), ["ann@example.net"]);

    s.server.delete_contact(&moved_source);
    let report = s.sync_at(now + 2 * CONTACTS_EVERY_SECS).await.unwrap().unwrap();
    assert_eq!((report.fetched, report.removed), (0, 1));
    assert!(s.store.contact_etags(account).unwrap().is_empty());
    assert!(s.suggested("ann").is_empty());
}

/// Review of 22 December 2026, C2: one contact Rustle cannot read failed the
/// whole contact sync, every time. Now only that contact keeps its old copy.
#[tokio::test]
async fn an_unreadable_contact_is_skipped_and_the_rest_still_syncs() {
    let s = setup();
    s.server.serve_contacts("https://dav.example.org/contacts/");
    s.server.put_contact("1", "Ann Janssens", &["ann@example.net"]);
    s.server.put_contact("2", "Bart Peeters", &["bart@example.net"]);
    s.sync_at(1000).await.unwrap().unwrap();

    s.server.put_contact("1", "Ann Janssens", &["ann.j@example.net"]);
    s.server.spoil_contact("1", true);
    s.server.delete_contact("2");
    s.server.put_contact("3", "Cas Maes", &["cas@example.net"]);
    let mut now = 1000 + CONTACTS_EVERY_SECS;
    let r = s.sync_at(now).await.unwrap().unwrap();
    assert_eq!((r.fetched, r.removed, r.unreadable, r.missing), (1, 1, 1, 0));
    assert_eq!(s.suggested("ann"), vec!["ann@example.net"], "the last good copy stays");
    assert_eq!(s.suggested("cas"), vec!["cas@example.net"]);
    assert!(s.suggested("bart").is_empty(), "a removed contact still goes");
    assert!(s.sync_at(now + 60).await.unwrap().is_none(), "the usual half hour, not an error retry");

    s.server.spoil_contact("1", false);
    now += CONTACTS_EVERY_SECS;
    let r = s.sync_at(now).await.unwrap().unwrap();
    assert_eq!((r.fetched, r.removed, r.unreadable), (1, 0, 0));
    assert_eq!(s.suggested("ann"), vec!["ann.j@example.net"]);
}

/// A listed contact that the server does not hand over: the others are kept,
/// nothing is removed on the word of that list, and it is asked again sooner.
/// After a week of this Rustle follows the list anyway, so it has an end.
#[tokio::test]
async fn a_contact_that_never_arrives_holds_removals_back_for_a_week_at_most() {
    let s = setup();
    s.server.serve_contacts("https://dav.example.org/contacts/");
    s.server.put_contact("1", "Ann Janssens", &["ann@example.net"]);
    s.server.put_contact("2", "Bart Peeters", &["bart@example.net"]);
    s.sync_at(1000).await.unwrap().unwrap();

    s.server.put_contact("1", "Ann Janssens", &["ann.j@example.net"]);
    s.server.withhold_contact("1", true);
    s.server.delete_contact("2");
    s.server.put_contact("3", "Cas Maes", &["cas@example.net"]);
    let start = 1000 + CONTACTS_EVERY_SECS;
    let r = s.sync_at(start).await.unwrap().unwrap();
    assert_eq!((r.fetched, r.removed, r.unreadable, r.missing), (1, 0, 0, 1));
    assert_eq!(s.suggested("cas"), vec!["cas@example.net"], "what came is kept");
    assert_eq!(s.suggested("ann"), vec!["ann@example.net"]);
    assert_eq!(s.suggested("bart"), vec!["bart@example.net"], "nothing is removed yet");
    assert!(s.sync_at(start + 60).await.unwrap().is_none());
    let r = s.sync_at(start + 15 * 60).await.unwrap().expect("asked again after a quarter of an hour");
    assert_eq!((r.fetched, r.removed, r.missing), (0, 0, 1));

    let r = s.sync_at(start + INCOMPLETE_HOLD_SECS - 1).await.unwrap().unwrap();
    assert_eq!((r.removed, r.missing), (0, 1));
    let r = s.sync_at(start + INCOMPLETE_HOLD_SECS + 15 * 60).await.unwrap().unwrap();
    assert_eq!((r.removed, r.missing), (1, 1), "after a week the list is followed");
    assert!(s.suggested("bart").is_empty());
    assert_eq!(s.suggested("ann"), vec!["ann@example.net"], "the contact that never came keeps its copy");

    // Once it comes, the week starts over for a next time.
    s.server.withhold_contact("1", false);
    let later = start + INCOMPLETE_HOLD_SECS + 15 * 60 + CONTACTS_EVERY_SECS;
    let r = s.sync_at(later).await.unwrap().unwrap();
    assert_eq!((r.fetched, r.missing), (1, 0));
    assert_eq!(s.suggested("ann"), vec!["ann.j@example.net"]);
    s.server.withhold_contact("3", true);
    s.server.put_contact("3", "Cas Maes", &["cas.m@example.net"]);
    s.server.delete_contact("1");
    let r = s.sync_at(later + CONTACTS_EVERY_SECS).await.unwrap().unwrap();
    assert_eq!((r.removed, r.missing), (0, 1));
    assert_eq!(s.suggested("ann"), vec!["ann.j@example.net"]);
}
