//! CalDAV (RFC 4791): find a user's calendars and download their events.
//! Read-only for now.

use std::time::Duration;

use reqwest::{Method, StatusCode, header};
use rustle_accounts::Credentials;
use tracing::{debug, instrument, warn};
use url::Url;

use crate::ProtocolError;

const DAV: &str = "DAV:";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const CALSERVER: &str = "http://calendarserver.org/ns/";
const APPLE: &str = "http://apple.com/ns/ical/";
const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
/// Events are downloaded this many at a time.
const MULTIGET_BATCH: usize = 50;
const MAX_REDIRECTS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCalendar {
    /// Full URL of the calendar collection.
    pub url: String,
    pub name: String,
    /// Like `#3A87ADFF`.
    pub color: Option<String>,
    /// Changes whenever anything in the calendar changes, when the server supports it.
    pub ctag: Option<String>,
    /// `false` when the server says the user cannot change it. CalDAV is not asked.
    pub can_edit: bool,
    /// The server's default calendar for new events. CalDAV is not asked.
    pub is_default: bool,
}

/// One event file on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavObject {
    /// Full URL of the `.ics` resource.
    pub url: String,
    pub etag: String,
    pub ics: Option<String>,
}

/// Reads one multiget answer: its text, its address and the items asked for.
type ReadBatch = fn(&str, &Url, &[String]) -> Result<Vec<DavObject>, ProtocolError>;

/// What a refused change means once reading the calendar worked.
pub const READ_ONLY: &str = "this calendar is read-only: the server does not allow changes";

pub struct DavClient {
    http: reqwest::Client,
    username: String,
    creds: Credentials,
    /// Hosts (and their subdomains) that may see the password or token.
    trusted: Vec<String>,
    allows_loopback: bool,
}

