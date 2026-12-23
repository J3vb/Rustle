//! What the user has to hear about, in words: mail that will not go out, mail that waits
//! while Rustle is closed or locked, and web calendars that stopped updating.

use chrono::{Datelike, TimeZone};
use rustle_domain::{OutboxItem, OutboxState};

use crate::compose_logic::local_time;

/// Mail that stays in the Outbox until the user does something.
pub fn needs_attention(item: &OutboxItem) -> bool {
    matches!(item.state, OutboxState::Stopped | OutboxState::SignIn)
}

/// Mail Rustle still has to send by itself, and does not while it is closed or locked.
/// That is also mail that is going out now, and mail that is due and waits behind it: once
/// Rustle stops it starts no next mail, and a send that takes too long is cut off. The one
/// going out comes first.
pub fn waits_while_closed(items: &[OutboxItem]) -> Vec<&OutboxItem> {
    let mut waiting: Vec<&OutboxItem> =
        items.iter().filter(|i| matches!(i.state, OutboxState::Waiting | OutboxState::Sending)).collect();
    waiting.sort_by_key(|i| (i.state != OutboxState::Sending, i.send_at));
    waiting
}

pub fn subject(item: &OutboxItem) -> String {
    short_subject(&item.draft.subject)
}

/// A subject as one short line.
pub fn short_subject(subject: &str) -> String {
    let subject = rustle_protocol::headers::one_line(subject);
    if subject.is_empty() {
        return "(no subject)".into();
    }
    match subject.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", &subject[..end]),
        None => subject,
    }
}

/// What a row of the question before closing says: what the mail is doing, or when it goes.
pub fn row_state(item: &OutboxItem, now_ms: i64) -> String {
    if item.state == OutboxState::Sending {
        "sending now".into()
    } else if item.attempts > 0 {
        "tries again".into()
    } else if item.send_at - now_ms < 60_000 {
        "waiting".into()
    } else {
        local_time(item.send_at)
    }
}

/// When a waiting mail was to go out, for the lock screen.
fn due(item: &OutboxItem, now_ms: i64) -> String {
    if item.attempts > 0 {
        "tries again".into()
    } else if item.send_at - now_ms < 60_000 {
        "due now".into()
    } else {
        local_time(item.send_at)
    }
}

/// The line on the card about mail that was not sent.
pub fn unsent_line(items: &[&OutboxItem]) -> String {
    match items {
        [one] => format!("\"{}\" is waiting in your Outbox.", subject(one)),
        _ => format!("{} mails are waiting in your Outbox.", items.len()),
    }
}

/// The line on the card about web calendars that stopped updating: how many, and the name
/// of the first with when it last downloaded (Unix seconds).
pub fn calendar_line(count: usize, name: &str, ok_at: i64, now: i64) -> String {
    if count > 1 {
        return format!("{count} calendars have not updated for 3 days or more.");
    }
    let local = |at| chrono::Local.timestamp_opt(at, 0).single();
    let since = local(ok_at).map(|day| {
        let this_year = local(now).is_some_and(|now| now.year() == day.year());
        day.format(if this_year { "%-d %b" } else { "%-d %b %Y" }).to_string()
    });
    let name = short_subject(name);
    match since {
        Some(since) => format!("\"{name}\" has not updated since {since}."),
        None => format!("\"{name}\" has not updated for 3 days or more."),
    }
}

