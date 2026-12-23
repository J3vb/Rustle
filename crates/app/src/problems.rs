//! What in the Outbox the user has to hear about: mail that will not go out, and mail
//! that waits while Rustle is closed or locked.

use rustle_domain::{OutboxItem, OutboxState};

use crate::compose_logic::local_time;

/// Mail that stays in the Outbox until the user does something.
pub fn needs_attention(item: &OutboxItem) -> bool {
    matches!(item.state, OutboxState::Stopped | OutboxState::SignIn)
}

/// Mail Rustle still has to send by itself, and cannot while it is closed or locked. Mail
/// that is due now and never failed is left out, as it is usually on its way already. One
/// that still waits behind another is not sent by closing: it goes at the next start.
pub fn waits_while_closed(items: &[OutboxItem], now_ms: i64) -> Vec<&OutboxItem> {
    let mut waiting: Vec<&OutboxItem> =
        items.iter().filter(|i| i.state == OutboxState::Waiting && (i.send_at > now_ms || i.attempts > 0)).collect();
    waiting.sort_by_key(|i| i.send_at);
    waiting
}

pub fn subject(item: &OutboxItem) -> String {
    let subject = rustle_protocol::headers::one_line(&item.draft.subject);
    if subject.is_empty() {
        return "(no subject)".into();
    }
    match subject.char_indices().nth(60) {
        Some((end, _)) => format!("{}…", &subject[..end]),
        None => subject,
    }
}

/// When a waiting mail was to go out.
pub fn due(item: &OutboxItem, now_ms: i64) -> String {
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

/// The line on the lock screen. No names or subjects: anyone can read that screen.
pub fn lock_line(items: &[OutboxItem], now_ms: i64) -> Option<String> {
    let waiting = waits_while_closed(items, now_ms);
    let first = waiting.first()?;
    Some(match waiting.len() {
        1 => format!("1 mail waits until you unlock ({}).", due(first, now_ms)),
        n => format!("{n} mails wait until you unlock (first one {}).", due(first, now_ms)),
    })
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
    #[test]
    fn scheduled_and_retrying_mail_waits_but_stopped_and_due_mail_does_not() {
        let now = 1_000_000;
        let items = [
            item(OutboxState::Waiting, now + 3_600_000, 0, "later"),
            item(OutboxState::Waiting, now - 5_000, 2, "failed once"),
            item(OutboxState::Waiting, now, 0, "goes out before the stop"),
            item(OutboxState::Stopped, now + 10, 1, "stopped"),
            item(OutboxState::Sending, now + 20, 0, "on its way"),
        ];
        let subjects: Vec<String> = waits_while_closed(&items, now).into_iter().map(subject).collect();
        assert_eq!(subjects, ["failed once", "later"]);
        assert_eq!(items.iter().filter(|i| needs_attention(i)).count(), 1);
        assert_eq!(lock_line(&items, now).unwrap(), "2 mails wait until you unlock (first one tries again).");
        let soon = [item(OutboxState::Waiting, now + 9_000, 0, "secret subject")];
        assert_eq!(lock_line(&soon, now).unwrap(), "1 mail waits until you unlock (due now).");
        assert_eq!(lock_line(&items[2..], now), None);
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
