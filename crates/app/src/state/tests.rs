//! Tests of the mail state (`state.rs`). Shared helpers live here; each topic has its own file in `state/tests/`.

use super::*;

use rustle_accounts::preset;
use rustle_domain::{Address, Flags, MessageHeaders, Provider};
use rustle_engine::SyncReport;

fn headers(uid: u32, date: i64) -> MessageHeaders {
    MessageHeaders {
        uid,
        subject: format!("s{uid}"),
        from: Some(Address { name: None, email: "a@b.c".into() }),
        to: vec![],
        cc: Vec::new(),
        date,
        flags: Flags::default(),
        size: 1,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    }
}

fn store_with_mail() -> (Store, AccountId, FolderId, FolderId) {
    let store = Store::open_in_memory().unwrap();
    let acc = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_messages(inbox, &[headers(1, 10), headers(2, 20)]).unwrap();
    (store, acc, inbox, sent)
}

#[test]
fn starts_on_inbox_with_messages() {
    let (store, _, inbox, _) = store_with_mail();
    let s = MailState::new(store);
    assert_eq!(s.selected_folder, Some(inbox));
    assert_eq!(s.messages.len(), 2);
    assert_eq!(s.messages[0].subject, "s2");
    assert_eq!(s.total_unread(), 2);
}

fn ids(s: &MailState, rows: &[usize]) -> Vec<MessageId> {
    rows.iter().map(|i| s.messages[*i].id).collect()
}

/// A mail for the conversation tests: its own Message-ID and the ids it answers.
pub(super) fn talk(uid: u32, date: i64, subject: &str, own: &str, answers: &[&str]) -> MessageHeaders {
    MessageHeaders {
        subject: subject.into(),
        message_id_header: Some(own.into()),
        references: answers.iter().map(|s| s.to_string()).collect(),
        ..headers(uid, date)
    }
}

/// Inbox, newest first: "Re: Plan" (50), "Re: Plan" (40), "Plan" (30), s2 (20), s1 (10).
/// The three Plan mails are one conversation.
pub(super) fn store_with_conversation() -> (Store, FolderId, FolderId) {
    let (store, _, inbox, sent) = store_with_mail();
    store
        .upsert_messages(
            inbox,
            &[
                talk(3, 30, "Plan", "<a@x>", &[]),
                talk(4, 40, "Re: Plan", "<b@x>", &["<a@x>"]),
                talk(5, 50, "Re: Plan", "<c@x>", &["<a@x>", "<b@x>"]),
            ],
        )
        .unwrap();
    (store, inbox, sent)
}

pub(super) fn subjects(s: &MailState) -> Vec<(&str, i64)> {
    s.messages.iter().map(|m| (m.subject.as_str(), m.date)).collect()
}

mod all_inboxes;
mod bulk;
mod conversations;
mod filing;
mod hidden;
mod moving;
mod navigation;
mod next_unread;
mod paging;
mod pictures;
mod reading;
mod search;
mod selection;