/// Is `host` trusted? An entry is an exact host (`mail.example.org`), or
/// `*.example.org` for the hosts under that domain. `*.` never covers
/// `example.org` itself or `www.example.org`: that is the domain's website,
/// often run by someone else than the mail provider.
pub fn host_is_trusted(host: &str, trusted: &[String]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    trusted.iter().any(|t| {
        let t = t.trim_end_matches('.').to_ascii_lowercase();
        match t.strip_prefix("*.") {
            Some(base) => {
                !base.is_empty()
                    && host
                        .strip_suffix(base)
                        .and_then(|sub| sub.strip_suffix('.'))
                        .is_some_and(|sub| !sub.is_empty() && sub != "www")
            }
            None => !t.is_empty() && host == t,
        }
    })
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

impl DavClient {
    /// `trusted`: the only hosts (with their subdomains) that get the login.
    /// Every other host, even one a redirect or reply points to, is asked
    /// without it.
    pub fn new(username: &str, creds: Credentials, trusted: Vec<String>) -> Result<Self, ProtocolError> {
        let allows_loopback = trusted.iter().any(|h| {
            let h = h.trim().to_ascii_lowercase();
            matches!(h.as_str(), "localhost" | "127.0.0.1" | "::1")
        });
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Rustle");
        // Names are always checked: only `localhost` may be this computer, never the local network.
        builder = if allows_loopback {
            builder.dns_resolver(std::sync::Arc::new(crate::net::PublicOrLocalhost))
        } else {
            builder.dns_resolver(std::sync::Arc::new(crate::net::PublicOnly))
        };
        let http = builder.build().map_err(|e| ProtocolError::Http(e.to_string()))?;
        Ok(Self { http, username: username.to_string(), creds, trusted, allows_loopback })
    }

    fn check_url(&self, url: &Url) -> Result<(), ProtocolError> {
        if self.allows_loopback && is_loopback(url) && matches!(url.scheme(), "http" | "https") {
            return Ok(());
        }
        if !crate::net::is_public_url(url, true) {
            return Err(ProtocolError::Http("refusing to contact a non-public or insecure calendar address".into()));
        }
        Ok(())
    }

    /// Send a WebDAV request, following redirects by hand so the method and
    /// body are kept. Returns the final URL and the response text.
    async fn request(&self, method: &str, url: &str, depth: u8, body: String) -> Result<(Url, String), ProtocolError> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|e| ProtocolError::Http(e.to_string()))?;
        let mut url = Url::parse(url).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        self.check_url(&url)?;
        for _ in 0..=MAX_REDIRECTS {
            let mut req = self
                .http
                .request(method.clone(), url.clone())
                .header("Depth", depth.to_string())
                .header(header::CONTENT_TYPE, "application/xml; charset=utf-8")
                .body(body.clone());
            if self.may_send_login(&url) {
                req = match &self.creds {
                    Credentials::Password(pw) => req.basic_auth(&self.username, Some(pw)),
                    Credentials::OAuth2 { access_token } => req.bearer_auth(access_token),
                };
            } else {
                debug!(host = url.host_str().unwrap_or(""), "host not trusted; asking without the login");
            }
            let resp = req.send().await.map_err(|e| ProtocolError::Http(e.without_url().to_string()))?;
            let status = resp.status();
            debug!(method = %method, host = url.host_str().unwrap_or(""), status = status.as_u16(), "dav request");
            if status.is_redirection() {
                let next = resp
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|l| url.join(l).ok())
                    .ok_or_else(|| ProtocolError::Http("redirect without a location".into()))?;
                // Never send the password over plain HTTP because a server said so.
                if next.scheme() != "https" && url.scheme() == "https" {
                    return Err(ProtocolError::Http("server redirected to an insecure address".into()));
                }
                // A server elsewhere never sends us (and the login) to a port on this computer.
                if is_loopback(&next) && !is_loopback(&url) {
                    return Err(ProtocolError::Http("server redirected to this computer".into()));
                }
                self.check_url(&next)?;
                url = next;
                continue;
            }
            if status == StatusCode::FORBIDDEN {
                let body = crate::answer::error_text(resp).await;
                return Err(crate::forbidden("calendar server", &body));
            }
            if status == StatusCode::UNAUTHORIZED {
                return Err(ProtocolError::Auth(format!("calendar server said {}", status.as_u16())));
            }
            // A 206 response can contain well-formed XML and still omit resources.
            if !matches!(status, StatusCode::OK | StatusCode::MULTI_STATUS) {
                return Err(ProtocolError::HttpStatus(status.as_u16()));
            }
            let text = crate::answer::text_up_to(resp, crate::answer::MAX_ANSWER).await?;
            return Ok((url, text));
        }
        Err(ProtocolError::Http("too many redirects".into()))
    }

    /// Create (`etag` None) or replace (`etag` Some) an event file. Returns the
    /// new etag when the server sends one. Fails if someone else changed it first.
    #[instrument(skip_all)]
    pub async fn put_event(&self, url: &str, ics: &str, etag: Option<&str>) -> Result<Option<String>, ProtocolError> {
        let target = Url::parse(url).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        self.check_url(&target)?;
        let mut req = self
            .http
            .put(target.clone())
            .header(header::CONTENT_TYPE, "text/calendar; charset=utf-8")
            .body(ics.to_string());
        req = match etag {
            Some(tag) if matches!(tag.trim(), "" | "*") => return Err(incomplete_calendar()),
            Some(tag) => req.header(header::IF_MATCH, tag),
            None => req.header(header::IF_NONE_MATCH, "*"),
        };
        let resp = self.send_write(req, &target).await?;
        Ok(resp.headers().get(header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_string))
    }

    /// Delete an event file. Gone already counts as done.
    #[instrument(skip_all)]
    pub async fn delete_event(&self, url: &str, etag: Option<&str>) -> Result<(), ProtocolError> {
        let target = Url::parse(url).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        self.check_url(&target)?;
        let mut req = self.http.delete(target.clone());
        if let Some(tag) = etag {
            req = req.header(header::IF_MATCH, tag);
        }
        match self.send_write(req, &target).await {
            Err(ProtocolError::HttpStatus(404 | 410)) => Ok(()),
            other => other.map(|_| ()),
        }
    }

    async fn send_write(
        &self,
        mut req: reqwest::RequestBuilder,
        url: &Url,
    ) -> Result<reqwest::Response, ProtocolError> {
        if !self.may_send_login(url) {
            return Err(ProtocolError::Http("refusing to change events on a server that isn't trusted".into()));
        }
        req = match &self.creds {
            Credentials::Password(pw) => req.basic_auth(&self.username, Some(pw)),
            Credentials::OAuth2 { access_token } => req.bearer_auth(access_token),
        };
        let resp = req.send().await.map_err(|e| ProtocolError::Http(e.without_url().to_string()))?;
        let status = resp.status();
        debug!(host = url.host_str().unwrap_or(""), status = status.as_u16(), "dav write");
        if status == StatusCode::UNAUTHORIZED {
            return Err(ProtocolError::Auth("calendar server said 401".into()));
        }
        // Reading worked, so this is about the calendar, not the login.
        if status == StatusCode::FORBIDDEN {
            return Err(ProtocolError::Http(READ_ONLY.into()));
        }
        if status == StatusCode::PRECONDITION_FAILED {
            return Err(ProtocolError::Http("the event was changed somewhere else; sync and try again".into()));
        }
        if !status.is_success() {
            return Err(ProtocolError::HttpStatus(status.as_u16()));
        }
        Ok(resp)
    }

    /// The login only goes to trusted hosts, and only over https (or to this computer).
    fn may_send_login(&self, url: &Url) -> bool {
        let secure = url.scheme() == "https" || (self.allows_loopback && is_loopback(url));
        secure && url.host_str().is_some_and(|h| host_is_trusted(h, &self.trusted))
    }

    /// First calendar home for callers that only need one.
    #[instrument(skip_all)]
    pub async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, ProtocolError> {
        Ok(self.find_calendar_homes(start).await?.into_iter().next())
    }

    /// The complete set is needed before reconciling local collections.
    #[instrument(skip_all)]
    pub async fn find_calendar_homes(&self, start: &str) -> Result<Vec<String>, ProtocolError> {
        self.find_homes(start, "c:calendar-home-set", |row| row.calendar_homes).await
    }

    async fn find_homes(
        &self,
        start: &str,
        property: &str,
        select: fn(DavResponse) -> Vec<String>,
    ) -> Result<Vec<String>, ProtocolError> {
        let body = propfind(&["d:current-user-principal", property]);
        let mut next = start.to_owned();
        for step in 0..2 {
            let (base, text) = self.request("PROPFIND", &next, 0, body.clone()).await?;
            let mut rows = parse_multistatus(&text, &base)?;
            // Depth zero describes a single resource. Never accept a partial set of homes.
            if rows.len() != 1 || rows[0].incomplete_homes {
                return Err(ProtocolError::Http("incomplete DAV home discovery, sync again".into()));
            }
            let mut row = rows.remove(0);
            let principal = row.principal.take();
            let mut homes = select(row);
            if !homes.is_empty() {
                let mut seen = std::collections::HashSet::new();
                homes.retain(|home| seen.insert(home.clone()));
                return Ok(homes);
            }
            let Some(url) = principal else { break };
            if step > 0 || url == next {
                break;
            }
            next = url;
        }
        Ok(Vec::new())
    }

    /// The calendars (that can hold events) inside the home folder.
    #[instrument(skip_all)]
    pub async fn list_calendars(&self, home: &str) -> Result<Vec<RemoteCalendar>, ProtocolError> {
        let body = propfind(&[
            "d:displayname",
            "d:resourcetype",
            "cs:getctag",
            "ic:calendar-color",
            "c:supported-calendar-component-set",
        ]);
        let (base, text) = self.request("PROPFIND", home, 1, body).await?;
        calendar_list(&text, &base)
    }

    /// Every event in a calendar, with its version tag but not its content.
    #[instrument(skip_all)]
    pub async fn list_events(&self, calendar: &str) -> Result<Vec<DavObject>, ProtocolError> {
        let body = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<c:calendar-query xmlns:d="DAV:" xmlns:c="{CALDAV}">
  <d:prop><d:getetag/></d:prop>
  <c:filter><c:comp-filter name="VCALENDAR"><c:comp-filter name="VEVENT"/></c:comp-filter></c:filter>
</c:calendar-query>"#
        );
        let (base, text) = self.request("REPORT", calendar, 1, body).await?;
        calendar_objects(&text, &base)
    }

    /// Download these events (full URLs from `list_events`).
    #[instrument(skip_all, fields(count = urls.len()))]
    pub async fn fetch_events(&self, calendar: &str, urls: &[String]) -> Result<Vec<DavObject>, ProtocolError> {
        let body = |hrefs: &str| {
            format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<c:calendar-multiget xmlns:d="DAV:" xmlns:c="{CALDAV}">
  <d:prop><d:getetag/><c:calendar-data/></d:prop>
  {hrefs}
</c:calendar-multiget>"#
            )
        };
        self.multiget(calendar, urls, body, |text, base, _| fetched_events(text, base)).await
    }

    /// Ask for these items by name, a batch at a time. A batch whose answer is over the
    /// size limit is asked for again in halves. One item too big by itself is not in the
    /// result, and the callers treat it like any item that did not come.
    async fn multiget(
        &self,
        collection: &str,
        urls: &[String],
        body: fn(&str) -> String,
        read: ReadBatch,
    ) -> Result<Vec<DavObject>, ProtocolError> {
        let mut out = Vec::new();
        // The next batch is at the end.
        let mut waiting: Vec<&[String]> = urls.chunks(MULTIGET_BATCH).rev().collect();
        while let Some(batch) = waiting.pop() {
            let hrefs: String =
                batch.iter().map(|u| format!("<d:href>{}</d:href>", xml_escape(&href_from_url(u)))).collect();
            match self.request("REPORT", collection, 1, body(&hrefs)).await {
                Ok((base, text)) => out.extend(read(&text, &base, batch)?),
                Err(e) if !crate::answer::is_too_big(&e) => return Err(e),
                Err(_) if batch.len() > 1 => {
                    let (first, second) = batch.split_at(batch.len() / 2);
                    debug!(count = batch.len(), "answer too big; asking in halves");
                    waiting.extend([second, first]);
                }
                Err(e) => warn!(error = %e, "one item is too big to download; left out"),
            }
        }
        Ok(out)
    }
}

