//! Web calendars: an `.ics` link the user subscribed to (public holidays, a
//! sports club). Read-only. Downloaded without any login, at most every few
//! hours, and only over https.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use rustle_domain::{AccountId, CalendarId};
use rustle_storage::Store;
use tracing::{debug, info, instrument, warn};

use crate::EngineError;
use crate::backend::MailBackend;

/// Feeds bigger than this are refused.
pub const MAX_BYTES: usize = 5 * 1024 * 1024;
/// A feed is downloaded again after this long.
pub const REFRESH_SECS: i64 = 6 * 60 * 60;
/// The user hears about a calendar once it has failed for this long after its last download ...
pub const STALE_SECS: i64 = 3 * 24 * 60 * 60;
/// ... and at least this many tries failed. The first tries follow each other fast (see
/// `wait_secs`), so it takes this many to mean more than an hour or two without network.
pub const STALE_FAILURES: u32 = 5;

/// Check a link the user typed. `webcal://` is the same as `https://`.
pub fn check_feed_url(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("Type or paste the link of the calendar.".into());
    }
    let text = match text.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("webcal") || scheme.eq_ignore_ascii_case("webcals") => {
            format!("https://{rest}")
        }
        Some(_) => text.to_string(),
        None => format!("https://{text}"),
    };
    let url = reqwest::Url::parse(&text).map_err(|_| "That is not a web address.".to_string())?;
    if url.scheme() != "https" {
        return Err("The link must start with https:// or webcal://.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Leave the user name and password out of the link.".into());
    }
    match url.host_str() {
        Some(h) if h.contains('.') => {}
        _ => return Err("The link needs a server name, like calendar.google.com.".into()),
    }
    if !rustle_protocol::net::is_public_url(&url, true) {
        return Err("The calendar link cannot point to this computer or the local network.".into());
    }
    Ok(url.to_string())
}

/// A name for a new web calendar: the `X-WR-CALNAME` of the feed, else the host.
fn feed_name(ics: &str, url: &str) -> String {
    let named = ics
        .lines()
        .find_map(|l| l.strip_prefix("X-WR-CALNAME:"))
        .map(|n| n.trim().replace(r"\,", ",").replace(r"\;", ";"))
        .filter(|n| !n.is_empty());
    let name = named.unwrap_or_else(|| {
        reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "Web calendar".into())
    });
    name.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// More events than this in one feed: refused (a calendar of holidays or
/// matches has a few hundred).
pub const MAX_EVENTS: usize = 3000;

/// Maximum explicit RDATE timestamps kept on a single event in a web calendar feed.
const MAX_RDATES_PER_EVENT: usize = 500;

/// One piece of a feed, in the order it was read.
enum Part {
    /// Lines outside any event: calendar properties and time zones.
    Lines(String),
    Event {
        uid: String,
        block: String,
    },
}

/// An event while its lines are being read.
#[derive(Default)]
struct EventDraft {
    block: String,
    uid: Option<String>,
    too_often: bool,
    rdates: usize,
}

/// A calendar text holding just this event, to check it on its own.
fn alone(block: &str) -> String {
    format!("BEGIN:VCALENDAR\r\n{block}END:VCALENDAR\r\n")
}

fn readable(block: &str) -> bool {
    rustle_calendar::complete_calendar_file(&alone(block))
}

/// The event blocks of a feed Rustle stored earlier, by UID.
fn stored_events(feed: &str) -> HashMap<String, Vec<String>> {
    let mut events: HashMap<String, Vec<String>> = HashMap::new();
    let mut current: Option<(String, Option<String>)> = None;
    for line in rustle_calendar::unfold_lines(feed) {
        let (name, value) = rustle_calendar::name_and_value(&line).unwrap_or_default();
        let kind = value.trim().to_ascii_uppercase();
        match current.as_mut() {
            None if name == "BEGIN" && kind == "VEVENT" => current = Some(("BEGIN:VEVENT\r\n".into(), None)),
            None => {}
            Some((block, uid)) => {
                if name == "END" && kind == "VEVENT" {
                    block.push_str("END:VEVENT\r\n");
                    if let Some((block, Some(uid))) = current.take() {
                        events.entry(uid).or_default().push(block);
                    }
                    continue;
                }
                if name == "UID" {
                    *uid = Some(value.to_string());
                }
                block.push_str(&line);
                block.push_str("\r\n");
            }
        }
    }
    events
}

