//! Graph, Google People and OAuth sign-in against loopback servers.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::{Arc, Mutex};

use chrono::{TimeZone, Utc};
use rustle_protocol::ProtocolError;
use rustle_protocol::graph::GraphClient;
use rustle_protocol::people::PeopleClient;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[path = "graph_mock/oauth.rs"]
mod oauth;

/// The form or JSON body may arrive in a later TCP packet than the headers.
async fn read_request(socket: &mut TcpStream) -> String {
    let mut reader = BufReader::new(socket.take(16 * 1024));
    let mut request = String::new();
    while !request.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut request).await.unwrap(), 0);
    }
    let size = request
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map_or(0, |(_, value)| value.trim().parse::<usize>().unwrap());
    assert!(size <= 16 * 1024);
    let mut body = vec![0; size];
    reader.read_exact(&mut body).await.unwrap();
    request.push_str(std::str::from_utf8(&body).unwrap());
    request
}

/// Serves canned JSON by path (first matching prefix) and records each
/// request. `{SELF}` in a body becomes the server's own base address.
async fn serve(routes: Vec<(&'static str, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://127.0.0.1:{}/v1.0", listener.local_addr().unwrap().port());
    let routes: Vec<(&'static str, String)> =
        routes.into_iter().map(|(p, b)| (p, b.replace("{SELF}", &base))).collect();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let request = read_request(&mut sock).await;
            let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
            log.lock().unwrap().push(request);
            let body = routes
                .iter()
                .find(|(prefix, _)| path.starts_with(prefix))
                .map(|(_, b)| b.clone())
                .unwrap_or_else(|| "{\"value\":[]}".into());
            // A body like "!403" sets the status. JSON can follow on the next line.
            let (status, body) = match body.strip_prefix('!') {
                Some(reply) => {
                    let (code, json) = reply.split_once('\n').unwrap_or((reply, ""));
                    (format!("{code} Test"), json)
                }
                None => ("200 OK".into(), body.as_str()),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });
    (base, seen)
}

#[tokio::test]
async fn lists_calendars_across_pages_and_events_as_ics() {
    let routes = vec![
        ("/v1.0/me/calendars?page=2", r##"{"value":[{"id":"cal2","name":"Birthdays","hexColor":""}]}"##.to_string()),
        (
            "/v1.0/me/calendars/cal1/calendarView",
            r##"{"value":[{"id":"ev1","changeKey":"k1","subject":"Standup","isAllDay":false,"isCancelled":false,
                "start":{"dateTime":"2026-12-14T08:30:00.0000000","timeZone":"UTC"},
                "end":{"dateTime":"2026-12-14T08:45:00.0000000","timeZone":"UTC"},
                "location":{"displayName":"Teams"},"bodyPreview":""}]}"##
                .to_string(),
        ),
        (
            "/v1.0/me/calendars",
            r##"{"value":[{"id":"cal1","name":"Calendar","hexColor":"#3a87ad"}],"@odata.nextLink":"{SELF}/me/calendars?page=2"}"##
                .to_string(),
        ),
    ];
    let (base, seen) = serve(routes).await;

    let g = GraphClient::new("token-123", &base).unwrap();
    let cals = g.list_calendars().await.unwrap();
    let names: Vec<&str> = cals.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["Calendar", "Birthdays"], "second page followed");
    assert_eq!(cals[0].color.as_deref(), Some("#3a87ad"));
    assert_eq!(cals[1].color, None);

    let from = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
    let to = Utc.with_ymd_and_hms(2027, 1, 1, 0, 0, 0).unwrap();
    let events = g.list_events(&cals[0].url, from, to).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].etag, r#"W/"k1";3"#);
    let ics = events[0].ics.as_deref().unwrap();
    assert!(ics.contains("DTSTART:20261214T083000Z") && ics.contains("SUMMARY:Standup"), "{ics}");

    let heads = seen.lock().unwrap().clone();
    assert!(heads.iter().all(|h| h.to_ascii_lowercase().contains("authorization: bearer token-123")));
    let view = heads.iter().find(|h| h.contains("calendarView")).unwrap();
    assert!(view.contains("startDateTime=2026-12-01T00%3A00%3A00Z"), "{view}");
    assert!(view.to_ascii_lowercase().contains("prefer: outlook.timezone=\"utc\""));
}

#[tokio::test]
async fn never_follows_a_next_link_to_another_server() {
    let routes = vec![(
        "/v1.0/me/calendars",
        r##"{"value":[{"id":"a","name":"A"}],"@odata.nextLink":"https://evil.example/v1.0/me/calendars?page=2"}"##
            .to_string(),
    )];
    let (base, seen) = serve(routes).await;
    let g = GraphClient::new("secret-token", &base).unwrap();
    let err = g.list_calendars().await.unwrap_err();
    assert!(err.to_string().contains("another server"), "{err}");
    assert_eq!(seen.lock().unwrap().len(), 1, "the token never left for evil.example");
}

