//! Web calendars: an `.ics` link the user subscribed to (public holidays, a
//! sports club). Read-only. Downloaded without any login, at most every few
//! hours, and only over https.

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

/// The text of a downloaded feed, made safe to keep: whoever runs the web
/// server writes it. Read line by line the way the calendar reader does,
/// then: every reminder block (VALARM) is left out, so a feed can't pop up
/// messages; events whose repeat rule runs more than once a day are left
/// out, so a feed can't make the calendar work out millions of times; more
/// than `MAX_EVENTS` events is refused.
fn check_feed(data: Vec<u8>) -> Result<String, EngineError> {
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
    let mut out = String::with_capacity(text.len());
    let mut event: Option<(String, bool)> = None;
    let (mut alarm_depth, mut events) = (0usize, 0usize);
    for line in &lines {
        let (name, value) = name_and_value(line);
        let is = |n: &str, v: &str| name == n && value == v;
        if is("BEGIN", "VALARM") {
            alarm_depth += 1;
            continue;
        }
        if alarm_depth > 0 {
            if is("END", "VALARM") {
                alarm_depth -= 1;
            }
            continue;
        }
        if is("BEGIN", "VEVENT") {
            events += 1;
            if events > MAX_EVENTS {
                return Err(EngineError::Server(format!("the calendar has more than {MAX_EVENTS} events")));
            }
            event = Some((String::new(), false));
        }
        match event.as_mut() {
            Some((buf, too_often)) => {
                if matches!(name.as_str(), "RRULE" | "EXRULE") && runs_too_often(&value) {
                    *too_often = true;
                }
                buf.push_str(line);
                buf.push_str("\r\n");
                if is("END", "VEVENT") {
                    let (block, too_often) = event.take().unwrap_or_default();
                    if too_often {
                        debug!("event that repeats too often left out");
                    } else {
                        out.push_str(&block);
                    }
                }
            }
            None => {
                out.push_str(line);
                out.push_str("\r\n");
            }
        }
    }
    Ok(out)
}

/// A repeat rule that runs more than once a day: every second, minute or
/// hour, or a daily (or longer) rule with BYHOUR, BYMINUTE or BYSECOND.
fn runs_too_often(rule: &str) -> bool {
    rule.split(';').any(|part| {
        matches!(part.trim(), "FREQ=SECONDLY" | "FREQ=MINUTELY" | "FREQ=HOURLY")
            || ["BYHOUR=", "BYMINUTE=", "BYSECOND="].iter().any(|p| part.trim().starts_with(p))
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
            let built = reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .no_proxy()
                .dns_resolver(std::sync::Arc::new(rustle_protocol::net::PublicOnly))
                .user_agent("Rustle calendar")
                .redirect(reqwest::redirect::Policy::custom(|attempt| {
                    if attempt.previous().len() >= 5 {
                        attempt.error("too many redirects")
                    } else if attempt.url().scheme() != "https" {
                        attempt.error("redirect to an insecure address")
                    } else if !rustle_protocol::net::is_public_url(attempt.url(), true) {
                        attempt.error("redirect to a local address")
                    } else {
                        attempt.follow()
                    }
                }))
                .build()
                .map_err(|e| EngineError::Server(e.to_string()))?;
            CLIENT.get_or_init(|| built)
        }
    };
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
) -> Result<(CalendarId, String), EngineError> {
    let url = check_feed_url(link).map_err(EngineError::Server)?;
    if store.all_calendars()?.iter().any(|c| c.account_id == account && c.url == url) {
        return Err(EngineError::Server("you already have this calendar".into()));
    }
    let ics = check_feed(backend.fetch_feed(&url).await?)?;
    let name = feed_name(&ics, &url);
    let id = store.add_web_calendar(account, &url, &name)?;
    store.replace_web_calendar(id, &ics, now)?;
    info!(events = rustle_calendar::parse(&ics).len(), "web calendar added");
    Ok((id, name))
}

/// Download the account's web calendars that are due. Returns whether any changed.
/// A feed that fails is logged and tried again after the next wait.
#[instrument(skip_all, fields(account = %account))]
pub async fn refresh(
    store: &Store,
    backend: &dyn MailBackend,
    account: AccountId,
    now: i64,
) -> Result<bool, EngineError> {
    let mut changed = false;
    for (cal, fetched) in store.web_calendars(account)? {
        if fetched.is_some_and(|t| now - t < REFRESH_SECS && t <= now) {
            continue;
        }
        let got = match backend.fetch_feed(&cal.url).await {
            Ok(data) => check_feed(data),
            Err(e) => Err(e),
        };
        // One feed's trouble (also removed meanwhile) never stops the others.
        let stored = match got {
            Ok(ics) => {
                let old = store.calendar_files(cal.id).ok().and_then(|f| f.into_iter().next()).map(|(_, ics)| ics);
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
                changed |= new;
                debug!(calendar = cal.id.0, "web calendar looked at");
            }
            Err(e) => warn!(calendar = cal.id.0, error = %e, "web calendar not stored"),
        }
    }
    Ok(changed)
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

    #[test]
    fn feeds_are_named_and_checked() {
        let ics = "BEGIN:VCALENDAR\r\nX-WR-CALNAME:Feestdagen België\r\nEND:VCALENDAR\r\n";
        assert_eq!(feed_name(ics, "https://x.example/a.ics"), "Feestdagen België");
        assert_eq!(feed_name("BEGIN:VCALENDAR\r\nEND:VCALENDAR", "https://x.example/a.ics"), "x.example");
        assert!(check_feed(b"\xEF\xBB\xBFBEGIN:VCALENDAR\r\nEND:VCALENDAR".to_vec()).is_ok());
        assert!(check_feed(b"<html>login</html>".to_vec()).is_err());
        assert!(check_feed(vec![0xff, 0xfe]).is_err());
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
        let kept = check_feed(feed.as_bytes().to_vec()).unwrap();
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
        let kept = check_feed(sneaky.as_bytes().to_vec()).unwrap();
        assert!(!kept.contains("Pop"), "{kept}");
        let parsed = rustle_calendar::parse(&kept);
        assert_eq!(parsed.len(), 1, "the folded BEGIN:VEVENT with a many-times-a-day rule is gone");
        assert!(parsed[0].alarms.is_empty());

        // Review: a ':' inside a quoted parameter is read like the calendar reader reads it.
        let quoted = "BEGIN:VCALENDAR\r\nBEGIN;X=\"a:b\":VEVENT\r\nUID:1\r\nSUMMARY:Q\r\nDTSTART:20261214T090000Z\r\n\
                      RRULE;X=\"a:b\":FREQ=MINUTELY\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
        let kept = check_feed(quoted.as_bytes().to_vec()).unwrap();
        assert!(rustle_calendar::parse(&kept).is_empty(), "{kept}");
        let many = format!(
            "BEGIN:VCALENDAR\r\n{}END:VCALENDAR\r\n",
            "BEGIN;X=\"a:b\":VEVENT\r\nUID:x\r\nEND:VEVENT\r\n".repeat(MAX_EVENTS + 1)
        );
        assert!(check_feed(many.into_bytes()).is_err());

        let many = format!(
            "BEGIN:VCALENDAR\r\n{}END:VCALENDAR\r\n",
            "BEGIN:VEVENT\r\nUID:x\r\nEND:VEVENT\r\n".repeat(MAX_EVENTS + 1)
        );
        assert!(check_feed(many.into_bytes()).is_err());
    }
}