/// The text of a downloaded feed, made safe to keep: whoever runs the web
/// server writes it. Read line by line the way the calendar reader does,
/// then: every reminder block (VALARM) is left out, so a feed can't pop up
/// messages; events whose repeat rule runs more than once a day or pack too
/// many RDATEs are left out; malformed nested blocks inside VEVENT are
/// refused; more than `MAX_EVENTS` events is refused; and the result is
/// cross-checked with `rustle_calendar::parse`.
///
/// Each event is judged on its own. One that the calendar reader cannot read
/// in full (an odd date or repeat rule) is left out together with the other
/// events of its series, and the version of that series in `previous` (the
/// feed as Rustle stored it last time) stays in its place. An event without a
/// UID gets one made up from its text.
fn check_feed(data: Vec<u8>, previous: Option<&str>) -> Result<(String, usize), EngineError> {
    let text = String::from_utf8(data).map_err(|_| EngineError::Server("the link did not give a calendar".into()))?;
    let lines = rustle_calendar::unfold_lines(text.trim_start_matches('\u{feff}'));
    // Name and value exactly as the calendar reader splits them, value in capitals.
    let name_and_value = |line: &str| {
        rustle_calendar::name_and_value(line)
            .map(|(name, value)| (name, value.trim().to_ascii_uppercase()))
            .unwrap_or_default()
    };
    if lines.first().map(|l| name_and_value(l)) != Some(("BEGIN".into(), "VCALENDAR".into())) {
        return Err(EngineError::Server("the link did not give a calendar (no BEGIN:VCALENDAR)".into()));
    }
    let mut parts: Vec<Part> = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut event: Option<EventDraft> = None;
    let mut made_up: HashMap<u64, usize> = HashMap::new();
    let (mut alarm_depth, mut events) = (0usize, 0usize);
    for line in &lines {
        let (name, value) = name_and_value(line);
        if name == "BEGIN" {
            if value.is_empty() || stack.len() >= 16 {
                return Err(EngineError::Server("the calendar has malformed nested blocks".into()));
            }
            if alarm_depth > 0 {
                alarm_depth += 1;
                stack.push(value);
                continue;
            }
            if value == "VALARM" {
                alarm_depth = 1;
                stack.push(value);
                continue;
            }
            if event.is_some() {
                // RFC 5545 only permits VALARM inside VEVENT.
                return Err(EngineError::Server("the calendar has unexpected nested blocks inside an event".into()));
            }
            if value == "VEVENT" {
                if stack.last().map(String::as_str) != Some("VCALENDAR") {
                    return Err(EngineError::Server("the calendar has an event outside VCALENDAR".into()));
                }
                events += 1;
                if events > MAX_EVENTS {
                    return Err(EngineError::Server(format!("the calendar has more than {MAX_EVENTS} events")));
                }
                event = Some(EventDraft::default());
            }
            stack.push(value.clone());
        } else if name == "END" {
            if stack.last().map(String::as_str) != Some(value.as_str()) {
                return Err(EngineError::Server("the calendar has mismatched BEGIN/END blocks".into()));
            }
            stack.pop();
            if alarm_depth > 0 {
                alarm_depth -= 1;
                continue;
            }
        } else if alarm_depth > 0 {
            continue;
        }

        let Some(draft) = event.as_mut() else {
            match parts.last_mut() {
                Some(Part::Lines(kept)) => {
                    kept.push_str(line);
                    kept.push_str("\r\n");
                }
                _ => parts.push(Part::Lines(format!("{line}\r\n"))),
            }
            continue;
        };
        if matches!(name.as_str(), "RRULE" | "EXRULE") && runs_too_often(&value) {
            draft.too_often = true;
        } else if name == "RDATE" {
            draft.rdates = draft.rdates.saturating_add(value.split(',').filter(|s| !s.trim().is_empty()).count());
            if draft.rdates > MAX_RDATES_PER_EVENT {
                draft.too_often = true;
            }
        }
        if name == "BEGIN" && value == "VEVENT" {
            continue;
        }
        if name == "UID" {
            // An empty UID is no UID: the event gets a made-up one below.
            if !value.is_empty() {
                draft.uid = rustle_calendar::name_and_value(line).map(|(_, raw)| raw.to_string());
                draft.block.push_str(line);
                draft.block.push_str("\r\n");
            }
            continue;
        }
        if name != "END" || value != "VEVENT" {
            draft.block.push_str(line);
            draft.block.push_str("\r\n");
            continue;
        }
        let Some(done) = event.take() else { continue };
        if done.too_often {
            debug!("event that repeats too often left out");
            continue;
        }
        let (uid, id_line) = match done.uid {
            Some(uid) => (uid, String::new()),
            None => {
                let hash = text_hash(&done.block);
                let copy = made_up.entry(hash).or_default();
                *copy += 1;
                let uid = format!("rustle-feed-{hash:016x}-{copy}");
                (uid.clone(), format!("UID:{uid}\r\n"))
            }
        };
        let block = format!("BEGIN:VEVENT\r\n{id_line}{}END:VEVENT\r\n", done.block);
        parts.push(Part::Event { uid, block });
    }
    if !stack.is_empty() || event.is_some() || alarm_depth > 0 {
        return Err(EngineError::Server("the calendar is incomplete (unclosed block)".into()));
    }
    finish_feed(&parts, previous, text.len())
}

