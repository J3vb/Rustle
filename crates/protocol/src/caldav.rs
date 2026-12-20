//! CalDAV (RFC 4791): find a user's calendars and download their events.
//! Read-only for now.

use std::time::Duration;

use reqwest::{Method, StatusCode, header};
use rustle_accounts::Credentials;
use tracing::{debug, instrument};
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
}

/// One event file on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DavObject {
    /// Full URL of the `.ics` resource.
    pub url: String,
    pub etag: String,
    pub ics: Option<String>,
}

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

    /// Find the folder that holds the user's calendars, starting from a server
    /// address, a `/.well-known/caldav` address, or a principal URL.
    #[instrument(skip_all)]
    pub async fn find_calendar_home(&self, start: &str) -> Result<Option<String>, ProtocolError> {
        let body = propfind(&["d:current-user-principal", "c:calendar-home-set"]);
        let (base, text) = self.request("PROPFIND", start, 0, body.clone()).await?;
        let first = parse_multistatus(&text, &base)?.into_iter().next().unwrap_or_default();
        if let Some(home) = first.calendar_home {
            return Ok(Some(home));
        }
        let Some(principal) = first.principal else { return Ok(None) };
        let (base, text) = self.request("PROPFIND", &principal, 0, body).await?;
        Ok(parse_multistatus(&text, &base)?.into_iter().find_map(|r| r.calendar_home))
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
        let mut out = Vec::new();
        for chunk in urls.chunks(MULTIGET_BATCH) {
            let hrefs: String =
                chunk.iter().map(|u| format!("<d:href>{}</d:href>", xml_escape(&href_from_url(u)))).collect();
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<c:calendar-multiget xmlns:d="DAV:" xmlns:c="{CALDAV}">
  <d:prop><d:getetag/><c:calendar-data/></d:prop>
  {hrefs}
</c:calendar-multiget>"#
            );
            let (base, text) = self.request("REPORT", calendar, 1, body).await?;
            out.extend(calendar_objects(&text, &base)?);
        }
        Ok(out)
    }
}

impl DavClient {
    /// Find the folder that holds the user's address books (CardDAV), like
    /// [`DavClient::find_calendar_home`].
    #[instrument(skip_all)]
    pub async fn find_addressbook_home(&self, start: &str) -> Result<Option<String>, ProtocolError> {
        let body = propfind(&["d:current-user-principal", "card:addressbook-home-set"]);
        let (base, text) = self.request("PROPFIND", start, 0, body.clone()).await?;
        let first = parse_multistatus(&text, &base)?.into_iter().next().unwrap_or_default();
        if let Some(home) = first.addressbook_home {
            return Ok(Some(home));
        }
        let Some(principal) = first.principal else { return Ok(None) };
        let (base, text) = self.request("PROPFIND", &principal, 0, body).await?;
        Ok(parse_multistatus(&text, &base)?.into_iter().find_map(|r| r.addressbook_home))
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
        let mut out = Vec::new();
        for chunk in urls.chunks(MULTIGET_BATCH) {
            let hrefs: String =
                chunk.iter().map(|u| format!("<d:href>{}</d:href>", xml_escape(&href_from_url(u)))).collect();
            let body = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
<card:addressbook-multiget xmlns:d="DAV:" xmlns:card="{CARDDAV}">
  <d:prop><d:getetag/><card:address-data/></d:prop>
  {hrefs}
</card:addressbook-multiget>"#
            );
            let (base, text) = self.request("REPORT", book, 1, body).await?;
            out.extend(card_objects(&text, &base, chunk)?);
        }
        Ok(out)
    }
}

