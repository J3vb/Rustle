//! Exercise the real CalDAV parser before calendar reconciliation touches the store.

use rustle_engine::{EngineError, ImapBackend};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::*;

async fn partial_listing(server: TcpListener, properties: &str) {
    let (stream, _) = server.accept().await.unwrap();
    let mut request = BufReader::new(stream);
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("PROPFIND /home/ "));
    let mut length = 0;
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    request.read_exact(&mut body).await.unwrap();
    assert!(String::from_utf8(body).unwrap().contains("supported-calendar-component-set"));

    let xml = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
      <response><href>/home/</href><propstat><prop>
       <resourcetype><collection/></resourcetype>
      </prop><status>HTTP/1.1 200 OK</status></propstat></response>
      <response><href>/home/work/</href><propstat><prop>
       {properties}
      </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#
    );
    let len = xml.len();
    let reply = format!("HTTP/1.1 207 Multi-Status\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n{xml}");
    request.get_mut().write_all(reply.as_bytes()).await.unwrap();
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
}

async fn check_preserved(properties: &str) {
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
    let run = async { tokio::join!(sync, partial_listing(server, properties)) };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), run).await.unwrap();
    assert!(matches!(result, Err(EngineError::Server(s)) if s.contains("incomplete calendar listing")));
    assert_eq!(s.store.list_calendars(account).unwrap(), before);
    assert_eq!(s.store.calendar_ctag(id).unwrap().as_deref(), Some("c1"));
    assert_eq!(s.store.calendar_object(id, &url).unwrap(), Some(("v1".into(), file)));
}
