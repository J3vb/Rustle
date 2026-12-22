//! CardDAV sync must reject ambiguous XML before pruning or advancing an ETag.

use std::time::Duration;

use rustle_accounts::{AccountsError, CredentialSource, Credentials};
use rustle_domain::{AccountId, AuthKind};
use rustle_engine::calendar::DavSession;
use rustle_engine::contacts::{ContactReport, ContactSession, FetchedContacts};
use rustle_engine::{EngineError, ImapBackend, MailBackend, MailSession};
use rustle_protocol::smtp::OutgoingMessage;
use tokio::net::TcpListener;

use super::*;

#[path = "../support/dav.rs"]
mod dav;

// Keep discovery and every subsequent request on the isolated listener.
struct LoopbackLogin;

#[async_trait::async_trait]
impl CredentialSource for LoopbackLogin {
    async fn credentials(&self, _account: &Account) -> Result<Credentials, AccountsError> {
        Ok(Credentials::OAuth2 { access_token: std::process::id().to_string() })
    }

    fn invalidate(&self, _account: AccountId) {}
}

struct LoopbackBackend(String);

#[async_trait::async_trait]
impl MailBackend for LoopbackBackend {
    async fn connect(&self, _: &Account, _: &Credentials) -> Result<Box<dyn MailSession>, EngineError> {
        unreachable!()
    }

    async fn send(&self, _: &Account, _: &Credentials, _: OutgoingMessage) -> Result<(), EngineError> {
        unreachable!()
    }

    async fn fetch_web(&self, _: &str) -> Result<(String, Vec<u8>), EngineError> {
        unreachable!()
    }

    async fn fetch_feed(&self, _: &str) -> Result<Vec<u8>, EngineError> {
        unreachable!()
    }

    async fn unsubscribe_one_click(&self, _: &str) -> Result<(), EngineError> {
        unreachable!()
    }

    async fn dav(&self, _: &Account, _: Credentials, _: Vec<String>) -> Result<Box<dyn DavSession>, EngineError> {
        unreachable!()
    }

    async fn contacts(&self, account: &Account, creds: Credentials) -> Result<Box<dyn ContactSession>, EngineError> {
        let inner = ImapBackend.contacts(account, creds).await?;
        Ok(Box::new(LoopbackContacts { start: self.0.clone(), inner }))
    }
}

struct LoopbackContacts {
    start: String,
    inner: Box<dyn ContactSession>,
}

#[async_trait::async_trait]
impl ContactSession for LoopbackContacts {
    async fn find_home(&self, _start: &str) -> Result<Option<String>, EngineError> {
        self.inner.find_home(&self.start).await
    }

    async fn find_homes(&self, _start: &str, cached: Option<&str>) -> Result<Vec<String>, EngineError> {
        self.inner.find_homes(&self.start, cached).await
    }

    async fn contact_versions(&self, home: &str) -> Result<Vec<(String, String)>, EngineError> {
        self.inner.contact_versions(home).await
    }

    async fn contact_versions_for_homes(&self, homes: &[String]) -> Result<Vec<(String, String)>, EngineError> {
        self.inner.contact_versions_for_homes(homes).await
    }

    async fn fetch_contacts(&self, sources: &[String]) -> Result<FetchedContacts, EngineError> {
        self.inner.fetch_contacts(sources).await
    }
}

const BOOK: &str = "<propstat><prop><resourcetype><collection/><c:addressbook/></resourcetype></prop>
    <status>HTTP/1.1 200 OK</status></propstat>
    <propstat><prop><displayname/></prop><status>HTTP/1.1 404 Missing</status></propstat>";
const NEW: &str = "BEGIN:VCARD\nVERSION:3.0\nFN:Test\nEMAIL:new@example.org\nEND:VCARD\n";

async fn serve(server: &TcpListener, book: &str, etag: &str, data: Option<&str>) {
    let discovery = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
        <response><href>/discovery/</href><propstat><prop>
         <c:addressbook-home-set><href>/empty/</href><href>/home/</href></c:addressbook-home-set>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#;
    dav::reply(server, "PROPFIND /discovery/ ", "addressbook-home-set", discovery).await;
    let empty = r#"<multistatus xmlns="DAV:"><response><href>/empty/</href>
        <propstat><prop><resourcetype><collection/></resourcetype></prop>
         <status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
    dav::reply(server, "PROPFIND /empty/ ", "resourcetype", empty).await;
    serve_book(server, book, etag, data).await;
}