impl DavClient {
    /// First address book home for callers that only need one.
    #[instrument(skip_all)]
    pub async fn find_addressbook_home(&self, start: &str) -> Result<Option<String>, ProtocolError> {
        Ok(self.find_addressbook_homes(start).await?.into_iter().next())
    }

    /// Find every address book home before listing any cards.
    #[instrument(skip_all)]
    pub async fn find_addressbook_homes(&self, start: &str) -> Result<Vec<String>, ProtocolError> {
        self.find_homes(start, "card:addressbook-home-set", |row| row.addressbook_homes).await
    }

    /// The address books inside the home folder (URLs).
    #[instrument(skip_all)]
    pub async fn list_addressbooks(&self, home: &str) -> Result<Vec<String>, ProtocolError> {
        let (base, text) = self.request("PROPFIND", home, 1, propfind(&["d:resourcetype"])).await?;
        let rows = collection_rows(&text, &base, incomplete_book)?;
        Ok(rows.into_iter().filter(|r| r.is_addressbook).map(|r| r.url).collect())
    }

    /// Every card in an address book, with its version tag but not its content.
    #[instrument(skip_all)]
    pub async fn list_cards(&self, book: &str) -> Result<Vec<DavObject>, ProtocolError> {
        let (base, text) = self.request("PROPFIND", book, 1, propfind(&["d:getetag", "d:resourcetype"])).await?;
        collection_rows(&text, &base, incomplete_book)?
            .into_iter()
            .filter(|r| !r.is_addressbook && r.url.trim_end_matches('/') != base.as_str().trim_end_matches('/'))
            .map(|r| Ok(DavObject { etag: r.etag.ok_or_else(incomplete_book)?, url: r.url, ics: None }))
            .collect()
    }

