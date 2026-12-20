//! CardDAV sync must reject ambiguous XML before pruning or advancing an ETag.

use std::time::Duration;

use rustle_accounts::{AccountsError, CredentialSource, Credentials};
use rustle_domain::{AccountId, AuthKind};
use rustle_engine::contacts::ContactReport;
use rustle_engine::{EngineError, ImapBackend};
use tokio::net::TcpListener;

use super::*;

#[path = "../support/dav.rs"]
mod dav;

// With token authentication a failed listing never triggers discovery on the mail domain.
struct LoopbackLogin;

#[async_trait::async_trait]
impl CredentialSource for LoopbackLogin {
    async fn credentials(&self, _account: &Account) -> Result<Credentials, AccountsError> {
        Ok(Credentials::OAuth2 { access_token: std::process::id().to_string() })
    }

    fn invalidate(&self, _account: AccountId) {}
}

const BOOK: &str = "<propstat><prop><resourcetype><collection/><c:addressbook/></resourcetype></prop>
    <status>HTTP/1.1 200 OK</status></propstat>
    <propstat><prop><displayname/></prop><status>HTTP/1.1 404 Missing</status></propstat>";
const NEW: &str = "BEGIN:VCARD\nVERSION:3.0\nFN:Test\nEMAIL:new@example.org\nEND:VCARD\n";

async fn serve(server: &TcpListener, book: &str, etag: &str, data: Option<&str>) {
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
    let sync = sync_contacts_at(&s.store, &ImapBackend, &LoopbackLogin, &s.account, now);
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

#[tokio::test]
async fn two_cards_in_one_property_do_not_advance_the_etag() {
    let old = NEW.replace("new@example.org", "old@example.org");
    check_retry(BOOK, Some(&format!("{old}{NEW}"))).await;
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