/// Put the feed together again from its parts, without the events Rustle
/// cannot read, and check the result once more as a whole.
fn finish_feed(parts: &[Part], previous: Option<&str>, size: usize) -> Result<(String, usize), EngineError> {
    // The ordinary reader skips what it cannot read, which can bring a cancelled
    // day back or lose a moved one. So an event with anything unreadable is left
    // out, with the rest of its series.
    let unreadable: HashSet<&str> = parts
        .iter()
        .filter_map(|part| match part {
            Part::Event { uid, block } if !readable(block) => Some(uid.as_str()),
            _ => None,
        })
        .collect();
    let mut old = previous.filter(|_| !unreadable.is_empty()).map(stored_events).unwrap_or_default();
    let mut out = String::with_capacity(size);
    let (mut kept, mut left_out, mut carried) = (0usize, 0usize, 0usize);
    for part in parts {
        match part {
            Part::Lines(lines) => out.push_str(lines),
            Part::Event { uid, block } if !unreadable.contains(uid.as_str()) => {
                kept += 1;
                out.push_str(block);
            }
            Part::Event { uid, .. } => {
                left_out += 1;
                // The series as it was last time, once, where its first event stood.
                for block in old.remove(uid).filter(|blocks| blocks.iter().all(|b| readable(b))).unwrap_or_default() {
                    carried += 1;
                    out.push_str(&block);
                }
            }
        }
    }
    if left_out > 0 {
        warn!(kept, left_out, carried, "web calendar events that cannot be read were left out");
    }
    if left_out > 0 && kept + carried == 0 {
        return Err(EngineError::Server("the calendar has no event that can be read".into()));
    }
    // Cross-check with the real calendar parser so parser differentials cannot slip through.
    if kept + carried > 0 && !rustle_calendar::complete_calendar_file(&out) {
        return Err(EngineError::Server("the calendar contains an unreadable event".into()));
    }
    let parsed = rustle_calendar::parse(&out);
    if parsed.len() > MAX_EVENTS
        || parsed.iter().any(|e| {
            !e.alarms.is_empty()
                || e.rrule.as_deref().is_some_and(runs_too_often)
                || e.rdates.len() > MAX_RDATES_PER_EVENT
        })
    {
        return Err(EngineError::Server("the calendar failed safety verification".into()));
    }
    Ok((out, left_out))
}

/// FNV-1a: the same answer on every computer and in every version, so a
/// made-up UID stays the same from one download to the next.
fn text_hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// A repeat rule that runs more than once a day: every second, minute or
/// hour, or a daily (or longer) rule with BYHOUR, BYMINUTE or BYSECOND.
fn runs_too_often(rule: &str) -> bool {
    let upper = rule.to_ascii_uppercase();
    upper.split(';').any(|part| {
        let p = part.trim();
        matches!(p, "FREQ=SECONDLY" | "FREQ=MINUTELY" | "FREQ=HOURLY")
            || ["BYHOUR=", "BYMINUTE=", "BYSECOND="].iter().any(|prefix| p.starts_with(prefix))
    })
}