    /// Download these cards; the vCard text comes in `DavObject::ics`.
    #[instrument(skip_all, fields(count = urls.len()))]
    pub async fn fetch_cards(&self, book: &str, urls: &[String]) -> Result<Vec<DavObject>, ProtocolError> {
        let body = |hrefs: &str| {
            format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<card:addressbook-multiget xmlns:d="DAV:" xmlns:card="{CARDDAV}">
  <d:prop><d:getetag/><card:address-data/></d:prop>
  {hrefs}
</card:addressbook-multiget>"#
            )
        };
        self.multiget(book, urls, body, card_objects).await
    }
}

/// The cards of one REPORT answer. A card nobody asked for, or one that came
/// twice, refuses the whole answer. A card that did not come, or came without
/// its text, is left out of the result. One that is not a single whole vCard
/// comes without its text (`ics` is `None`). The caller keeps its last good
/// copy of both, so one odd card never stops the rest of the address book.
fn card_objects(text: &str, base: &Url, requested: &[String]) -> Result<Vec<DavObject>, ProtocolError> {
    let mut out = Vec::with_capacity(requested.len());
    let mut waiting: std::collections::HashSet<_> = requested.iter().map(String::as_str).collect();
    for r in parse_rows(text, base, Some(incomplete_book), Missing::LeftOut)? {
        if !waiting.remove(r.url.as_str()) {
            return Err(incomplete_book());
        }
        let Some(data) = r.address_data else { continue };
        let etag = r.etag.ok_or_else(incomplete_book)?;
        out.push(DavObject { etag, url: r.url, ics: Some(data).filter(|s| crate::contacts::single_vcard(s)) });
    }
    Ok(out)
}

