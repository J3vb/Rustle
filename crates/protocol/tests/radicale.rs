//! CalDAV against a real Radicale server. Needs Radicale on 127.0.0.1:5232:
//!
//! ```text
//! pip install radicale
//! radicale --server-hosts 127.0.0.1:5232 --auth-type none --storage-filesystem-folder /tmp/radicale
//! cargo test -p rustle-protocol --test radicale -- --ignored
//! ```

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