/// Audit, Dec 2026: a list that loops was used as if it were complete, and calendars
/// missing from it were deleted here.
#[tokio::test]
async fn a_list_that_never_ends_is_an_error_not_a_short_list() {
    let routes = vec![(
        "/v1.0/me/calendars",
        r##"{"value":[{"id":"a","name":"A"}],"@odata.nextLink":"{SELF}/me/calendars?page=2"}"##.to_string(),
    )];
    let (base, _) = serve(routes).await;
    let g = GraphClient::new("tok", &base).unwrap();
    assert!(g.list_calendars().await.is_err());
}

#[tokio::test]
async fn creates_changes_and_deletes_events() {
    let reply = r##"{"id":"new1","changeKey":"c2","subject":"Lunch",
        "bodyPreview":"first","body":{"contentType":"text","content":"first line and much more"},"isAllDay":false,
        "start":{"dateTime":"2026-12-15T11:00:00.0000000"},"end":{"dateTime":"2026-12-15T12:00:00.0000000"}}"##;
    let (base, seen) =
        serve(vec![("/v1.0/me/calendars/cal1/events", reply.to_string()), ("/v1.0/me/events/new1", reply.to_string())])
            .await;
    let g = GraphClient::new("tok", &base).unwrap();
    let fields = rustle_calendar::EventFields {
        summary: "Lunch".into(),
        location: "".into(),
        description: "".into(),
        when: rustle_calendar::When::Timed {
            start: Utc.with_ymd_and_hms(2026, 12, 15, 11, 0, 0).unwrap(),
            end: Utc.with_ymd_and_hms(2026, 12, 15, 12, 0, 0).unwrap(),
        },
        reminder: rustle_calendar::ReminderChoice::Keep,
    };
    let created = g.create_event(&format!("{base}/me/calendars/cal1"), &fields).await.unwrap();
    assert_eq!(created.url, format!("{base}/me/events/new1"));
    assert_eq!(created.etag, r#"W/"c2";3"#);
    assert!(created.ics.as_deref().unwrap().contains("SUMMARY:Lunch"));
    let mut renamed = fields;
    renamed.summary = "Breakfast".into();
    renamed.description = "first line and much more".into();
    g.update_event(&created, &renamed, false).await.unwrap();
    let mut preview = created.clone();
    preview.ics = preview.ics.map(|ics| ics.replace("X-RUSTLE-FULL-BODY:1", ""));
    renamed.description = "edited preview".into();
    assert!(g.update_event(&preview, &renamed, false).await.is_err());
    g.delete_event(&created.url, &created.etag).await.unwrap();
    let heads = seen.lock().unwrap().clone();
    let methods: Vec<&str> = heads.iter().map(|h| h.split_whitespace().next().unwrap_or("")).collect();
    assert_eq!(methods, vec!["POST", "PATCH", "DELETE"]);
    assert!(heads[0].contains("\"dateTime\":\"2026-12-15T11:00:00\""), "{}", heads[0]);
    assert!(!heads[1].contains("\"body\""), "leave Outlook's full HTML alone");
    for head in &heads[1..] {
        assert!(head.to_ascii_lowercase().contains("if-match: w/\"c2\""), "{head}");
    }
    assert!(!heads[1].contains("dateTime"), "text-only change sends no times: {}", heads[1]);
}

