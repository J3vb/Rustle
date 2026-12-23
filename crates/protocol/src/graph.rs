//! Outlook calendars through Microsoft Graph. Graph speaks JSON, not
//! iCalendar, so each event is turned into a small `.ics` text and stored
//! like a CalDAV event. Repeating events come already expanded
//! (`calendarView`), for a window around today.

use std::time::Duration;

use chrono::{DateTime, NaiveDateTime, Utc};
use reqwest::{StatusCode, header};
use serde_json::Value;
use tracing::{debug, instrument};
use url::Url;

use crate::ProtocolError;
use crate::caldav::{DavObject, RemoteCalendar};
use rustle_calendar::{EventFields, ReminderChoice, When};

pub const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";
/// Graph pages are followed at most this many times per list.
const MAX_PAGES: usize = 4000;
const PREFER: &str = "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"";

fn incomplete() -> ProtocolError {
    ProtocolError::Http("incomplete Graph reply, sync again".into())
}

pub struct GraphClient {
    http: reqwest::Client,
    token: String,
    base: Url,
}

impl GraphClient {
    /// `base` is [`GRAPH_BASE`] except in tests. The token only goes to its host.
    pub fn new(access_token: &str, base: &str) -> Result<Self, ProtocolError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("Rustle")
            .build()
            .map_err(|e| ProtocolError::Http(e.to_string()))?;
        let base =
            Url::parse(base.trim_end_matches('/')).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        if !matches!(base.scheme(), "http" | "https") || base.cannot_be_a_base() {
            return Err(ProtocolError::Http("bad Graph address".into()));
        }
        Ok(Self { http, token: access_token.to_string(), base })
    }

    fn same_origin(&self, url: &Url) -> bool {
        url.scheme() == self.base.scheme()
            && url.host_str() == self.base.host_str()
            && url.port_or_known_default() == self.base.port_or_known_default()
    }

    async fn get_json(&self, url: &str) -> Result<Value, ProtocolError> {
        let url = Url::parse(url).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        if !self.same_origin(&url) {
            return Err(ProtocolError::Http("Graph pointed to another server; not following".into()));
        }
        let resp = self
            .http
            .get(url.clone())
            .bearer_auth(&self.token)
            .header("Prefer", PREFER)
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| ProtocolError::Http(e.without_url().to_string()))?;
        let status = resp.status();
        debug!(path = url.path(), status = status.as_u16(), "graph request");
        if status == StatusCode::FORBIDDEN {
            let body = crate::answer::error_text(resp).await;
            return Err(crate::forbidden("Microsoft Graph", &body));
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(ProtocolError::Auth(format!("Microsoft Graph said {}", status.as_u16())));
        }
        // List requests never ask for a byte range. Even a parseable 206
        // response must not be used to decide which cached rows to remove.
        if status != StatusCode::OK {
            return Err(ProtocolError::HttpStatus(status.as_u16()));
        }
        let text = crate::answer::text_up_to(resp, crate::answer::MAX_ANSWER).await?;
        serde_json::from_str(&text).map_err(|e| ProtocolError::Http(format!("bad Graph reply: {e}")))
    }

    /// Walk every page of a list without keeping raw JSON pages in memory.
    async fn each_page<T>(
        &self,
        first: String,
        mut map: impl FnMut(&Value) -> Option<T>,
    ) -> Result<Vec<T>, ProtocolError> {
        let mut out = Vec::new();
        let mut seen_urls = std::collections::HashSet::new();
        // A repeated id can hide a missing row even when the total matches.
        // Track ids across pages, separately for each folder or calendar.
        let mut seen_ids = std::collections::HashSet::new();
        let mut next = Some(first);
        let mut expected = None;
        for _ in 0..MAX_PAGES {
            let Some(url) = next.take() else { break };
            // A list that is not read to its end must not count as the whole list: the
            // callers delete what is missing from it.
            if !seen_urls.insert(url.clone()) {
                tracing::warn!("graph list repeated nextLink; not using a partial list");
                return Err(ProtocolError::Http("the server's list never ended".into()));
            }
            let page = self.get_json(&url).await?;
            // A count describes the entire list and may only appear on page one.
            for count in [page.get("@odata.count"), page.get("total")].into_iter().flatten() {
                let total = count.as_u64().ok_or_else(incomplete)?;
                if expected.replace(total).is_some_and(|prior| prior != total) {
                    return Err(incomplete());
                }
            }
            let items = page.get("value").and_then(Value::as_array).ok_or_else(incomplete)?;
            for item in items {
                let id = item.get("id").and_then(Value::as_str).ok_or_else(incomplete)?;
                if id.trim().is_empty() || !seen_ids.insert(id.to_owned()) {
                    return Err(incomplete());
                }
                out.push(map(item).ok_or_else(incomplete)?);
            }
            next = match page.get("@odata.nextLink") {
                None => None,
                Some(Value::String(link)) if !link.trim().is_empty() => Some(link.clone()),
                _ => return Err(incomplete()),
            };
        }
        if next.is_some() {
            tracing::warn!(max_pages = MAX_PAGES, "graph list longer than the page limit; not using a partial list");
            return Err(ProtocolError::Http("the server's list is too long".into()));
        }
        // Count before callers filter entries such as contacts without mail.
        if expected.is_some_and(|total| total != seen_ids.len() as u64) {
            return Err(incomplete());
        }
        Ok(out)
    }

    fn url(&self, path: &[&str], query: &[(&str, &str)]) -> String {
        let mut u = self.base.clone();
        if let Ok(mut segs) = u.path_segments_mut() {
            segs.extend(path);
        }
        if !query.is_empty() {
            u.query_pairs_mut().extend_pairs(query);
        }
        u.to_string()
    }

    /// The user's Outlook contacts that have an email address.
    #[instrument(skip_all)]
    pub async fn list_contacts(&self) -> Result<Vec<crate::contacts::RemoteContact>, ProtocolError> {
        let fields = &[("$select", "id,changeKey,displayName,emailAddresses"), ("$top", "500")];
        let first = self.url(&["me", "contacts"], fields);
        // An entry without an address (Outlook keeps some with a name only) is
        // skipped; it must not fail the whole list.
        let map_contact = |c: &Value| {
            let emails: Vec<String> = c
                .get("emailAddresses")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| e.get("address").and_then(Value::as_str))
                .map(|a| a.trim().to_string())
                .filter(|a| a.contains('@'))
                .collect();
            if emails.is_empty() {
                return Some(None);
            }
            Some(Some(crate::contacts::RemoteContact {
                source: c.get("id")?.as_str()?.to_string(),
                etag: c.get("changeKey").and_then(Value::as_str).unwrap_or("").to_string(),
                name: crate::headers::one_line(c.get("displayName").and_then(Value::as_str).unwrap_or("")),
                emails,
            }))
        };
        let mut contacts: Vec<_> = self.each_page(first, map_contact).await?.into_iter().flatten().collect();
        let folders = &[("$select", "id"), ("$top", "100")];
        let folder_id = |row: &Value| Some(row.get("id")?.as_str()?.to_owned());
        let root = self.url(&["me", "contactFolders"], folders);
        let mut pending = self.each_page(root, folder_id).await?;
        let mut seen = std::collections::HashSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            if seen.len() > MAX_PAGES || matches!(id.as_str(), "." | "..") {
                return Err(incomplete());
            }
            let url = self.url(&["me", "contactFolders", &id, "contacts"], fields);
            contacts.extend(self.each_page(url, map_contact).await?.into_iter().flatten());
            let children = self.url(&["me", "contactFolders", &id, "childFolders"], folders);
            pending.extend(self.each_page(children, folder_id).await?);
        }
        // Some tenants include the default folder in contactFolders.
        seen.clear();
        contacts.retain(|c| seen.insert(c.source.clone()));
        Ok(contacts)
    }

    /// Where the user's calendars live; stored like a CalDAV calendar home.
    pub fn home(&self) -> String {
        self.url(&["me"], &[])
    }

    #[instrument(skip_all)]
    pub async fn list_calendars(&self) -> Result<Vec<RemoteCalendar>, ProtocolError> {
        let fields = "id,name,hexColor,canEdit,isDefaultCalendar";
        let first = self.url(&["me", "calendars"], &[("$select", fields), ("$top", "100")]);
        self.each_page(first, |c| {
            let id = c.get("id")?.as_str()?;
            Some(RemoteCalendar {
                url: self.url(&["me", "calendars", id], &[]),
                name: c.get("name").and_then(Value::as_str).unwrap_or("Calendar").to_string(),
                color: c.get("hexColor").and_then(Value::as_str).filter(|h| !h.is_empty()).map(str::to_string),
                // Graph has no cheap "anything changed?" tag for a calendar.
                ctag: None,
                can_edit: c.get("canEdit").and_then(Value::as_bool).unwrap_or(true),
                is_default: c.get("isDefaultCalendar").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .await
    }

    /// The calendar's events between `from` and `to`, repeats expanded, as `.ics` text.
    #[instrument(skip_all)]
    pub async fn list_events(
        &self,
        calendar: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<DavObject>, ProtocolError> {
        let mut url = Url::parse(calendar).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        url.path_segments_mut().map_err(|_| ProtocolError::Http("bad calendar address".into()))?.push("calendarView");
        let (start, end) = (from.format("%Y-%m-%dT%H:%M:%SZ").to_string(), to.format("%Y-%m-%dT%H:%M:%SZ").to_string());
        let fields = concat!(
            "id,iCalUId,changeKey,subject,isAllDay,isCancelled,start,end,location,",
            "body,bodyPreview,isReminderOn,reminderMinutesBeforeStart"
        );
        url.query_pairs_mut().extend_pairs([
            ("startDateTime", start.as_str()),
            ("endDateTime", end.as_str()),
            ("$select", fields),
            ("$top", "50"),
        ]);
        self.each_page(url.to_string(), |e| {
            let id = e.get("id")?.as_str()?;
            Some(DavObject {
                url: self.url(&["me", "events", id], &[]),
                etag: event_etag(e)?,
                ics: Some(event_to_ics(e)?),
            })
        })
        .await
    }
}

impl GraphClient {
    async fn send_json(
        &self,
        method: reqwest::Method,
        url: &str,
        body: Option<Value>,
        etag: Option<&str>,
    ) -> Result<Option<Value>, ProtocolError> {
        let url = Url::parse(url).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        if !self.same_origin(&url) {
            return Err(ProtocolError::Http("refusing to send the token to another server".into()));
        }
        let mut req = self.http.request(method.clone(), url.clone()).bearer_auth(&self.token).header("Prefer", PREFER);
        if let Some(etag) = etag {
            req = req.header(header::IF_MATCH, graph_if_match(etag)?);
        }
        if let Some(b) = body {
            req = req.header(header::CONTENT_TYPE, "application/json").body(b.to_string());
        }
        let resp = req.send().await.map_err(|e| ProtocolError::Http(e.without_url().to_string()))?;
        let status = resp.status();
        debug!(method = %method, path = url.path(), status = status.as_u16(), "graph write");
        if status == StatusCode::UNAUTHORIZED {
            return Err(ProtocolError::Auth("Microsoft Graph said 401".into()));
        }
        if status == StatusCode::FORBIDDEN {
            return Err(ProtocolError::Http(crate::caldav::READ_ONLY.into()));
        }
        if status == StatusCode::PRECONDITION_FAILED {
            return Err(ProtocolError::Http("event changed elsewhere, sync and reopen it".into()));
        }
        if !status.is_success() {
            return Err(ProtocolError::HttpStatus(status.as_u16()));
        }
        let text = crate::answer::text_up_to(resp, crate::answer::MAX_ANSWER).await?;
        if text.trim().is_empty() {
            return Ok(None);
        }
        serde_json::from_str(&text).map(Some).map_err(|e| ProtocolError::Http(format!("bad Graph reply: {e}")))
    }

    fn stored(&self, e: &Value) -> Result<DavObject, ProtocolError> {
        let id =
            e.get("id").and_then(Value::as_str).ok_or_else(|| ProtocolError::Http("Graph sent no event id".into()))?;
        let etag = event_etag(e).ok_or_else(incomplete)?;
        Ok(DavObject { url: self.url(&["me", "events", id], &[]), etag, ics: event_to_ics(e) })
    }

    /// Add an event to a calendar (its URL from `list_calendars`).
    #[instrument(skip_all)]
    pub async fn create_event(&self, calendar: &str, fields: &EventFields) -> Result<DavObject, ProtocolError> {
        let mut url = Url::parse(calendar).map_err(|e| ProtocolError::Http(format!("bad address: {e}")))?;
        url.path_segments_mut().map_err(|_| ProtocolError::Http("bad calendar address".into()))?.push("events");
        let body = event_json(fields, true);
        let created = self.send_json(reqwest::Method::POST, url.as_str(), Some(body), None).await?;
        self.stored(&created.ok_or_else(|| ProtocolError::Http("Graph sent nothing back".into()))?)
    }

    /// Change an event (its URL as stored).
    #[instrument(skip_all)]
    /// With `times` false only the text changes (for repeating events).
    pub async fn update_event(
        &self,
        event: &DavObject,
        fields: &EventFields,
        times: bool,
    ) -> Result<DavObject, ProtocolError> {
        let ics = event.ics.as_deref().ok_or_else(incomplete)?;
        let original = rustle_calendar::parse(ics).into_iter().next().ok_or_else(incomplete)?;
        let mut body = event_json(fields, times);
        // Even a full plain-text rendition loses formatting and online meeting links.
        // Leave the server's original body intact unless the user edited the notes.
        if original.description.trim_end() == fields.description.trim_end() {
            if let Some(map) = body.as_object_mut() {
                map.remove("body");
            }
        } else if !ics.lines().any(|line| line == "X-RUSTLE-FULL-BODY:1") {
            return Err(ProtocolError::Http("only a preview is available, edit the notes in Outlook".into()));
        }
        let changed = self.send_json(reqwest::Method::PATCH, &event.url, Some(body), Some(&event.etag)).await?;
        self.stored(&changed.ok_or_else(|| ProtocolError::Http("Graph sent nothing back".into()))?)
    }

    /// Delete an event. Gone already counts as done.
    #[instrument(skip_all)]
    pub async fn delete_event(&self, event: &str, etag: &str) -> Result<(), ProtocolError> {
        match self.send_json(reqwest::Method::DELETE, event, None, Some(etag)).await {
            Err(ProtocolError::HttpStatus(404)) => Ok(()),
            other => other.map(|_| ()),
        }
    }
}

/// The JSON Graph wants for an event. `times` false leaves the times out.
pub fn event_json(f: &EventFields, times: bool) -> Value {
    let (start, end, all_day) = match f.when {
        When::AllDay { start, end } => {
            (format!("{}T00:00:00", start.format("%Y-%m-%d")), format!("{}T00:00:00", end.format("%Y-%m-%d")), true)
        }
        When::Timed { start, end } => {
            (start.format("%Y-%m-%dT%H:%M:%S").to_string(), end.format("%Y-%m-%dT%H:%M:%S").to_string(), false)
        }
    };
    let mut json = serde_json::json!({
        "subject": f.summary,
        "body": {"contentType": "text", "content": f.description},
        "location": {"displayName": f.location},
    });
    if times {
        json["start"] = serde_json::json!({"dateTime": start, "timeZone": "UTC"});
        json["end"] = serde_json::json!({"dateTime": end, "timeZone": "UTC"});
        json["isAllDay"] = Value::Bool(all_day);
    }
    match f.reminder {
        ReminderChoice::Keep | ReminderChoice::KeepFloating(_) => {}
        ReminderChoice::Off => json["isReminderOn"] = Value::Bool(false),
        ReminderChoice::Before(minutes)
        | ReminderChoice::BeforeDays { minutes, .. }
        | ReminderChoice::MoveDay { minutes, .. } => {
            json["isReminderOn"] = Value::Bool(true);
            json["reminderMinutesBeforeStart"] = Value::from(minutes);
        }
    }
    json
}

/// Graph times come as `2026-12-14T09:00:00.0000000` (in UTC, as asked).
fn graph_time(v: &Value) -> Option<NaiveDateTime> {
    let text = v.get("dateTime")?.as_str()?;
    NaiveDateTime::parse_from_str(text.get(0..19)?, "%Y-%m-%dT%H:%M:%S").ok()
}

/// What Rustle reads from a Graph event. Raise it when `event_to_ics` keeps
/// something new, so events stored before that are written again at the next sync.
const READ_VERSION: &str = ";3";

/// Keep Graph's opaque version separate from the local cache format.
fn event_etag(e: &Value) -> Option<String> {
    let tag = match e.get("@odata.etag") {
        Some(tag) => tag.as_str()?.to_string(),
        None => {
            let key = e.get("changeKey")?.as_str()?.trim();
            if key.is_empty() || key.contains('"') {
                return None;
            }
            format!("W/\"{key}\"")
        }
    };
    let stored = format!("{tag}{READ_VERSION}");
    graph_if_match(&stored).ok()?;
    Some(stored)
}

fn graph_if_match(etag: &str) -> Result<&str, ProtocolError> {
    let tag = etag.strip_suffix(READ_VERSION).ok_or_else(incomplete)?;
    let value = tag.strip_prefix("W/").unwrap_or(tag);
    let opaque = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')).ok_or_else(incomplete)?;
    if opaque.is_empty() || opaque.contains('"') {
        return Err(incomplete());
    }
    Ok(tag)
}

fn ics_text(s: &str) -> String {
    let cleaned: String =
        s.replace("\r\n", "\n").replace('\r', "\n").chars().filter(|c| *c == '\n' || !c.is_control()).collect();
    cleaned.replace('\\', "\\\\").replace(';', "\\;").replace(',', "\\,").replace('\n', "\\n")
}

/// Old Graph reminders used the resource id as UID. The event URL still
/// carries that id, even in cached files whose UID is now the iCalUId.
pub fn previous_uid(file: &str, ics: &str) -> Option<String> {
    let (_, encoded) = file.rsplit_once("/me/events/")?;
    if encoded.is_empty() || !ics.lines().any(|line| line == "PRODID:-//Rustle//Graph//EN") {
        return None;
    }
    // A path segment has literal '+' and '&'. Protect them before using
    // the URL form decoder to undo percent escaping, e.g. %2F in an id.
    let pair = format!("id={}", encoded.replace('+', "%2B").replace('&', "%26"));
    let (_, id) = url::form_urlencoded::parse(pair.as_bytes()).next()?;
    Some(ics_text(&id))
}

/// One Graph event as a minimal iCalendar text. `None` if it has no usable times.
pub fn event_to_ics(e: &Value) -> Option<String> {
    let id = e.get("id")?.as_str()?;
    let uid = e.get("iCalUId").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(id);
    let start = graph_time(e.get("start")?)?;
    let end = graph_time(e.get("end")?)?;
    let all_day = e.get("isAllDay").and_then(Value::as_bool).unwrap_or(false);
    let (dtstart, dtend) = if all_day {
        (format!("DTSTART;VALUE=DATE:{}", start.format("%Y%m%d")), format!("DTEND;VALUE=DATE:{}", end.format("%Y%m%d")))
    } else {
        (format!("DTSTART:{}", start.format("%Y%m%dT%H%M%SZ")), format!("DTEND:{}", end.format("%Y%m%dT%H%M%SZ")))
    };
    let text = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let location = e.get("location").and_then(|l| l.get("displayName")).and_then(Value::as_str).unwrap_or("");
    let mut ics = String::from("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Rustle//Graph//EN\r\nBEGIN:VEVENT\r\n");
    ics.push_str(&format!("UID:{}\r\n", ics_text(uid)));
    ics.push_str(&format!("SUMMARY:{}\r\n", ics_text(&text("subject"))));
    if !location.is_empty() {
        ics.push_str(&format!("LOCATION:{}\r\n", ics_text(location)));
    }
    let full = e
        .get("body")
        .filter(|b| b.get("contentType").and_then(Value::as_str).is_some_and(|kind| kind.eq_ignore_ascii_case("text")));
    let body = match full.and_then(|b| b.get("content")).and_then(Value::as_str) {
        Some(content) => {
            ics.push_str("X-RUSTLE-FULL-BODY:1\r\n");
            content.to_string()
        }
        None => text("bodyPreview"),
    };
    if !body.trim().is_empty() {
        ics.push_str(&format!("DESCRIPTION:{}\r\n", ics_text(body.trim())));
    }
    ics.push_str(&format!("{dtstart}\r\n{dtend}\r\n"));
    if e.get("isCancelled").and_then(Value::as_bool).unwrap_or(false) {
        ics.push_str("STATUS:CANCELLED\r\n");
    }
    // Outlook's reminder, so Rustle reminds at the same moment.
    if e.get("isReminderOn").and_then(Value::as_bool).unwrap_or(false)
        && let Some(minutes) = e.get("reminderMinutesBeforeStart").and_then(Value::as_i64)
    {
        let trigger = if minutes > 0 { format!("-PT{minutes}M") } else { "PT0S".to_string() };
        ics.push_str(&format!(
            "BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nTRIGGER:{trigger}\r\nEND:VALARM\r\n"
        ));
    }
    ics.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    Some(ics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn earlier_graph_files_still_identify_the_previous_reminder_uid() {
        let file = "https://graph.microsoft.com/v1.0/me/events/A+b%2Fc=";
        let ics = "BEGIN:VCALENDAR\r\nPRODID:-//Rustle//Graph//EN\r\nBEGIN:VEVENT\r\nUID:new\r\nEND:VEVENT\r\n";
        assert_eq!(previous_uid(file, ics).as_deref(), Some("A+b/c="));
        assert_eq!(previous_uid(file, &ics.replace("Graph", "CalDAV")), None);
    }

    #[test]
    fn timed_event_becomes_ics() {
        let e = json!({
            "id": "AAMk1=", "iCalUId": "meeting@example.org", "changeKey": "ck", "subject": "Review; budget, Q1",
            "isAllDay": false, "isCancelled": false,
            "start": {"dateTime": "2026-12-14T08:30:00.0000000", "timeZone": "UTC"},
            "end": {"dateTime": "2026-12-14T09:00:00.0000000", "timeZone": "UTC"},
            "location": {"displayName": "Room 4"}, "bodyPreview": "Line 1\r\nLine 2"
        });
        let ics = event_to_ics(&e).unwrap();
        assert!(ics.contains("UID:meeting@example.org\r\n"));
        assert!(ics.contains("DTSTART:20261214T083000Z\r\n"), "{ics}");
        assert!(ics.contains("DTEND:20261214T090000Z\r\n"));
        assert!(ics.contains("SUMMARY:Review\\; budget\\, Q1\r\n"));
        assert!(ics.contains("DESCRIPTION:Line 1\\nLine 2\r\n"));
        assert!(!ics.contains("CANCELLED"));
        assert!(!ics.contains("VALARM"), "no reminder asked, none written");
    }

    /// Events stored before Rustle read reminders must be written again once,
    /// or their reminders would only show up after the event is changed in Outlook.
    #[test]
    fn the_stored_mark_of_an_event_changes_when_rustle_reads_more_from_it() {
        let e = json!({"id": "r", "changeKey": "ck1"});
        assert_eq!(event_etag(&e).unwrap(), r#"W/"ck1";3"#);
        assert!(graph_if_match("ck1;2").is_err(), "sync before editing an old preview");
        let opaque = json!({"@odata.etag": "W/\"actual\"", "changeKey": "different"});
        assert_eq!(graph_if_match(&event_etag(&opaque).unwrap()).unwrap(), r#"W/"actual""#);
        assert!(graph_if_match("*;3").is_err());
    }

    #[test]
    fn an_outlook_reminder_is_kept() {
        let event = |on: bool, minutes: i64| {
            json!({
                "id": "r", "subject": "Dentist", "isReminderOn": on, "reminderMinutesBeforeStart": minutes,
                "start": {"dateTime": "2026-12-14T08:30:00.0000000"}, "end": {"dateTime": "2026-12-14T09:00:00.0000000"}
            })
        };
        let ics = event_to_ics(&event(true, 15)).unwrap();
        assert!(
            ics.contains(
                "BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Reminder\r\nTRIGGER:-PT15M\r\nEND:VALARM\r\nEND:VEVENT"
            ),
            "{ics}"
        );
        assert!(ics.contains("SUMMARY:Dentist\r\n"));
        assert!(event_to_ics(&event(true, 0)).unwrap().contains("TRIGGER:PT0S\r\n"), "at the start itself");
        assert!(!event_to_ics(&event(false, 15)).unwrap().contains("VALARM"), "switched off in Outlook");
    }

    #[test]
    fn a_reminder_chosen_in_rustle_is_sent_to_outlook() {
        use chrono::TimeZone;
        let fields = |reminder| EventFields {
            summary: "Dentist".into(),
            location: String::new(),
            description: String::new(),
            when: When::Timed {
                start: chrono::Utc.with_ymd_and_hms(2026, 12, 14, 8, 30, 0).unwrap(),
                end: chrono::Utc.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).unwrap(),
            },
            reminder,
        };
        let on = event_json(&fields(ReminderChoice::Before(30)), false);
        assert_eq!((on["isReminderOn"].as_bool(), on["reminderMinutesBeforeStart"].as_i64()), (Some(true), Some(30)));
        let off = event_json(&fields(ReminderChoice::Off), true);
        assert_eq!(off["isReminderOn"].as_bool(), Some(false));
        assert!(off.get("reminderMinutesBeforeStart").is_none());
        let keep = event_json(&fields(ReminderChoice::Keep), true);
        assert!(keep.get("isReminderOn").is_none(), "not mentioned, so Outlook keeps what it has");
    }

    #[test]
    fn all_day_and_cancelled() {
        let e = json!({
            "id": "x", "subject": "Holiday", "isAllDay": true, "isCancelled": true,
            "start": {"dateTime": "2026-12-24T00:00:00.0000000"},
            "end": {"dateTime": "2026-12-27T00:00:00.0000000"}
        });
        let ics = event_to_ics(&e).unwrap();
        assert!(ics.contains("DTSTART;VALUE=DATE:20261224\r\n"));
        assert!(ics.contains("DTEND;VALUE=DATE:20261227\r\n"));
        assert!(ics.contains("STATUS:CANCELLED"));
        assert!(event_to_ics(&json!({"id": "no-times"})).is_none());
    }

    #[test]
    fn ids_are_put_in_urls_safely() {
        let g = GraphClient::new("t", GRAPH_BASE).unwrap();
        assert_eq!(g.home(), "https://graph.microsoft.com/v1.0/me");
        assert_eq!(
            g.url(&["me", "calendars", "a/b c"], &[]),
            "https://graph.microsoft.com/v1.0/me/calendars/a%2Fb%20c"
        );
        assert!(!g.same_origin(&Url::parse("https://evil.example/v1.0/me").unwrap()));
        assert!(!g.same_origin(&Url::parse("http://graph.microsoft.com/v1.0/me").unwrap()));
        assert!(g.same_origin(&Url::parse("https://graph.microsoft.com:443/v1.0/me").unwrap()));
    }
}