/// The line on the lock screen. No names or subjects: anyone can read that screen.
/// A mail that was going out has its own words: it may be gone by the time this is read.
pub fn lock_line(items: &[OutboxItem], now_ms: i64) -> Option<String> {
    let (sending, waiting): (Vec<_>, Vec<_>) =
        waits_while_closed(items).into_iter().partition(|i| i.state == OutboxState::Sending);
    let sending = match sending.len() {
        0 => None,
        1 => Some("1 mail was still being sent.".to_string()),
        n => Some(format!("{n} mails were still being sent.")),
    };
    let waiting = waiting.first().map(|first| match waiting.len() {
        1 => format!("1 mail waits until you unlock ({}).", due(first, now_ms)),
        n => format!("{n} mails wait until you unlock (first one {}).", due(first, now_ms)),
    });
    let line = [sending, waiting].into_iter().flatten().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

#[cfg(test)]
mod tests {
    use rustle_domain::{AccountId, OutboxId, OutgoingDraft};

    use super::*;

    fn item(state: OutboxState, send_at: i64, attempts: u32, subject: &str) -> OutboxItem {
        OutboxItem {
            id: OutboxId(send_at),
            account: AccountId(1),
            draft: OutgoingDraft { subject: subject.into(), ..Default::default() },
            source: None,
            state,
            attempts,
            send_at,
            next_try_at: send_at,
            last_error: None,
            created_at: 0,
        }
    }

    /// Review 22 Dec 2026 (D3): lock and quit said nothing about mail that waits.
    /// Review 23 Dec 2026 (ENGINE-SEND-1): and nothing about mail that was going out.
    #[test]
    fn every_unsent_mail_waits_but_stopped_mail_does_not() {
        let now = 1_000_000;
        let items = [
            item(OutboxState::Waiting, now + 3_600_000, 0, "later"),
            item(OutboxState::Waiting, now - 5_000, 2, "failed once"),
            item(OutboxState::Waiting, now, 0, "behind it"),
            item(OutboxState::Stopped, now + 10, 1, "stopped"),
            item(OutboxState::SignIn, now + 11, 1, "sign in"),
            item(OutboxState::Sending, now + 20, 1, "on its way"),
        ];
        let rows: Vec<(String, String)> =
            waits_while_closed(&items).into_iter().map(|i| (subject(i), row_state(i, now))).collect();
        let rows: Vec<(&str, &str)> = rows.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(
            rows[..3],
            [("on its way", "sending now"), ("failed once", "tries again"), ("behind it", "waiting")]
        );
        assert_eq!((rows.len(), rows[3].0), (4, "later"));
        assert_eq!(items.iter().filter(|i| needs_attention(i)).count(), 2);
        assert_eq!(
            lock_line(&items, now).unwrap(),
            "1 mail was still being sent. 3 mails wait until you unlock (first one tries again)."
        );
        assert_eq!(lock_line(&items[5..], now).unwrap(), "1 mail was still being sent.");
        let soon = [item(OutboxState::Waiting, now + 9_000, 0, "secret subject")];
        assert_eq!(lock_line(&soon, now).unwrap(), "1 mail waits until you unlock (due now).");
        assert_eq!(lock_line(&items[3..5], now), None);
    }

    #[test]
    fn the_calendar_card_names_one_calendar_and_its_day() {
        let at = |y, m, d| chrono::Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap().timestamp();
        let now = at(2026, 12, 23);
        assert_eq!(calendar_line(1, "Football", at(2026, 12, 18), now), "\"Football\" has not updated since 18 Dec.");
        assert_eq!(calendar_line(1, "Football", at(2025, 1, 5), now), "\"Football\" has not updated since 5 Jan 2025.");
        assert_eq!(
            calendar_line(2, "Football", at(2026, 12, 18), now),
            "2 calendars have not updated for 3 days or more."
        );
    }

    #[test]
    fn the_card_names_one_mail_and_counts_more() {
        let one = item(OutboxState::Stopped, 1, 0, "Offer\r\nfor Friday");
        assert_eq!(unsent_line(&[&one]), "\"Offer  for Friday\" is waiting in your Outbox.");
        assert_eq!(unsent_line(&[&one, &one]), "2 mails are waiting in your Outbox.");
        assert_eq!(subject(&item(OutboxState::Stopped, 1, 0, "  ")), "(no subject)");
        assert_eq!(subject(&item(OutboxState::Stopped, 1, 0, &"é".repeat(80))).chars().count(), 61);
    }
}
