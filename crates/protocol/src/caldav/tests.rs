//! DAV discovery, collection listings, resource downloads and client policy.

use super::*;

fn base() -> Url {
    Url::parse("https://dav.example.org/dav/calendars/me/").unwrap()
}

#[test]
fn calendar_data_preserves_text_across_comments() {
    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:one\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    for offset in [0, 9] {
        let mut data = ics.replace("\r\n", "&#13;&#10;");
        data.insert_str(offset, "<!-- note -->");
        let objects = calendar_objects(&calendar_data_response(&data), &base()).unwrap();
        assert_eq!(objects[0].ics.as_deref(), Some(ics));
    }
}

#[test]
fn calendar_data_rejects_child_elements_in_a_snapshot() {
    let xml = calendar_data_response("<unexpected/>BEGIN:VCALENDAR&#10;END:VCALENDAR");
    assert!(calendar_objects(&xml, &base()).is_err());
}

fn calendar_data_response(data: &str) -> String {
    format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
        <response><href>/dav/calendars/me/1.ics</href><propstat><prop><getetag>e1</getetag>
        <c:calendar-data>{data}</c:calendar-data></prop><status>HTTP/1.1 200 OK</status>
        </propstat></response></multistatus>"#
    )
}

#[test]
fn propfind_needs_the_requested_collection_even_if_there_are_children() {
    let home = "<response><href>/dav/calendars/me</href><propstat><prop>
                <resourcetype><collection/></resourcetype></prop>
                <status>HTTP/1.1 200 OK</status></propstat></response>";
    let child = home.replace("/me", "/me/work/");
    let xml = |body: &str| format!(r#"<multistatus xmlns="DAV:">{body}</multistatus>"#);
    let malformed = child.replace("<collection/>", r#"<collection/><addressbook xmlns=""/>"#);
    assert!(collection_rows(&xml(&format!("{home}{malformed}")), &base(), incomplete_book).is_err());
    for error in [incomplete_book as fn() -> ProtocolError, incomplete_calendar] {
        assert!(collection_rows(&xml(""), &base(), error).is_err());
        assert!(collection_rows(&xml(&child), &base(), error).is_err());
        assert!(collection_rows(&xml(&format!("{home}{child}{child}")), &base(), error).is_err());
        assert_eq!(collection_rows(&xml(home), &base(), error).unwrap().len(), 1);
        assert_eq!(collection_rows(&xml(&format!("{child}{home}")), &base(), error).unwrap().len(), 2);
    }
}

#[test]
fn a_partial_address_book_is_not_a_complete_listing() {
    let good = "<d:response><d:href>/dav/calendars/me/</d:href><d:propstat><d:prop>
                <d:resourcetype><d:collection/></d:resourcetype></d:prop>
                <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>";
    for bad in [
        "<d:response><d:href>/book/</d:href><d:status>HTTP/1.1 403 Forbidden</d:status></d:response>",
        "<d:response><d:href>/book/</d:href><d:propstat><d:prop><d:resourcetype/></d:prop>
         <d:status>HTTP/1.1 500 Error</d:status></d:propstat></d:response>",
    ] {
        let xml = format!(r#"<d:multistatus xmlns:d="DAV:">{good}{bad}</d:multistatus>"#);
        assert!(collection_rows(&xml, &base(), incomplete_book).is_err());
    }
}

#[test]
fn a_server_elsewhere_cannot_point_discovery_at_this_computer() {
    let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
 <d:response><d:href>/.well-known/caldav</d:href>
  <d:propstat><d:prop><d:current-user-principal><d:href>http://127.0.0.1:9999/capture</d:href></d:current-user-principal>
   <c:calendar-home-set><d:href>http://localhost:1/home/</d:href></c:calendar-home-set></d:prop>
   <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>http://[::1]:8080/x/</d:href>
  <d:propstat><d:prop><d:displayname>Local</d:displayname></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;
    let from_web = parse_multistatus(xml, &Url::parse("https://example.org/.well-known/caldav").unwrap()).unwrap();
    assert_eq!(from_web.len(), 1);
    assert!(from_web[0].principal.is_none() && from_web[0].calendar_homes.is_empty(), "{:?}", from_web[0]);
    // A calendar server on this computer may name addresses on this computer.
    let local = parse_multistatus(xml, &Url::parse("http://127.0.0.1:1080/").unwrap()).unwrap();
    assert_eq!(local.len(), 2);
    assert_eq!(local[0].principal.as_deref(), Some("http://127.0.0.1:9999/capture"));
}

#[test]
fn reads_calendar_list_and_skips_task_lists() {
    let xml = r#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/" xmlns:x="http://apple.com/ns/ical/">
 <d:response><d:href>/dav/calendars/me/</d:href>
  <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
 <d:response><d:href>/dav/calendars/me/work/</d:href>
  <d:propstat><d:prop><d:displayname>Work</d:displayname><d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
   <cs:getctag>"42"</cs:getctag><x:calendar-color>#3A87ADFF</x:calendar-color>
   <c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set></d:prop>
   <d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  <d:propstat><d:prop><d:getetag/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat></d:response>
 <d:response><d:href>/dav/calendars/me/tasks/</d:href>
  <d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype>
   <c:supported-calendar-component-set><c:comp name="VTODO"/></c:supported-calendar-component-set></d:prop>
   <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;
    let calendars = calendar_list(xml, &base()).unwrap();
    assert_eq!(calendars.len(), 1);
    let work = &calendars[0];
    assert_eq!(work.url, "https://dav.example.org/dav/calendars/me/work/");
    assert_eq!(work.name, "Work");
    assert_eq!(work.ctag.as_deref(), Some("\"42\""));
    assert_eq!(work.color.as_deref(), Some("#3A87ADFF"));
}

#[test]
fn calendar_listing_keeps_the_entire_split_href() {
    let home = Url::parse("https://dav.example.org/home/").unwrap();
    let xml = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
        <response><href>/home/</href><propstat><prop>
            <resourcetype><collection/></resourcetype>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
        <response><href>/home/wo<!--deel-->rk/</href><propstat><prop>
            <resourcetype><collection/><c:calendar/></resourcetype>
            <c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#;
    let calendars = calendar_list(xml, &home).unwrap();
    assert_eq!(calendars.len(), 1);
    assert_eq!(calendars[0].url, "https://dav.example.org/home/work/");
}

#[test]
fn addressbook_discovery_keeps_the_entire_split_href() {
    let xml = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
        <response><href>/p/</href><propstat><prop>
            <c:addressbook-home-set><href>/dav/<!--deel-->addressbooks/me/</href></c:addressbook-home-set>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#;
    let rows = parse_multistatus(xml, &base()).unwrap();
    let home = rows[0].addressbook_homes.first().map(String::as_str);
    assert_eq!(home, Some("https://dav.example.org/dav/addressbooks/me/"));
}

#[test]
fn calendar_home_set_keeps_each_resolved_href_in_order() {
    let xml = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
        <response><href>/p/</href><propstat><prop>
            <c:calendar-home-set><href>/empty/</href><href>/da<!--split-->ta/</href></c:calendar-home-set>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#;
    let rows = parse_multistatus(xml, &base()).unwrap();
    let homes = rows[0].calendar_homes.as_slice();
    assert_eq!(homes, ["https://dav.example.org/empty/", "https://dav.example.org/data/"]);
}

#[test]
fn addressbook_home_set_keeps_each_resolved_href_in_order() {
    let xml = r#"<multistatus xmlns="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav">
        <response><href>/p/</href><propstat><prop>
            <c:addressbook-home-set><href>/empty/</href><href>/da<!--split-->ta/</href></c:addressbook-home-set>
        </prop><status>HTTP/1.1 200 OK</status></propstat></response>
    </multistatus>"#;
    let rows = parse_multistatus(xml, &base()).unwrap();
    let homes = rows[0].addressbook_homes.as_slice();
    assert_eq!(homes, ["https://dav.example.org/empty/", "https://dav.example.org/data/"]);
}

fn calendar_with(properties: &str) -> Result<Vec<RemoteCalendar>, ProtocolError> {
    let xml = format!(
        r#"<multistatus xmlns="DAV:" xmlns:c="{CALDAV}">
         <response><href>/dav/calendars/me/</href><propstat><prop>
          <resourcetype><collection/></resourcetype><c:supported-calendar-component-set/>
         </prop><status>HTTP/1.1 200 OK</status></propstat></response>
         <response><href>work/</href><propstat><prop>
          <resourcetype><collection/><c:calendar/></resourcetype>{properties}
         </prop><status>HTTP/1.1 200 OK</status></propstat></response>
        </multistatus>"#
    );
    calendar_list(&xml, &base())
}

fn component_set(body: &str) -> String {
    format!("<c:supported-calendar-component-set>{body}</c:supported-calendar-component-set>")
}

#[test]
fn a_partial_component_set_cannot_hide_a_calendar() {
    let tasks = r#"<c:comp name="VTODO"/>"#;
    for bad in [
        "<c:comp/>",
        r#"<c:comp name=""/>"#,
        r#"<c:comp name="   "/>"#,
        r#"<c:comp name="VTODO,VEVENT"/>"#,
        r#"<c:comp c:name="VEVENT"/>"#,
        r#"<c:comp name="VTODO" c:name="VEVENT"/>"#,
        r#"<comp name="VEVENT"/>"#,
        r#"<c:comp name="VTODO"><c:comp name="VEVENT"/></c:comp>"#,
        "VEVENT",
    ] {
        let events = r#"<c:comp name="VEVENT"/>"#;
        for body in [format!("{tasks}{bad}"), format!("{bad}{events}"), format!("{events}{bad}")] {
            let result = calendar_with(&component_set(&body));
            let incomplete = matches!(result, Err(ProtocolError::Http(s)) if s.contains("incomplete calendar"));
            assert!(incomplete, "{body}");
        }
    }
    assert!(calendar_with(&component_set("")).is_err());
    let events = component_set(r#"<c:comp name="VEVENT"/>"#);
    let tasks = component_set(tasks);
    assert!(calendar_with(&format!("{events}{tasks}")).is_err());
    assert!(calendar_with(&format!("{tasks}{events}")).is_err());
    let conflicting = "<resourcetype><collection/></resourcetype>";
    let partial = component_set(r#"<c:comp name="VTODO"/><c:comp/>"#);
    assert!(calendar_with(&format!("{partial}{conflicting}")).is_err());
    assert!(calendar_with(&format!("</prop><prop>{conflicting}{partial}")).is_err());
    assert!(calendar_with("</prop><status>HTTP/1.1 404 Missing</status><prop>").is_err());
    assert!(calendar_with("</prop><prop>").is_err());
}

#[test]
fn only_a_complete_non_event_set_excludes_the_calendar() {
    assert_eq!(calendar_with("").unwrap().len(), 1);
    let unavailable = "</prop><status>HTTP/1.1 200 OK</status></propstat>
        <propstat><prop><c:supported-calendar-component-set/></prop><status>HTTP/1.1 404 Missing</status>
        </propstat><propstat><prop><displayname>Work</displayname>";
    assert_eq!(calendar_with(unavailable).unwrap().len(), 1);
    let tasks = component_set(r#"<c:comp name="VTODO"/><c:comp name="VJOURNAL"/>"#);
    assert!(calendar_with(&tasks).unwrap().is_empty());
    let body = r#"<c:comp name="VTODO"/> <!-- optional extension -->
                  <c:comp name="X-EXAMPLE"/><c:comp name=" vEvent "/>"#;
    let mixed = component_set(body);
    assert_eq!(calendar_with(&mixed).unwrap().len(), 1);
}

/// Changed on purpose after the review of 22 December 2026 (C2): a card that
/// did not come, or is not one whole vCard, used to refuse the whole batch,
/// and with it the whole contact sync. Now only that card is left out.
#[test]
fn a_card_batch_takes_what_is_whole_and_refuses_what_contradicts_itself() {
    let base = base();
    let urls = [base.join("a.vcf").unwrap().to_string(), base.join("b.vcf").unwrap().to_string()];
    let response = |name: &str, props: &str| {
        format!(
            "<response><href>{name}.vcf</href><propstat><prop>{props}</prop>
             <status>HTTP/1.1 200 OK</status></propstat></response>"
        )
    };
    let version = "<getetag>v2</getetag>";
    let data = "<c:address-data>BEGIN:VCARD&#10;FN:Ann&#10;END:VCARD</c:address-data>";
    let full = format!("{version}{data}");
    let first = response("a", &full);
    let batch = |second: &str| {
        let xml = format!(r#"<multistatus xmlns="DAV:" xmlns:c="{CARDDAV}">{first}{second}</multistatus>"#);
        card_objects(&xml, &base, &urls)
    };
    assert!(batch(&response("b", data)).is_err(), "a card without a version cannot be stored");
    let cards = batch(&response("b", version)).unwrap();
    assert_eq!(cards.len(), 1, "a card without its text is left out");
    assert!(cards[0].url.ends_with("a.vcf"));
    let cards = batch(&response("b", &format!("{version}<c:address-data> </c:address-data>"))).unwrap();
    assert!(cards.len() == 2 && cards[1].ics.is_none(), "an empty text is not a card");
    let nested = format!("<getetag>v<part/>2</getetag>{data}");
    assert!(batch(&response("b", &nested)).is_err());
    let stale = data.replace("Ann", "Stale");
    for ambiguous in [format!("{full}{stale}"), format!("{full}<getetag>v1</getetag>")] {
        assert!(batch(&response("b", &ambiguous)).is_err());
    }
    let two = data.replace("END:VCARD", "END:VCARD&#10;<!-- split -->BEGIN:VCARD&#10;FN:New&#10;END:VCARD");
    let cards = batch(&response("b", &format!("{version}{two}"))).unwrap();
    assert_eq!(cards.len(), 2);
    assert!(cards[0].ics.is_some() && cards[1].ics.is_none(), "two cards in one are handed over without text");
    assert_eq!(batch("").unwrap().len(), 1, "a card that did not come is left out");
    assert!(batch(&first).is_err(), "the same card twice");
    assert!(batch(&response("other", &full)).is_err());
    let cards = batch(&response("b", &full)).unwrap();
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[1].etag, "v2");
    assert!(cards[1].ics.as_deref().unwrap().contains("FN:Ann"));
}

#[test]
fn an_incomplete_calendar_listing_is_never_an_empty_calendar() {
    for xml in [
        r#"<html/>"#,
        r#"<multistatus xmlns="DAV:"><response><href>a.ics</href>
        <status>HTTP/1.1 503 Busy</status></response></multistatus>"#,
        r#"<multistatus xmlns="DAV:"><response><href>a.ics</href><propstat><prop><getetag/></prop>
        <status>HTTP/1.1 404 Missing</status></propstat></response></multistatus>"#,
        r#"<multistatus xmlns="DAV:"><response><propstat><prop><getetag>x</getetag></prop>
        <status>HTTP/1.1 200 OK</status></propstat></response></multistatus>"#,
    ] {
        assert!(calendar_objects(xml, &base()).is_err());
    }
    assert!(calendar_objects(r#"<multistatus xmlns="DAV:"/>"#, &base()).unwrap().is_empty());
}

#[test]
fn reads_principal_home_and_event_data() {
    let xml = r#"<multistatus xmlns="DAV:"><response><href>/p/</href><propstat><prop>
<current-user-principal><href>/principals/me/</href></current-user-principal>
<C:calendar-home-set xmlns:C="urn:ietf:params:xml:ns:caldav"><href>https://other.example.org/home/</href></C:calendar-home-set>
</prop><status>HTTP/1.1 200 OK</status></propstat></response>
<response><href>/dav/calendars/me/work/a%20b.ics</href><propstat><prop><getetag>"e1"</getetag>
<calendar-data xmlns="urn:ietf:params:xml:ns:caldav">BEGIN:VCALENDAR&#13;
END:VCALENDAR</calendar-data></prop></propstat></response></multistatus>"#;
    let all = parse_multistatus(xml, &base()).unwrap();
    assert_eq!(all[0].principal.as_deref(), Some("https://dav.example.org/principals/me/"));
    assert_eq!(all[0].calendar_homes.first().map(String::as_str), Some("https://other.example.org/home/"));
    assert_eq!(all[1].url, "https://dav.example.org/dav/calendars/me/work/a%20b.ics");
    assert_eq!(all[1].etag.as_deref(), Some("\"e1\""));
    assert!(all[1].calendar_data.as_deref().unwrap().starts_with("BEGIN:VCALENDAR"));
}

#[test]
fn reads_address_books_and_cards() {
    let xml = r#"<d:multistatus xmlns:d="DAV:" xmlns:card="urn:ietf:params:xml:ns:carddav">
<d:response><d:href>/p/</d:href><d:propstat><d:prop>
<card:addressbook-home-set><d:href>/addressbooks/me/</d:href></card:addressbook-home-set>
</d:prop></d:propstat></d:response>
<d:response><d:href>/addressbooks/me/contacts/</d:href><d:propstat><d:prop>
<d:resourcetype><d:collection/><card:addressbook/></d:resourcetype></d:prop></d:propstat></d:response>
<d:response><d:href>/addressbooks/me/contacts/1.vcf</d:href><d:propstat><d:prop><d:getetag>"c1"</d:getetag>
<card:address-data>BEGIN:VCARD&#13;
FN:Ann&#13;
END:VCARD</card:address-data></d:prop></d:propstat></d:response></d:multistatus>"#;
    let all = parse_multistatus(xml, &base()).unwrap();
    assert_eq!(all[0].addressbook_homes.first().map(String::as_str), Some("https://dav.example.org/addressbooks/me/"));
    assert!(all[1].is_addressbook && !all[1].is_calendar);
    assert!(all[2].address_data.as_deref().unwrap().contains("FN:Ann"));
}

#[test]
fn login_only_goes_to_trusted_hosts_over_https() {
    let dav = DavClient::new("me", Credentials::Password(String::new()), vec!["*.example.org".into()]).unwrap();
    let ok = |u: &str| dav.may_send_login(&Url::parse(u).unwrap());
    assert!(!ok("https://example.org/.well-known/caldav"), "the domain's own website");
    assert!(!ok("https://www.example.org/.well-known/caldav"), "the domain's own website");
    assert!(ok("https://dav.Example.org/cal/"));
    let exact = DavClient::new("me", Credentials::Password(String::new()), vec!["example.org".into()]).unwrap();
    assert!(exact.may_send_login(&Url::parse("https://example.org/dav/").unwrap()), "the mail server itself");
    assert!(!exact.may_send_login(&Url::parse("https://dav.example.org/").unwrap()), "exact means exact");
    assert!(!ok("https://attacker.example/cal/"), "redirect or href to another host");
    assert!(!ok("https://evilexample.org/"), "not a subdomain, just similar");
    assert!(!ok("http://dav.example.org/"), "never over plain http");
    let local = DavClient::new("me", Credentials::Password(String::new()), vec!["127.0.0.1".into()]).unwrap();
    assert!(local.may_send_login(&Url::parse("http://127.0.0.1:5232/").unwrap()), "test servers on this computer");
    let none = DavClient::new("me", Credentials::Password(String::new()), vec![String::new()]).unwrap();
    assert!(!none.may_send_login(&Url::parse("https://example.org/").unwrap()));
}

#[test]
fn garbage_is_an_error_not_a_panic() {
    assert!(parse_multistatus("<not closed", &base()).is_err());
    assert_eq!(last_segment("https://x/cal/home/"), "home");
}

#[test]
fn non_public_urls_are_rejected_unless_loopback_is_explicitly_trusted() {
    let dav = DavClient::new("me", Credentials::Password(String::new()), vec!["*.example.org".into()]).unwrap();
    assert!(dav.check_url(&Url::parse("https://dav.example.org/cal/").unwrap()).is_ok());
    assert!(dav.check_url(&Url::parse("http://127.0.0.1:8080/cal/").unwrap()).is_err());
    assert!(dav.check_url(&Url::parse("http://169.254.169.254/latest/meta-data/").unwrap()).is_err());
    assert!(dav.check_url(&Url::parse("http://dav.example.org/cal/").unwrap()).is_err());
    let local = DavClient::new("me", Credentials::Password(String::new()), vec!["127.0.0.1".into()]).unwrap();
    assert!(local.check_url(&Url::parse("http://127.0.0.1:5232/cal/").unwrap()).is_ok());
}

#[test]
fn href_preserves_query_and_xml_node_limit_is_enforced() {
    assert_eq!(href_from_url("https://dav.example.org/cal/item.ics?rev=42&fmt=ics"), "/cal/item.ics?rev=42&fmt=ics");
    assert_eq!(href_from_url("/plain/path?x=1"), "/plain/path?x=1");
    let mut huge = String::from(r#"<d:multistatus xmlns:d="DAV:">"#);
    for _ in 0..MAX_DAV_XML_NODES + 10 {
        huge.push_str("<x/>");
    }
    huge.push_str("</d:multistatus>");
    assert!(parse_multistatus(&huge, &base()).is_err(), "oversized XML node tree must be rejected");
}

/// A server on this computer. It answers each request with what `answer` makes of the
/// request's body; `None` stands for an answer too big to take.
async fn serve(answer: impl Fn(&str) -> Option<String> + Send + 'static) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let n = socket.read(&mut buf).await.unwrap_or(0);
                request.extend_from_slice(&buf[..n]);
                if n == 0 || String::from_utf8_lossy(&request).contains("-multiget>") {
                    break;
                }
            }
            let (length, body) = match answer(&String::from_utf8_lossy(&request)) {
                Some(body) => (body.len(), body),
                None => (crate::answer::MAX_ANSWER + 1, String::new()),
            };
            let head = format!("HTTP/1.1 207 Multi-Status\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n");
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body.as_bytes()).await;
        }
    });
    format!("http://{addr}/cal/")
}

fn local_client() -> DavClient {
    DavClient::new("u", Credentials::Password("p".into()), vec!["127.0.0.1".into()]).unwrap()
}

/// The hrefs a multiget asks for.
fn asked(request: &str) -> Vec<&str> {
    request.split("<d:href>").skip(1).filter_map(|rest| rest.split("</d:href>").next()).collect()
}

/// An answer with an event and a card for every name asked for.
fn items(names: &[&str]) -> String {
    let rows: String = names
        .iter()
        .map(|name| {
            format!(
                "<d:response><d:href>{name}</d:href><d:propstat><d:prop><d:getetag>\"1\"</d:getetag>\
                 <c:calendar-data>BEGIN:VCALENDAR&#10;END:VCALENDAR</c:calendar-data>\
                 <card:address-data>BEGIN:VCARD&#10;FN:Ann&#10;END:VCARD</card:address-data></d:prop>\
                 <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>"
            )
        })
        .collect();
    format!(r#"<d:multistatus xmlns:d="DAV:" xmlns:c="{CALDAV}" xmlns:card="{CARDDAV}">{rows}</d:multistatus>"#)
}

/// Review 23 Dec 2026 (CAL-3): a server says "404 Not Found" for an item it listed but
/// cannot give. That refused the whole answer: the calendar, or all contacts, for ever.
#[tokio::test]
async fn an_item_that_is_not_there_does_not_stop_the_others() {
    let base = serve(|request| {
        let gone = "<d:response><d:href>/cal/gone</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>";
        assert!(request.contains("/cal/gone"));
        Some(items(&["/cal/good"]).replace("</d:multistatus>", &format!("{gone}</d:multistatus>")))
    })
    .await;
    let urls = [format!("{base}good"), format!("{base}gone")];
    for got in [local_client().fetch_events(&base, &urls).await, local_client().fetch_cards(&base, &urls).await] {
        let got = got.unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].url.ends_with("good") && got[0].ics.is_some());
    }
}

/// In a list of everything, and for any other status, an answer like that still says
/// that the list is not whole.
#[test]
fn a_status_of_its_own_still_refuses_a_listing() {
    let xml = |status: &str| {
        format!(
            r#"<multistatus xmlns="DAV:"><response><href>a.ics</href><status>{status}</status></response></multistatus>"#
        )
    };
    let missing = xml("HTTP/1.1 404 Not Found");
    assert!(calendar_objects(&missing, &base()).is_err(), "a listing of all events");
    let urls = [base().join("a.ics").unwrap().to_string()];
    assert!(card_objects(&missing, &base(), &urls).unwrap().is_empty());
    for status in ["HTTP/1.1 403 Forbidden", "HTTP/1.1 500 Error", "HTTP/1.1 507 Insufficient Storage"] {
        assert!(card_objects(&xml(status), &base(), &urls).is_err(), "{status}");
    }
}

/// Review 23 Dec 2026 (CAL-4): a batch of 50 big items was over the size limit, every
/// time. It is asked for in smaller parts, and one item too big by itself is left out.
#[tokio::test]
async fn a_batch_that_is_too_big_is_asked_for_in_parts() {
    let base = serve(|request| {
        let names = asked(request);
        // Three at a time are too much, and so is the huge one by itself.
        (names.len() < 3 && !names.contains(&"/cal/huge")).then(|| items(&names))
    })
    .await;
    let urls: Vec<String> = ["a", "b", "c", "huge", "d", "e"].iter().map(|n| format!("{base}{n}")).collect();
    for got in [local_client().fetch_events(&base, &urls).await, local_client().fetch_cards(&base, &urls).await] {
        let names: Vec<String> = got.unwrap().iter().map(|o| last_segment(&o.url)).collect();
        assert_eq!(names, ["a", "b", "c", "d", "e"]);
    }
}