async fn serve_book(server: &TcpListener, book: &str, etag: &str, data: Option<&str>) {
    let books = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
          <response><href>/home/</href><propstat><prop><resourcetype><collection/></resourcetype></prop>
           <status>HTTP/1.1 200 OK</status></propstat></response>
          <response><href>/home/book/</href>{book}</response>
        </multistatus>"#
    );
    dav::reply(server, "PROPFIND /home/ ", "resourcetype", &books).await;
    let Some(data) = data else { return };
    let cards = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
          <response><href>/home/book/</href>{BOOK}</response>
          <response><href>/home/book/1.vcf</href><propstat><prop><resourcetype/><getetag>{etag}</getetag></prop>
           <status>HTTP/1.1 200 OK</status></propstat></response>
        </multistatus>"#
    );
    dav::reply(server, "PROPFIND /home/book/ ", "getetag", &cards).await;
    let reply = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
          <response><href>/home/book/1.vcf</href><propstat><prop>
           <getetag>{etag}</getetag><c:address-data>{data}</c:address-data>
          </prop><status>HTTP/1.1 200 OK</status></propstat></response>
        </multistatus>"#
    );
    dav::reply(server, "REPORT /home/book/ ", "/home/book/1.vcf", &reply).await;
}

async fn sync(
    s: &Setup,
    server: &TcpListener,
    now: i64,
    book: &str,
    etag: &str,
    data: Option<&str>,
) -> Result<Option<ContactReport>, EngineError> {
    let backend = LoopbackBackend(format!("http://{}/discovery/", server.local_addr().unwrap()));
    let sync = sync_contacts_at(&s.store, &backend, &LoopbackLogin, &s.account, now);
    let run = async { tokio::join!(sync, serve(server, book, etag, data)) };
    tokio::time::timeout(Duration::from_secs(10), run).await.unwrap().0
}

async fn check_retry(book: &str, data: Option<&str>) {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    s.account.config.auth = AuthKind::OAuth2;
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home = format!("http://{}/home/", server.local_addr().unwrap());
    let source = format!("{home}book/1.vcf");
    let id = s.account.id;
    s.store.set_dav_endpoint(id, CARDDAV, Some(&home), 1000).unwrap();
    s.store.upsert_contact(id, &source, "v1", "Test", &["old@example.org".into()]).unwrap();
    let previous = s.store.contact_etags(id).unwrap();

    let result = sync(&s, &server, 1100, book, "v2", data).await;
    assert!(matches!(result, Err(EngineError::Server(e)) if e.contains("incomplete address book response")));
    assert_eq!(s.store.contact_etags(id).unwrap(), previous);
    assert_eq!(s.suggested("test"), vec!["old@example.org"]);

    let retry = sync(&s, &server, 1100 + CONTACTS_EVERY_SECS, BOOK, "v2", Some(NEW)).await.unwrap().unwrap();
    assert_eq!((retry.fetched, retry.removed), (1, 0));
    assert_eq!(s.store.contact_etags(id).unwrap()[&source], "v2");
    assert_eq!(s.suggested("test"), vec!["new@example.org"]);
}

#[tokio::test]
async fn conflicting_resource_type_statuses_preserve_stored_contacts() {
    let folder = "<propstat><prop><resourcetype><collection/></resourcetype></prop>
        <status>HTTP/1.1 200 OK</status></propstat>";
    let denied = "<propstat><prop><resourcetype/></prop><status>HTTP/1.1 403 Forbidden</status></propstat>";
    check_retry(&format!("{folder}{denied}"), None).await;
    check_retry(&format!("{denied}{folder}"), None).await;
}