/// Download a feed with a plain GET: no login, no cookies, https only (also
/// after a redirect), at most `MAX_BYTES`.
pub async fn download(url: &str) -> Result<Vec<u8>, EngineError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| EngineError::Server(e.to_string()))?;
    if !rustle_protocol::net::is_public_url(&parsed, true) {
        return Err(EngineError::Server("the calendar link cannot point to this computer or the local network".into()));
    }
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    let client = match CLIENT.get() {
        Some(c) => c,
        None => {
            let built = feed_client(false)?;
            CLIENT.get_or_init(|| built)
        }
    };
    download_with(client, parsed).await
}

/// The client for feeds. `local_ok` is only for tests, which serve a feed from this
/// computer without TLS.
fn feed_client(local_ok: bool) -> Result<reqwest::Client, EngineError> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("Rustle calendar")
        // The link of a private calendar is its password. It is not told to the server
        // that a redirect points to.
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if local_ok {
                attempt.follow()
            } else if attempt.url().scheme() != "https" {
                attempt.error("redirect to an insecure address")
            } else if !rustle_protocol::net::is_public_url(attempt.url(), true) {
                attempt.error("redirect to a local address")
            } else {
                attempt.follow()
            }
        }));
    if !local_ok {
        builder = builder.no_proxy().dns_resolver(std::sync::Arc::new(rustle_protocol::net::PublicOnly));
    }
    builder.build().map_err(|e| EngineError::Server(e.to_string()))
}