/// Only accept complete REPORT batches so a partial response never advances sync.
fn card_objects(text: &str, base: &Url, requested: &[String]) -> Result<Vec<DavObject>, ProtocolError> {
    let mut out = Vec::with_capacity(requested.len());
    let mut missing: std::collections::HashSet<_> = requested.iter().map(String::as_str).collect();
    for r in parse_rows(text, base, Some(incomplete_book))? {
        if !missing.remove(r.url.as_str()) {
            return Err(incomplete_book());
        }
        let data = r.address_data.filter(|s| crate::contacts::single_vcard(s)).ok_or_else(incomplete_book)?;
        out.push(DavObject { etag: r.etag.ok_or_else(incomplete_book)?, url: r.url, ics: Some(data) });
    }
    if !missing.is_empty() {
        return Err(incomplete_book());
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
    calendar_home: Option<String>,
    etag: Option<String>,
    ctag: Option<String>,
    color: Option<String>,
    calendar_data: Option<String>,
    is_addressbook: bool,
    addressbook_home: Option<String>,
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
    let rows = parse_rows(xml, base, Some(incomplete))?;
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

fn calendar_objects(xml: &str, base: &Url) -> Result<Vec<DavObject>, ProtocolError> {
    parse_rows(xml, base, Some(incomplete_calendar))?
        .into_iter()
        .map(|r| {
            let etag = r.etag.ok_or_else(incomplete_calendar)?;
            Ok(DavObject { etag, url: r.url, ics: r.calendar_data })
        })
        .collect()
}

fn parse_multistatus(xml: &str, base: &Url) -> Result<Vec<DavResponse>, ProtocolError> {
    parse_rows(xml, base, None)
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

fn parse_rows(
    xml: &str,
    base: &Url,
    required: Option<fn() -> ProtocolError>,
) -> Result<Vec<DavResponse>, ProtocolError> {
    let strict = required.is_some();
    let incomplete = required.unwrap_or(incomplete_calendar);
    let opts = roxmltree::ParsingOptions { nodes_limit: MAX_DAV_XML_NODES, ..Default::default() };
    let doc = roxmltree::Document::parse_with_options(xml, opts)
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
    let child_href =
        |n: roxmltree::Node| n.children().find(|c| is(c, DAV, "href")).and_then(|h| h.text()).and_then(resolve);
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
        let href = dav_child(resp, "href", required)?.and_then(|h| h.text()).unwrap_or("").trim();
        if strict && (href.is_empty() || base.join(href).is_err() || resp.children().any(|c| is(&c, DAV, "status"))) {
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
            let ok = dav_child(propstat, "status", required)?
                .and_then(|s| s.text())
                .map_or(!strict, |s| s.split_whitespace().nth(1) == Some("200"));
            let Some(prop) = dav_child(propstat, "prop", required)? else { continue };
            for p in prop.children().filter(|c| c.is_element()) {
                let property = (p.tag_name().namespace(), p.tag_name().name());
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
                // An XML comment can split a single value, including the version suffix.
                // Join direct text nodes before trimming the outside of a scalar property.
                let fragments = || p.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect::<String>();
                let text = || {
                    let value = fragments();
                    let trimmed = value.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                };
                if strict
                    && matches!(property, (Some(DAV), "getetag") | (Some(CARDDAV), "address-data"))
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
                    (Some(CARDDAV), "addressbook-home-set") => r.addressbook_home = child_href(p),
                    (Some(CARDDAV), "address-data") => r.address_data = Some(fragments()),
                    (Some(DAV), "current-user-principal") => r.principal = child_href(p),
                    (Some(DAV), "getetag") => r.etag = text(),
                    (Some(CALDAV), "calendar-home-set") => r.calendar_home = child_href(p),
                    (Some(CALDAV), "calendar-data") => r.calendar_data = p.text().map(str::to_string),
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
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://dav.example.org/dav/calendars/me/").unwrap()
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
        assert!(from_web[0].principal.is_none() && from_web[0].calendar_home.is_none(), "{:?}", from_web[0]);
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
        let home = rows[0].addressbook_home.as_deref();
        assert_eq!(home, Some("https://dav.example.org/dav/addressbooks/me/"));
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

    #[test]
    fn a_card_batch_requires_one_version_and_nonempty_data_per_requested_url() {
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
        for props in [data, version, &format!("{version}<c:address-data> </c:address-data>")] {
            assert!(batch(&response("b", props)).is_err());
        }
        let nested = format!("<getetag>v<part/>2</getetag>{data}");
        assert!(batch(&response("b", &nested)).is_err());
        let stale = data.replace("Ann", "Stale");
        for ambiguous in [format!("{full}{stale}"), format!("{full}<getetag>v1</getetag>")] {
            assert!(batch(&response("b", &ambiguous)).is_err());
        }
        let two = data.replace("END:VCARD", "END:VCARD&#10;<!-- split -->BEGIN:VCARD&#10;FN:New&#10;END:VCARD");
        assert!(batch(&response("b", &format!("{version}{two}"))).is_err());
        assert!(batch("").is_err());
        assert!(batch(&first).is_err());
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
        assert_eq!(all[0].calendar_home.as_deref(), Some("https://other.example.org/home/"));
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
        assert_eq!(all[0].addressbook_home.as_deref(), Some("https://dav.example.org/addressbooks/me/"));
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
        assert_eq!(
            href_from_url("https://dav.example.org/cal/item.ics?rev=42&fmt=ics"),
            "/cal/item.ics?rev=42&fmt=ics"
        );
        assert_eq!(href_from_url("/plain/path?x=1"), "/plain/path?x=1");
        let mut huge = String::from(r#"<d:multistatus xmlns:d="DAV:">"#);
        for _ in 0..MAX_DAV_XML_NODES + 10 {
            huge.push_str("<x/>");
        }
        huge.push_str("</d:multistatus>");
        assert!(parse_multistatus(&huge, &base()).is_err(), "oversized XML node tree must be rejected");
    }
}