/// Relative `<d:href>` for a multiget request: preserves path and query string, drops fragment.
fn href_from_url(raw: &str) -> String {
    match Url::parse(raw) {
        Ok(u) => match u.query() {
            Some(q) => format!("{}?{q}", u.path()),
            None => u.path().to_string(),
        },
        Err(_) => raw.to_string(),
    }
}

fn propfind(props: &[&str]) -> String {
    let props: String = props.iter().map(|p| format!("<{p}/>")).collect();
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<d:propfind xmlns:d="DAV:" xmlns:c="{CALDAV}" xmlns:cs="{CALSERVER}" xmlns:ic="{APPLE}" xmlns:card="{CARDDAV}"><d:prop>{props}</d:prop></d:propfind>"#
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn last_segment(url: &str) -> String {
    url.trim_end_matches('/').rsplit('/').next().unwrap_or(url).to_string()
}

/// What Rustle reads from one `<response>` of a multistatus reply.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct DavResponse {
    url: String,
    display_name: Option<String>,
    is_calendar: bool,
    has_resource_type: bool,
    is_collection: bool,
    supports_events: bool,
    principal: Option<String>,
    calendar_homes: Vec<String>,
    incomplete_homes: bool,
    etag: Option<String>,
    ctag: Option<String>,
    color: Option<String>,
    calendar_data: Option<String>,
    is_addressbook: bool,
    addressbook_homes: Vec<String>,
    address_data: Option<String>,
}

/// Cap XML DOM nodes in a single DAV multistatus reply to prevent CPU/memory bombs. One
/// event in the list of all events is about 20 nodes, so this allows some 50,000 events;
/// the answer itself is also capped at 20 MB.
const MAX_DAV_XML_NODES: u32 = 1_000_000;

fn incomplete_book() -> ProtocolError {
    ProtocolError::Http("incomplete address book response, sync again".into())
}

