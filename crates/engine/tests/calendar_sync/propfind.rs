//! Exercise the real CalDAV parser before calendar reconciliation touches the store.

use rustle_engine::{EngineError, ImapBackend};
use tokio::net::TcpListener;

use super::*;

#[path = "../support/dav.rs"]
mod dav;

fn successful(properties: &str) -> String {
    format!("<propstat><prop>{properties}</prop><status>HTTP/1.1 200 OK</status></propstat>")
}

async fn listing(server: &TcpListener, statuses: &str) {
    let xml = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
      <response><href>/home/</href><propstat><prop>
       <resourcetype><collection/></resourcetype>
       <c:supported-calendar-component-set> <!-- empty --> </c:supported-calendar-component-set>
      </prop><status>HTTP/1.1 200 OK</status></propstat></response>
      <response><href>/home/work/</href>{statuses}</response>
    </multistatus>"#
    );
    dav::reply(server, "PROPFIND /home/ ", "supported-calendar-component-set", &xml).await;
}

#[tokio::test]
async fn incomplete_component_set_preserves_the_calendar_and_its_events() {
    let calendar = "<resourcetype><collection/><c:calendar/></resourcetype>";
    for malformed in ["<c:comp/>", r#"<c:comp c:name="VEVENT"/>"#] {
        let properties = format!(
            r#"{calendar}<c:supported-calendar-component-set>
                <c:comp name="VTODO"/>{malformed}
            </c:supported-calendar-component-set>"#
        );
        check_preserved(&properties).await;
    }
    // Reading only the first prop would turn an existing calendar into an ordinary collection.
    let split = format!("<resourcetype><collection/></resourcetype></prop><prop>{calendar}");
    check_preserved(&split).await;
}

#[tokio::test]
async fn contradictory_resource_types_cannot_remove_an_existing_calendar() {
    let events = r#"<c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>"#;
    for marker in ["<calendar/>", "<c:Calendar/>", "<collection><c:calendar/></collection>", ""] {
        let properties = format!("<resourcetype><collection/>{marker}</resourcetype>{events}");
        check_preserved(&properties).await;
    }
    check_preserved("<resourcetype><collection/><calendar/></resourcetype>").await;
    let text = "<c:supported-calendar-component-set> VEVENT </c:supported-calendar-component-set>";
    check_preserved(&format!("<resourcetype><collection/></resourcetype>{text}")).await;
}

#[tokio::test]
async fn conflicting_component_statuses_preserve_the_calendar_and_allow_an_update() {
    let tasks = r#"<resourcetype><collection/><c:calendar/></resourcetype>
        <c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set>"#;
    let todo = successful(tasks);
    let failed = "<propstat><prop><c:supported-calendar-component-set/></prop>
        <status>HTTP/1.1 500 Error</status></propstat>";
    check_statuses(&format!("{todo}{failed}")).await;
    check_statuses(&format!("{failed}{todo}")).await;
}

async fn check_preserved(properties: &str) {
    check_statuses(&successful(properties)).await;
}

async fn check_statuses(statuses: &str) {
    let mut s = setup();
    s.account.config.imap.host = "127.0.0.1".into();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home = format!("http://{}/home/", server.local_addr().unwrap());
    let work = format!("{home}work/");
    let url = format!("{work}1.ics");
    let file = ics("1", "Standup");
    let account = s.account.id;
    s.store.set_dav_endpoint(account, CALDAV, Some(&home), 1000).unwrap();
    let id = s.store.upsert_calendar(account, &work, "Work", None).unwrap();
    s.store.upsert_calendar_object(id, &url, "v1", &file).unwrap();
    s.store.set_calendar_ctag(id, Some("c1")).unwrap();
    let before = s.store.list_calendars(account).unwrap();

    let sync = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1100);
    let run = async { tokio::join!(sync, listing(&server, statuses)) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    assert!(matches!(result, Err(EngineError::Server(s)) if s.contains("incomplete calendar listing")));
    assert_eq!(s.store.list_calendars(account).unwrap(), before);
    assert_eq!(s.store.calendar_ctag(id).unwrap().as_deref(), Some("c1"));
    let previous = Some(("v1".into(), file));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), previous);

    let valid = r#"<resourcetype><collection/><c:calendar/></resourcetype>
        <displayname>Work</displayname><getctag xmlns="http://calendarserver.org/ns/">c1</getctag>
        <c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>"#;
    let accepted = successful(valid);
    let retry = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1200);
    let run = async { tokio::join!(retry, listing(&server, &accepted)) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    let report = result.unwrap().unwrap();
    assert_eq!((report.calendars, report.failed, report.fetched), (1, 0, 0));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), previous);

    let changed = ics("1", "Rescheduled").replace("\r\n", "\n");
    let serve = async {
        listing(&server, &accepted.replace(">c1<", ">c2<")).await;
        for (request, data) in [
            ("calendar-query", String::new()),
            ("calendar-multiget", format!("<c:calendar-data>{changed}</c:calendar-data>")),
        ] {
            let xml = format!(
                r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
                <response><href>/home/work/1.ics</href><propstat><prop><getetag>v2</getetag>{data}</prop>
                <status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#
            );
            dav::reply(&server, "REPORT /home/work/ ", request, &xml).await;
        }
    };
    let update = sync_calendars_at(&s.store, &ImapBackend, s.creds.as_ref(), &s.account, 1300);
    let run = async { tokio::join!(update, serve) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    let report = result.unwrap().unwrap();
    assert_eq!((report.calendars, report.failed, report.fetched), (1, 0, 1));
    assert_eq!(s.store.calendar_ctag(id).unwrap().as_deref(), Some("c2"));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), Some(("v2".into(), changed)));
}