async fn download_with(client: &reqwest::Client, parsed: reqwest::Url) -> Result<Vec<u8>, EngineError> {
    let mut resp = client.get(parsed).send().await.map_err(|e| EngineError::Server(e.without_url().to_string()))?;
    if !resp.status().is_success() {
        return Err(EngineError::Server(format!("the calendar link answered HTTP {}", resp.status().as_u16())));
    }
    if resp.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return Err(EngineError::Server("the calendar is too big".into()));
    }
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| EngineError::Server(e.without_url().to_string()))? {
        if data.len() + chunk.len() > MAX_BYTES {
            return Err(EngineError::Server("the calendar is too big".into()));
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

/// Subscribe the account to a web calendar: download it once to check it,
/// then store it. Returns the new calendar and its name.
#[instrument(skip_all, fields(account = %account))]
pub async fn subscribe(
    store: &Store,
    backend: &dyn MailBackend,
    account: AccountId,
    link: &str,
    now: i64,
) -> Result<(CalendarId, String, usize), EngineError> {
    let url = check_feed_url(link).map_err(EngineError::Server)?;
    if store.all_calendars()?.iter().any(|c| c.account_id == account && c.url == url) {
        return Err(EngineError::Server("you already have this calendar".into()));
    }
    let (ics, left_out) = check_feed(backend.fetch_feed(&url).await?, None)?;
    let name = feed_name(&ics, &url);
    let id = store.add_web_calendar(account, &url, &name)?;
    store.replace_web_calendar(id, &ics, now)?;
    info!(events = rustle_calendar::parse(&ics).len(), "web calendar added");
    Ok((id, name, left_out))
}

/// What a round over the web calendars did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refreshed {
    pub changed: bool,
    /// Some feed was due and was tried, so what is known about its health is new.
    pub tried: bool,
    /// Name and number of left-out events of each feed that had any.
    pub left_out: Vec<(String, usize)>,
}

/// How long until the next try. Soon after a first failure, so that a try made before the
/// network was up does not keep the calendar waiting.
fn wait_secs(failures: u32) -> i64 {
    match failures {
        1 => 15 * 60,
        2 => 60 * 60,
        _ => REFRESH_SECS,
    }
}

/// Download the account's web calendars that are due.
/// A feed that fails is logged and tried again after the next wait.
#[instrument(skip_all, fields(account = %account))]
pub async fn refresh(
    store: &Store,
    backend: &dyn MailBackend,
    account: AccountId,
    now: i64,
) -> Result<Refreshed, EngineError> {
    let mut done = Refreshed::default();
    for (cal, tried, failures) in store.web_calendars(account)? {
        if tried.is_some_and(|t| now - t < wait_secs(failures) && t <= now) {
            continue;
        }
        done.tried = true;
        let old = store.calendar_files(cal.id).ok().and_then(|f| f.into_iter().next()).map(|(_, ics)| ics);
        let got = match backend.fetch_feed(&cal.url).await {
            Ok(data) => check_feed(data, old.as_deref()),
            Err(e) => Err(e),
        };
        // One feed's trouble (also removed meanwhile) never stops the others.
        let stored = match got {
            Ok((ics, left_out)) => {
                if left_out > 0 {
                    done.left_out.push((cal.name.clone(), left_out));
                }
                let new = old.as_deref() != Some(ics.as_str());
                store.replace_web_calendar(cal.id, &ics, now).map(|()| new)
            }
            Err(e) => {
                warn!(calendar = cal.id.0, error = %e, "web calendar could not be downloaded");
                store.web_calendar_tried(cal.id, now).map(|()| false)
            }
        };
        match stored {
            Ok(new) => {
                done.changed |= new;
                debug!(calendar = cal.id.0, "web calendar looked at");
            }
            Err(e) => warn!(calendar = cal.id.0, error = %e, "web calendar not stored"),
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feed_links_are_checked() {
        assert_eq!(check_feed_url("webcal://example.org/holidays.ics").unwrap(), "https://example.org/holidays.ics");
        assert_eq!(check_feed_url(" example.org/h.ics ").unwrap(), "https://example.org/h.ics");
        assert!(check_feed_url("http://example.org/h.ics").is_err(), "plain http can be changed on the way");
        assert!(check_feed_url("https://me:pw@example.org/h.ics").is_err());
        assert!(check_feed_url("file:///C:/x.ics").is_err());
        assert!(check_feed_url("https://intranet/h.ics").is_err());
        assert!(check_feed_url("https://127.0.0.1/h.ics").is_err());
        assert!(check_feed_url("https://169.254.169.254/latest/meta-data/").is_err());
        assert!(check_feed_url("https://router.local/h.ics").is_err());
        assert!(check_feed_url("").is_err());
    }

    /// Review finding: after a redirect the next server was told the address the request
    /// came from, and the address of a private calendar is its password.
    #[tokio::test]
    async fn a_redirect_does_not_pass_on_the_private_link() {
        let (base, mut requests) = crate::test_server::redirecting("BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n").await;
        let link = reqwest::Url::parse(&format!("{base}/from/private-3f9c/basic.ics")).unwrap();
        let data = download_with(&feed_client(true).unwrap(), link).await.unwrap();
        assert_eq!(data, b"BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n");
        let first = requests.recv().await.unwrap();
        let second = requests.recv().await.unwrap();
        assert!(first.starts_with("GET /from/private-3f9c/basic.ics "), "{first}");
        assert!(second.starts_with("GET /to "), "{second}");
        assert!(!second.to_ascii_lowercase().contains("referer") && !second.contains("private-3f9c"), "{second}");
    }

    #[test]
    fn feeds_are_named_and_checked() {
        let ics = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Feestdagen België\r\nEND:VCALENDAR\r\n";
        assert_eq!(feed_name(ics, "https://x.example/a.ics"), "Feestdagen België");
        assert_eq!(feed_name("BEGIN:VCALENDAR\r\nEND:VCALENDAR", "https://x.example/a.ics"), "x.example");
        assert!(check_feed(b"\xEF\xBB\xBFBEGIN:VCALENDAR\r\nEND:VCALENDAR".to_vec(), None).is_ok());
        assert!(check_feed(b"<html>login</html>".to_vec(), None).is_err());
        assert!(check_feed(vec![0xff, 0xfe], None).is_err());
    }

    /// Review: a hostile feed could pop up reminders or make the calendar
    /// work out millions of repeats.
    #[test]
    fn hostile_feeds_lose_alarms_and_too_frequent_repeats() {
        let feed = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:Ok\r\nDTSTART:20261214T090000Z\r\n\
                    BEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:Call this number now\r\nTRIGGER:-PT5M\r\nEND:VALARM\r\n\
                    END:VEVENT\r\nBEGIN:VEVENT\r\nUID:2\r\nSUMMARY:Spam\r\nDTSTART:20261214T090000Z\r\nRRULE:FREQ=MIN\r\n UTELY\r\n\
                    END:VEVENT\r\nBEGIN:VEVENT\r\nUID:3\r\nSUMMARY:Weekly\r\nDTSTART:20261214T090000Z\r\nRRULE:FREQ=WEEKLY\r\n\
                    END:VEVENT\r\nEND:VCALENDAR\r\n";
        let kept = check_feed(feed.as_bytes().to_vec(), None).unwrap().0;
        assert!(!kept.contains("VALARM") && !kept.contains("Call this number"));
        assert!(!kept.contains("Spam"), "folded MINUTELY rule found too");
        assert!(kept.contains("SUMMARY:Ok") && kept.contains("SUMMARY:Weekly"));
        assert_eq!(rustle_calendar::parse(&kept).len(), 2);

        // Review: folded or odd BEGIN lines are read the way the calendar reads them.
        let sneaky = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nSUMMARY:A\r\nDTSTART:20261214T090000Z\r\n\
                      BEGIN:VAL\r\n ARM\r\nTRIGGER:-PT5M\r\nDESCRIPTION:Pop\r\nEND:VALARM\r\n\
                      BEGIN;X=1:valarm\r\nTRIGGER:-PT1M\r\nDESCRIPTION:Pop2\r\nEND:VALARM\r\nEND:VEVENT\r\n\
                      BEGIN:VEV\r\n ENT\r\nUID:2\r\nSUMMARY:B\r\nDTSTART:20261214T090000Z\r\n\
                      RRULE:FREQ=DAILY;BYHOUR=0,1,2;BYMINUTE=0,1\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let kept = check_feed(sneaky.as_bytes().to_vec(), None).unwrap().0;
        assert!(!kept.contains("Pop"), "{kept}");
        let parsed = rustle_calendar::parse(&kept);
        assert_eq!(parsed.len(), 1, "the folded BEGIN:VEVENT with a many-times-a-day rule is gone");
        assert!(parsed[0].alarms.is_empty());

        // Review: a ':' inside a quoted parameter is read like the calendar reader reads it.
        let quoted = "BEGIN:VCALENDAR\r\nBEGIN;X=\"a:b\":VEVENT\r\nUID:1\r\nSUMMARY:Q\r\nDTSTART:20261214T090000Z\r\n\
                      RRULE;X=\"a:b\":FREQ=MINUTELY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let kept = check_feed(quoted.as_bytes().to_vec(), None).unwrap().0;
        assert!(rustle_calendar::parse(&kept).is_empty(), "{kept}");
        let many = format!(
            "BEGIN:VCALENDAR\r\n{}END:VCALENDAR\r\n",
            "BEGIN;X=\"a:b\":VEVENT\r\nUID:x\r\nEND:VEVENT\r\n".repeat(MAX_EVENTS + 1)
        );
        assert!(check_feed(many.into_bytes(), None).is_err());

        let many = format!(
            "BEGIN:VCALENDAR\r\n{}END:VCALENDAR\r\n",
            "BEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\n".repeat(MAX_EVENTS + 1)
        );
        assert!(check_feed(many.into_bytes(), None).is_err());

        // Malformed nested block inside VEVENT and mismatched END tags are rejected.
        let nested_event = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nBEGIN:VEVENT\r\nUID:2\r\nEND:VEVENT\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        assert!(check_feed(nested_event.as_bytes().to_vec(), None).is_err());
        let mismatched = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:1\r\nEND:VCALENDAR\r\n";
        assert!(check_feed(mismatched.as_bytes().to_vec(), None).is_err());
        let excessive_rdates = format!(
            "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:r\r\nSUMMARY:Many\r\nDTSTART:20261214T090000Z\r\nRDATE:{}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
            vec!["20261215T090000Z"; MAX_RDATES_PER_EVENT + 1].join(",")
        );
        let kept = check_feed(excessive_rdates.into_bytes(), None).unwrap().0;
        assert!(rustle_calendar::parse(&kept).is_empty(), "event with too many RDATEs dropped");
    }
}