/// Even for an empty collection, Depth:1 PROPFIND must describe the collection itself.
/// A calendar-query REPORT, in contrast, can legitimately contain no responses.
fn collection_rows(
    xml: &str,
    base: &Url,
    incomplete: fn() -> ProtocolError,
) -> Result<Vec<DavResponse>, ProtocolError> {
    let rows = parse_rows(xml, base, Some(incomplete), Missing::Refused)?;
    let mut seen = std::collections::HashSet::new();
    let mut found = false;
    for row in &rows {
        if !row.has_resource_type || !seen.insert(row.url.as_str()) {
            return Err(incomplete());
        }
        if row.url.trim_end_matches('/') == base.as_str().trim_end_matches('/') {
            if found || !(row.is_collection || row.is_calendar || row.is_addressbook) {
                return Err(incomplete());
            }
            found = true;
        }
    }
    if !found {
        return Err(incomplete());
    }
    Ok(rows)
}

fn incomplete_calendar() -> ProtocolError {
    ProtocolError::Http("incomplete calendar listing, sync again".into())
}

fn calendar_list(xml: &str, base: &Url) -> Result<Vec<RemoteCalendar>, ProtocolError> {
    Ok(collection_rows(xml, base, incomplete_calendar)?
        .into_iter()
        .filter(|r| r.is_calendar && r.supports_events)
        .map(|r| RemoteCalendar {
            name: r.display_name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| last_segment(&r.url)),
            url: r.url,
            color: r.color,
            ctag: r.ctag,
            can_edit: true,
            is_default: false,
        })
        .collect())
}

fn component_content(node: roxmltree::Node<'_, '_>) -> bool {
    node.is_element() || (node.is_text() && !node.text().unwrap_or("").trim().is_empty())
}

/// Only a complete component set can rule out events. Skipping even one
/// unreadable entry could make sync delete a calendar and all its events.
fn supports_events(set: roxmltree::Node<'_, '_>) -> Result<bool, ProtocolError> {
    let mut seen = false;
    let mut events = false;
    for comp in set.children().filter(|n| component_content(*n)) {
        if !comp.has_tag_name((CALDAV, "comp")) || comp.children().any(component_content) {
            return Err(incomplete_calendar());
        }
        // A lookup by local name alone can also match a namespaced attribute.
        let mut names = comp.attributes().filter(|a| a.name().eq_ignore_ascii_case("name"));
        let attr = names.next().ok_or_else(incomplete_calendar)?;
        if attr.namespace().is_some() || attr.name() != "name" || names.next().is_some() {
            return Err(incomplete_calendar());
        }
        let name = attr.value().trim();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(incomplete_calendar());
        }
        seen = true;
        events |= name.eq_ignore_ascii_case("VEVENT");
    }
    if !seen {
        return Err(incomplete_calendar());
    }
    Ok(events)
}

/// Every event of a calendar, as listed: the answer has to be whole.
fn calendar_objects(xml: &str, base: &Url) -> Result<Vec<DavObject>, ProtocolError> {
    events_of(parse_rows(xml, base, Some(incomplete_calendar), Missing::Refused)?)
}

/// The events asked for by name (a multiget): one the server does not have is not in
/// the result, and the caller keeps its last good copy.
fn fetched_events(xml: &str, base: &Url) -> Result<Vec<DavObject>, ProtocolError> {
    events_of(parse_rows(xml, base, Some(incomplete_calendar), Missing::LeftOut)?)
}

fn events_of(rows: Vec<DavResponse>) -> Result<Vec<DavObject>, ProtocolError> {
    rows.into_iter()
        .map(|r| {
            let etag = r.etag.ok_or_else(incomplete_calendar)?;
            Ok(DavObject { etag, url: r.url, ics: r.calendar_data })
        })
        .collect()
}

fn parse_multistatus(xml: &str, base: &Url) -> Result<Vec<DavResponse>, ProtocolError> {
    parse_rows(xml, base, None, Missing::Refused)
}

/// What a `<response>` that only says "404 Not Found" means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Missing {
    /// In a listing: the answer is not whole.
    Refused,
    /// In a multiget: how the server says that it cannot give this one (RFC 4791 §7.9).
    LeftOut,
}

/// A response with nothing but its address and one "not found".
fn only_not_found(response: roxmltree::Node<'_, '_>) -> bool {
    let children = |name| response.children().filter(move |c| c.has_tag_name((DAV, name)));
    let mut statuses = children("status");
    let code = statuses.next().and_then(|s| s.text()).and_then(|s| s.split_whitespace().nth(1));
    code == Some("404") && statuses.next().is_none() && children("propstat").next().is_none()
}

