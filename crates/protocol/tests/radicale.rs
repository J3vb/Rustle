//! CalDAV against a real Radicale server. Needs Radicale on 127.0.0.1:5232:
//!
//! ```text
//! pip install radicale
//! radicale --server-hosts 127.0.0.1:5232 --auth-type none --storage-filesystem-folder /tmp/radicale
//! cargo test -p rustle-protocol --test radicale -- --ignored
//! ```

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use rustle_accounts::Credentials;
use rustle_protocol::caldav::DavClient;

const SERVER: &str = "http://127.0.0.1:5232";

/// The test server accepts any password; made at run time so none sits in the code.
fn any_password() -> String {
    std::process::id().to_string()
}

fn unique_user() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    format!("tester{n}")
}

/// Make a calendar and an event with plain HTTP, the way another client would.
async fn seed(user: &str) {
    let http = reqwest::Client::new();
    let mk = String::from(
        r#"<?xml version="1.0"?><C:mkcalendar xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
<D:set><D:prop><D:displayname>Work</D:displayname></D:prop></D:set></C:mkcalendar>"#,
    );
    let r = http
        .request(reqwest::Method::from_bytes(b"MKCALENDAR").unwrap(), format!("{SERVER}/{user}/work/"))
        .basic_auth(user, Some(any_password()))
        .body(mk)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "MKCALENDAR: {}", r.status());
    for (file, summary) in [("a.ics", "Standup"), ("b.ics", "Review")] {
        let ics = format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//test//EN\r\nBEGIN:VEVENT\r\nUID:{file}\r\nDTSTAMP:20261201T000000Z\r\n\
DTSTART;TZID=Europe/Brussels:20261214T090000\r\nDTEND;TZID=Europe/Brussels:20261214T093000\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        let r = http
            .put(format!("{SERVER}/{user}/work/{file}"))
            .basic_auth(user, Some(any_password()))
            .header("Content-Type", "text/calendar")
            .body(ics)
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "PUT: {}", r.status());
    }
}

#[tokio::test]
#[ignore = "needs Radicale on 127.0.0.1:5232"]
async fn finds_calendars_and_downloads_events() {
    let user = unique_user();
    seed(&user).await;
    let dav = DavClient::new(&user, Credentials::Password(any_password()), vec!["127.0.0.1".into()]).unwrap();

    let home = dav.find_calendar_home(&format!("{SERVER}/.well-known/caldav")).await.unwrap().expect("home");
    assert_eq!(home, format!("{SERVER}/{user}/"));

    let cals = dav.list_calendars(&home).await.unwrap();
    assert_eq!(cals.len(), 1, "{cals:?}");
    assert_eq!(cals[0].name, "Work");
    assert!(cals[0].ctag.is_some());

    let listed = dav.list_events(&cals[0].url).await.unwrap();
    assert_eq!(listed.len(), 2);
    let urls: Vec<String> = listed.iter().map(|o| o.url.clone()).collect();
    let got = dav.fetch_events(&cals[0].url, &urls).await.unwrap();
    assert_eq!(got.len(), 2);
    let events: Vec<_> = got.iter().flat_map(|o| rustle_calendar::parse(o.ics.as_deref().unwrap())).collect();
    let mut names: Vec<&str> = events.iter().map(|e| e.summary.as_str()).collect();
    names.sort();
    assert_eq!(names, vec!["Review", "Standup"]);
}

#[tokio::test]
#[ignore = "needs Radicale on 127.0.0.1:5232"]
async fn creates_changes_and_deletes_an_event() {
    let user = unique_user();
    seed(&user).await;
    let dav = DavClient::new(&user, Credentials::Password(any_password()), vec!["127.0.0.1".into()]).unwrap();
    let cal = format!("{SERVER}/{user}/work/");
    let url = format!("{cal}new-event.ics");
    let ics = |summary: &str| {
        format!(
            "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Rustle//EN\r\nBEGIN:VEVENT\r\nUID:new-event\r\nDTSTAMP:20261201T000000Z\r\n\
DTSTART:20261215T100000Z\r\nDTEND:20261215T110000Z\r\nSUMMARY:{summary}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        )
    };
    dav.put_event(&url, &ics("Lunch"), None).await.unwrap();
    assert!(dav.put_event(&url, &ics("Again"), None).await.is_err(), "create refuses to overwrite");

    let listed = dav.list_events(&cal).await.unwrap();
    let etag = listed.iter().find(|o| o.url == url).expect("listed").etag.clone();
    dav.put_event(&url, &ics("Lunch with Anna"), Some(&etag)).await.unwrap();
    assert!(dav.put_event(&url, &ics("Stale"), Some(&etag)).await.is_err(), "old etag is refused");

    let got = dav.fetch_events(&cal, std::slice::from_ref(&url)).await.unwrap();
    assert!(got[0].ics.as_deref().unwrap().contains("SUMMARY:Lunch with Anna"));
    assert!(dav.put_event(&url, &ics("No etag known"), Some("")).await.is_err());
    assert!(dav.put_event(&url, &ics("Wildcard"), Some("*")).await.is_err());
    let latest = dav.fetch_events(&cal, std::slice::from_ref(&url)).await.unwrap();
    assert_eq!(latest, got, "a missing or wildcard etag must never overwrite the event");

    dav.delete_event(&url, None).await.unwrap();
    dav.delete_event(&url, None).await.unwrap();
    assert!(dav.list_events(&cal).await.unwrap().iter().all(|o| o.url != url));
}

#[tokio::test]
#[ignore = "needs Radicale on 127.0.0.1:5232"]
async fn finds_address_books_and_downloads_contacts() {
    let user = unique_user();
    let http = reqwest::Client::new();
    let mk = r#"<?xml version="1.0"?><D:mkcol xmlns:D="DAV:" xmlns:CR="urn:ietf:params:xml:ns:carddav">
<D:set><D:prop><D:resourcetype><D:collection/><CR:addressbook/></D:resourcetype>
<D:displayname>Contacts</D:displayname></D:prop></D:set></D:mkcol>"#;
    let r = http
        .request(reqwest::Method::from_bytes(b"MKCOL").unwrap(), format!("{SERVER}/{user}/contacts/"))
        .basic_auth(&user, Some(any_password()))
        .body(mk)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "MKCOL: {}", r.status());
    let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:ann\r\nFN:Ann Janssens\r\nN:Janssens;Ann;;;\r\nEMAIL:ann@example.net\r\nEND:VCARD\r\n";
    let r = http
        .put(format!("{SERVER}/{user}/contacts/ann.vcf"))
        .basic_auth(&user, Some(any_password()))
        .header("Content-Type", "text/vcard")
        .body(card)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "PUT: {}", r.status());

    let dav = DavClient::new(&user, Credentials::Password(any_password()), vec!["127.0.0.1".into()]).unwrap();
    let home = dav.find_addressbook_home(&format!("{SERVER}/.well-known/carddav")).await.unwrap().expect("home");
    let books = dav.list_addressbooks(&home).await.unwrap();
    assert_eq!(books, vec![format!("{SERVER}/{user}/contacts/")]);
    let listed = dav.list_cards(&books[0]).await.unwrap();
    assert_eq!(listed.len(), 1, "{listed:?}");
    let got = dav.fetch_cards(&books[0], &[listed[0].url.clone()]).await.unwrap();
    let (name, emails) = rustle_protocol::contacts::parse_vcard(got[0].ics.as_deref().unwrap()).unwrap();
    assert_eq!((name.as_str(), emails), ("Ann Janssens", vec!["ann@example.net".to_string()]));
}