#[tokio::test]
async fn a_refused_change_says_read_only_and_a_refused_token_asks_to_sign_in() {
    let (base, _) =
        serve(vec![("/v1.0/me/events/shared", "!403".into()), ("/v1.0/me/events/expired", "!401".into())]).await;
    let g = GraphClient::new("tok", &base).unwrap();
    let err = g.delete_event(&format!("{base}/me/events/shared"), r#"W/"ck";3"#).await.unwrap_err();
    assert!(err.to_string().contains("read-only"), "{err}");
    assert!(!err.is_auth());
    let err = g.delete_event(&format!("{base}/me/events/expired"), r#"W/"ck";3"#).await.unwrap_err();
    assert!(err.is_auth(), "{err}");
}

#[tokio::test]
async fn an_incomplete_graph_page_must_not_erase_cached_calendars() {
    for page in [r#"{}"#, r#"{"value":[{"id":"ok"},{}]}"#, r#"{"value":[],"@odata.nextLink":42}"#] {
        let (base, _) = serve(vec![("/v1.0/me/calendars", page.into())]).await;
        assert!(GraphClient::new("tok", &base).unwrap().list_calendars().await.is_err());
    }
}

#[tokio::test]
async fn partial_or_miscounted_graph_lists_never_replace_cached_data() {
    for reply in [
        "!206\n{\"value\":[]}",
        r#"{"value":[],"@odata.count":1}"#,
        r#"{"value":[],"total":1}"#,
        r#"{"value":[],"@odata.count":0,"total":1}"#,
        r#"{"value":[],"@odata.count":null}"#,
    ] {
        let (base, _) = serve(vec![("/v1.0/me/", reply.into())]).await;
        let g = GraphClient::new("tok", &base).unwrap();
        assert!(g.list_calendars().await.is_err(), "{reply}");
        assert!(g.list_contacts().await.is_err(), "{reply}");
        let now = Utc::now();
        assert!(g.list_events(&format!("{base}/me/calendars/cal1"), now, now).await.is_err(), "{reply}");
    }
}

#[tokio::test]
async fn duplicate_graph_ids_cannot_fill_in_for_a_missing_row() {
    // Valid as a calendar, an event and a contact, so only the repeated id can fail the list.
    let row = serde_json::json!({
        "id": "a", "changeKey": "ck", "emailAddresses": [{"address": "a@example.org"}],
        "start": {"dateTime": "2026-12-15T11:00:00"}, "end": {"dateTime": "2026-12-15T12:00:00"}
    });
    let last = serde_json::json!({"value": [row]});
    for first in [
        serde_json::json!({"value": [row, row], "@odata.count": 2}),
        serde_json::json!({"value": [row], "total": 2, "@odata.nextLink": "{SELF}/next"}),
        serde_json::json!({"value": [row], "@odata.nextLink": "{SELF}/next"}),
    ] {
        let (base, _) = serve(vec![
            ("/v1.0/me/calendars", first.to_string()),
            ("/v1.0/me/contacts", first.to_string()),
            ("/v1.0/next", last.to_string()),
        ])
        .await;
        let g = GraphClient::new("tok", &base).unwrap();
        assert!(g.list_calendars().await.is_err(), "{first}");
        assert!(g.list_contacts().await.is_err(), "{first}");
        let now = Utc::now();
        assert!(g.list_events(&format!("{base}/me/calendars/cal1"), now, now).await.is_err(), "{first}");
    }
}

#[tokio::test]
async fn the_same_contact_can_appear_in_two_graph_lists() {
    let page = r#"{"value":[{"id":"a","emailAddresses":[{"address":"a@example.org"}]}],"total":1}"#;
    let (base, _) = serve(vec![
        ("/v1.0/me/contacts", page.into()),
        ("/v1.0/me/contactFolders?", r#"{"value":[{"id":"default"}]}"#.into()),
        ("/v1.0/me/contactFolders/default/contacts", page.into()),
    ])
    .await;
    let contacts = GraphClient::new("tok", &base).unwrap().list_contacts().await.unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].source, "a");
}

#[tokio::test]
async fn a_partial_google_people_page_cannot_clear_contacts() {
    for (connections, other) in [(206, 200), (200, 206), (200, 200)] {
        let (base, _) = serve(vec![
            ("/v1.0/people/me/connections", format!("!{connections}\n{{\"connections\":[]}}")),
            ("/v1.0/otherContacts", format!("!{other}\n{{\"otherContacts\":[]}}")),
        ])
        .await;
        let result = PeopleClient::new("tok", &base).unwrap().list_contacts().await;
        if connections == 200 && other == 200 {
            assert!(result.unwrap().is_empty());
        } else {
            assert!(matches!(result, Err(ProtocolError::HttpStatus(206))));
        }
    }
}

#[tokio::test]
async fn graph_counts_apply_across_pages_even_if_the_last_page_omits_them() {
    let first = r#"{"value":[{"id":"a"}],"@odata.count":2,"@odata.nextLink":"{SELF}/next"}"#;
    for (last, complete) in [
        (r#"{"value":[{"id":"b"}]}"#, true),
        (r#"{"value":[]}"#, false),
        (r#"{"value":[{"id":"b"}],"@odata.count":1}"#, false),
        (r#"{"value":[{"id":"b"},{"id":"c"}]}"#, false),
    ] {
        let (base, _) = serve(vec![("/v1.0/me/calendars", first.into()), ("/v1.0/next", last.into())]).await;
        assert_eq!(GraphClient::new("tok", &base).unwrap().list_calendars().await.is_ok(), complete, "{last}");
    }
}

#[tokio::test]
async fn an_event_without_a_version_or_valid_times_fails_the_whole_page() {
    let now = Utc::now();
    for row in [
        r#"{"id":"x","changeKey":"ck","start":{},"end":{}}"#,
        r#"{"id":"x","start":{"dateTime":"2026-12-15T11:00:00"},"end":{"dateTime":"2026-12-15T12:00:00"}}"#,
    ] {
        let (base, _) = serve(vec![("/v1.0/", format!(r#"{{"value":[{row}]}}"#))]).await;
        let g = GraphClient::new("tok", &base).unwrap();
        assert!(g.list_events(&format!("{base}/me/calendars/cal1"), now, now).await.is_err());
    }
}

#[tokio::test]
async fn reads_outlook_contacts_with_an_address() {
    let page = r#"{"@odata.count":2,"value":[
        {"id":"c1","changeKey":"k1","displayName":"Ann Janssens","emailAddresses":[{"name":"Ann","address":"ann@example.net"}]},
        {"id":"c2","changeKey":"k2","displayName":"No mail","emailAddresses":[]}]}"#;
    let (base, seen) = serve(vec![("/v1.0/me/contacts", page.to_string())]).await;
    let g = GraphClient::new("tok", &base).unwrap();
    let contacts = g.list_contacts().await.unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!((contacts[0].source.as_str(), contacts[0].name.as_str()), ("c1", "Ann Janssens"));
    assert_eq!(contacts[0].emails, vec!["ann@example.net"]);
    assert!(seen.lock().unwrap()[0].to_lowercase().contains("authorization: bearer tok"));
}

#[tokio::test]
async fn outlook_contacts_include_nested_folders_and_stop_on_incomplete_pages() {
    let nested = r#"{"value":[{"id":"c","emailAddresses":[{"address":"c@example.org"}]}]}"#;
    for (reply, success) in [(nested, true), ("{}", false)] {
        let (base, _) = serve(vec![
            ("/v1.0/me/contactFolders/top/childFolders", r#"{"value":[{"id":"sub"}]}"#.into()),
            ("/v1.0/me/contactFolders/sub/contacts", reply.into()),
            ("/v1.0/me/contactFolders?", r#"{"value":[{"id":"top"}]}"#.into()),
        ])
        .await;
        let result = GraphClient::new("tok", &base).unwrap().list_contacts().await;
        if success {
            assert_eq!(result.unwrap()[0].emails, vec!["c@example.org"]);
        } else {
            assert!(result.is_err());
        }
    }
}

/// Review of 22 December 2026, C2: one odd row failed the whole contact list,
/// every time. An account without "other contacts" answers `{}` at Google, and
/// that empty second list also threw away the full first one.
#[tokio::test]
async fn an_empty_google_list_and_an_odd_outlook_address_do_not_fail_the_contacts() {
    let people =
        r#"{"connections":[{"resourceName":"people/1","emailAddresses":[{"value":"a@example.org"}]}],"totalItems":1}"#;
    let (base, _) =
        serve(vec![("/v1.0/people/me/connections", people.into()), ("/v1.0/otherContacts", "{}".into())]).await;
    let contacts = PeopleClient::new("tok", &base).unwrap().list_contacts().await.unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(contacts[0].emails, ["a@example.org"]);

    let page = r#"{"value":[
        {"id":"c1","emailAddresses":[{"name":"Fax"},{"address":null},{"address":"a@example.org"}]},
        {"id":"c2","displayName":"No list"},
        {"id":"c3","emailAddresses":[{"name":"Only a name"}]}]}"#;
    let (base, _) = serve(vec![("/v1.0/me/contacts", page.into())]).await;
    let contacts = GraphClient::new("tok", &base).unwrap().list_contacts().await.unwrap();
    assert_eq!(contacts.len(), 1);
    assert_eq!(
        (contacts[0].source.as_str(), contacts[0].emails.as_slice()),
        ("c1", &["a@example.org".to_string()][..])
    );
}

/// EVERYDAY-1: Graph says which calendars cannot be changed and which is the default.
#[tokio::test]
async fn everyday1_calendars_say_which_can_be_changed_and_which_is_default() {
    let routes = vec![(
        "/v1.0/me/calendars",
        r#"{"value":[{"id":"a","name":"Belgium holidays","canEdit":false,"isDefaultCalendar":false},
            {"id":"b","name":"Calendar","canEdit":true,"isDefaultCalendar":true},
            {"id":"c","name":"Said nothing"}]}"#
            .to_string(),
    )];
    let (base, seen) = serve(routes).await;
    let cals = GraphClient::new("tok", &base).unwrap().list_calendars().await.unwrap();
    let rights: Vec<(bool, bool)> = cals.iter().map(|c| (c.can_edit, c.is_default)).collect();
    assert_eq!(rights, [(false, false), (true, true), (true, false)]);
    let asked = seen.lock().unwrap()[0].clone();
    assert!(asked.contains("canEdit") && asked.contains("isDefaultCalendar"), "{asked}");
}