/// During reconciliation a second href, status or property block can contradict
/// the first one. Discovery is allowed to be more lenient than a destructive sync.
fn dav_child<'a, 'input>(
    parent: roxmltree::Node<'a, 'input>,
    name: &str,
    required: Option<fn() -> ProtocolError>,
) -> Result<Option<roxmltree::Node<'a, 'input>>, ProtocolError> {
    let mut matching = parent.children().filter(|n| n.has_tag_name((DAV, name)));
    let child = matching.next();
    if let Some(incomplete) = required
        && (child.is_none() || matching.next().is_some())
    {
        return Err(incomplete());
    }
    Ok(child)
}

fn ambiguous_resource_type(resource: roxmltree::Node<'_, '_>) -> bool {
    resource.descendants().any(|n| {
        if !n.is_element() {
            return false;
        }
        let name = n.tag_name().name();
        let expected = if name.eq_ignore_ascii_case("calendar") {
            (CALDAV, "calendar")
        } else if name.eq_ignore_ascii_case("addressbook") {
            (CARDDAV, "addressbook")
        } else {
            return false;
        };
        n.parent() != Some(resource) || !n.has_tag_name(expected)
    })
}

// Comments can split a single DAV value. Trim only after joining its text nodes.
fn fragments(node: roxmltree::Node<'_, '_>) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn href_text(node: roxmltree::Node<'_, '_>) -> Option<String> {
    if node.children().any(|n| n.is_element()) {
        return None;
    }
    let value = fragments(node);
    (!value.trim().is_empty()).then_some(value)
}

fn read_home_set(property: roxmltree::Node<'_, '_>, base: &Url, homes: &mut Vec<String>) -> bool {
    for node in property.children().filter(|n| component_content(*n)) {
        if !node.has_tag_name((DAV, "href")) {
            return false;
        }
        let Some(url) = href_text(node).and_then(|href| base.join(href.trim()).ok()) else { return false };
        if is_loopback(&url) && !is_loopback(base) {
            return false;
        }
        homes.push(url.to_string());
    }
    true
}