/// Changed on purpose after the review of 22 December 2026 (C2): this card
/// used to fail the whole contact sync, every time. Now only the card is
/// skipped: it keeps its old version and text, and is asked again.
#[tokio::test]
async fn two_cards_in_one_property_do_not_advance_the_etag() {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    s.account.config.auth = AuthKind::OAuth2;
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home = format!("http://{}/home/", server.local_addr().unwrap());
    let source = format!("{home}book/1.vcf");
    let id = s.account.id;
    s.store.set_dav_endpoint(id, CARDDAV, Some(&home), 1000).unwrap();
    s.store.upsert_contact(id, &source, "v1", "Test", &["old@example.org".into()]).unwrap();
    let previous = s.store.contact_etags(id).unwrap();

    let old = NEW.replace("new@example.org", "old@example.org");
    let report = sync(&s, &server, 1100, BOOK, "v2", Some(&format!("{old}{NEW}"))).await.unwrap().unwrap();
    assert_eq!((report.fetched, report.removed, report.unreadable, report.missing), (0, 0, 1, 0));
    assert_eq!(s.store.contact_etags(id).unwrap(), previous);
    assert_eq!(s.suggested("test"), vec!["old@example.org"]);

    let retry = sync(&s, &server, 1100 + CONTACTS_EVERY_SECS, BOOK, "v2", Some(NEW)).await.unwrap().unwrap();
    assert_eq!((retry.fetched, retry.removed, retry.unreadable), (1, 0, 0));
    assert_eq!(s.store.contact_etags(id).unwrap()[&source], "v2");
    assert_eq!(s.suggested("test"), vec!["new@example.org"]);
}

#[tokio::test]
async fn split_etags_preserve_the_suffix_and_detect_a_changed_card() {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    s.account.config.auth = AuthKind::OAuth2;
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home = format!("http://{}/home/", server.local_addr().unwrap());
    let source = format!("{home}book/1.vcf");
    let id = s.account.id;
    s.store.set_dav_endpoint(id, CARDDAV, Some(&home), 1000).unwrap();
    let mut now = 1100;
    for (version, email) in [(1, "old@example.org"), (2, "new@example.org")] {
        let etag = format!(r#""v<!-- part -->{version}""#);
        let card = NEW.replace("new@example.org", email);
        let report = sync(&s, &server, now, BOOK, &etag, Some(&card)).await.unwrap().unwrap();
        assert_eq!((report.fetched, report.removed), (1, 0));
        assert_eq!(s.store.contact_etags(id).unwrap()[&source], format!(r#""v{version}""#));
        assert_eq!(s.suggested("test"), vec![email]);
        now += CONTACTS_EVERY_SECS;
    }
}

#[tokio::test]
async fn incomplete_discovery_can_refresh_cached_contacts_without_deleting_other_books() {
    refresh_after_partial_discovery(false, false).await;
}

#[tokio::test]
async fn contact_updates_continue_when_only_discovery_requires_a_different_login() {
    refresh_after_partial_discovery(true, false).await;
}

#[tokio::test]
async fn contact_sync_reports_auth_when_the_cached_home_also_rejects_the_login() {
    refresh_after_partial_discovery(true, true).await;
}

async fn refresh_after_partial_discovery(unauthorized: bool, home_rejects: bool) {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    s.account.config.auth = AuthKind::OAuth2;
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", server.local_addr().unwrap());
    let backend = LoopbackBackend(format!("{origin}/discovery/"));
    let id = s.account.id;
    let source = format!("{origin}/home/book/1.vcf");
    let other = format!("{origin}/other/book/2.vcf");
    s.store.set_dav_endpoint(id, CARDDAV, Some(&format!("{origin}/home/")), 1000).unwrap();
    s.store.upsert_contact(id, &source, "v1", "Test", &["old@example.org".into()]).unwrap();
    s.store.upsert_contact(id, &other, "v1", "Other", &["other@example.org".into()]).unwrap();
    let replies = tokio::spawn(async move {
        let discovery = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
         <response><href>/discovery/</href><propstat><prop>
          <c:addressbook-home-set><href>/home/</href><href/></c:addressbook-home-set>
         </prop><status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#;
        if unauthorized {
            dav::reject(&server, "PROPFIND /discovery/ ", "addressbook-home-set").await;
        } else {
            dav::reply(&server, "PROPFIND /discovery/ ", "addressbook-home-set", discovery).await;
        }
        if home_rejects {
            dav::reject(&server, "PROPFIND /home/ ", "resourcetype").await;
            return;
        }
        serve_book(&server, BOOK, "v2", Some(NEW)).await;
    });
    let sync = sync_contacts_at(&s.store, &backend, &LoopbackLogin, &s.account, 1100);
    let result = tokio::time::timeout(Duration::from_secs(10), sync).await.unwrap();
    if home_rejects {
        assert!(result.unwrap_err().is_auth());
        tokio::time::timeout(Duration::from_secs(10), replies).await.unwrap().unwrap();
        return;
    }
    let etags = s.store.contact_etags(id).unwrap();
    assert_eq!(etags[&source], "v2");
    assert_eq!(etags[&other], "v1");
    assert_eq!(s.suggested("test"), ["new@example.org"]);
    replies.await.unwrap();
}