fn parse_rows(
    xml: &str,
    base: &Url,
    required: Option<fn() -> ProtocolError>,
    missing: Missing,
) -> Result<Vec<DavResponse>, ProtocolError> {
    let strict = required.is_some();
    let incomplete = required.unwrap_or(incomplete_calendar);
    let doc = crate::bounded_xml::read(xml, MAX_DAV_XML_NODES)
        .map_err(|e| ProtocolError::Http(format!("bad server reply: {e}")))?;
    let is = |n: &roxmltree::Node, ns: &str, name: &str| {
        n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == Some(ns)
    };
    // An address on this computer only counts in an answer from this computer: a server
    // elsewhere must not point the next request (and the login) at a local port.
    let resolve = |href: &str| match base.join(href.trim()) {
        Ok(u) if is_loopback(&u) && !is_loopback(base) => None,
        Ok(u) => Some(u.to_string()),
        Err(_) => Some(href.trim().to_string()),
    };
    let child_href = |n: roxmltree::Node| {
        let href = n.children().find(|c| is(c, DAV, "href")).and_then(href_text)?;
        resolve(&href)
    };
    let mut out = Vec::new();
    let root = doc.root_element();
    if !is(&root, DAV, "multistatus") {
        return Err(incomplete());
    }
    for resp in root.children().filter(|n| n.is_element()) {
        if !is(&resp, DAV, "response") {
            if strict && !is(&resp, DAV, "responsedescription") && !is(&resp, DAV, "sync-token") {
                return Err(incomplete());
            }
            continue;
        }
        let value = dav_child(resp, "href", required)?.and_then(href_text);
        let href = value.as_deref().unwrap_or("").trim();
        if strict && (href.is_empty() || base.join(href).is_err()) {
            return Err(incomplete());
        }
        if strict && resp.children().any(|c| is(&c, DAV, "status")) {
            if missing == Missing::LeftOut && only_not_found(resp) {
                continue;
            }
            return Err(incomplete());
        }
        let Some(url) = resolve(href) else {
            if strict {
                return Err(incomplete());
            }
            continue;
        };
        let mut r = DavResponse { url, ..Default::default() };
        let mut component_sets = Vec::new();
        let mut seen_properties = std::collections::HashSet::new();
        for propstat in resp.children().filter(|c| is(c, DAV, "propstat")) {
            let status = dav_child(propstat, "status", required)?
                .and_then(|s| s.text())
                .and_then(|s| s.split_whitespace().nth(1));
            let ok = status.map_or(!strict, |code| code == "200");
            let Some(prop) = dav_child(propstat, "prop", required)? else { continue };
            for p in prop.children().filter(|c| c.is_element()) {
                let property = (p.tag_name().namespace(), p.tag_name().name());
                let homes = match property {
                    (Some(CALDAV), "calendar-home-set") => Some(&mut r.calendar_homes),
                    (Some(CARDDAV), "addressbook-home-set") => Some(&mut r.addressbook_homes),
                    _ => None,
                };
                if let Some(homes) = homes {
                    r.incomplete_homes |= !seen_properties.insert(property)
                        || match status {
                            Some("200") => !read_home_set(p, base, homes),
                            None => {
                                read_home_set(p, base, homes);
                                true
                            }
                            Some("404") => false,
                            _ => true,
                        };
                    continue;
                }
                // A failed property can contradict a successful one in either order.
                // Count both before discarding unavailable values.
                if strict
                    && matches!(
                        property,
                        (Some(DAV), "resourcetype" | "getetag")
                            | (Some(CALDAV), "calendar-data" | "supported-calendar-component-set")
                            | (Some(CARDDAV), "address-data")
                    )
                    && !seen_properties.insert(property)
                {
                    return Err(incomplete());
                }
                if !ok {
                    continue;
                }
                let text = || {
                    let value = fragments(p);
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                };
                if strict
                    && matches!(
                        property,
                        (Some(DAV), "getetag") | (Some(CARDDAV), "address-data") | (Some(CALDAV), "calendar-data")
                    )
                    && p.children().any(|n| n.is_element())
                {
                    return Err(incomplete());
                }
                match property {
                    (Some(DAV), "displayname") => r.display_name = text(),
                    (Some(DAV), "resourcetype") => {
                        // A misplaced or unqualified marker cannot establish that
                        // a calendar or address book has become an ordinary folder.
                        if strict && ambiguous_resource_type(p) {
                            return Err(incomplete());
                        }
                        r.has_resource_type = true;
                        r.is_collection = p.children().any(|c| is(&c, DAV, "collection"));
                        r.is_calendar = p.children().any(|c| is(&c, CALDAV, "calendar"));
                        r.is_addressbook = p.children().any(|c| is(&c, CARDDAV, "addressbook"));
                    }
                    (Some(CARDDAV), "address-data") => r.address_data = Some(fragments(p)),
                    (Some(DAV), "current-user-principal") => r.principal = child_href(p),
                    (Some(DAV), "getetag") => r.etag = text(),
                    (Some(CALDAV), "calendar-data") => r.calendar_data = Some(fragments(p)),
                    (Some(CALDAV), "supported-calendar-component-set") => component_sets.push(p),
                    (Some(CALSERVER), "getctag") => r.ctag = text(),
                    (Some(APPLE), "calendar-color") => r.color = text(),
                    _ => {}
                }
            }
        }
        // Some servers return an empty property on the home collection. A
        // populated set on a non-calendar instead contradicts the type.
        let has_components = || component_sets.iter().any(|set| set.children().any(component_content));
        if strict && !r.is_calendar && has_components() {
            return Err(incomplete());
        }
        if strict && r.is_calendar {
            r.supports_events = match component_sets.as_slice() {
                [] => true,
                [set] => supports_events(*set)?,
                _ => return Err(incomplete()),
            };
        }
        out.push(r);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
