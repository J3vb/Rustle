//! Cancellation during the asynchronous setup of a calendar write.

use super::*;
use rustle_accounts::{AccountsError, Credentials, preset};
use rustle_domain::{CalendarPart, OutboxId, OutgoingDraft};
use rustle_storage::InviteAnswer;

struct CancelDuringLogin {
    store: Store,
    id: OutboxId,
}

#[async_trait]
impl CredentialSource for CancelDuringLogin {
    async fn credentials(&self, _: &Account) -> Result<Credentials, AccountsError> {
        tokio::task::yield_now().await;
        assert!(self.store.outbox_take(self.id).unwrap().is_some());
        Ok(Credentials::Password(std::process::id().to_string()))
    }

    fn invalidate(&self, _: AccountId) {}
}

#[tokio::test]
async fn cancelling_during_calendar_login_prevents_both_add_and_update() {
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Custom, "me@example.org", "Me")).unwrap();
    let url = "https://dav.example.org/cal/work/";
    let calendar = store.upsert_calendar(account, url, "Work", None).unwrap();
    let server = crate::fake::FakeBackend::new();
    server.add_calendar(url, "Work");
    let invite = "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:u\r\nSUMMARY:Call\r\n\
                  DTSTART:20261216T090000Z\r\nDTEND:20261216T100000Z\r\nORGANIZER:mailto:ann@example.org\r\n\
                  ATTENDEE;PARTSTAT=NEEDS-ACTION:mailto:me@example.org\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    let me = rustle_calendar::Person { name: "Me".into(), email: "me@example.org".into() };
    let event = rustle_calendar::read_invite(invite).unwrap().event;
    let ics = rustle_calendar::reply_ics(&event, &me, Answer::Accept, chrono::Utc::now());
    let draft = OutgoingDraft {
        to: vec!["ann@example.org".into()],
        calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
        ..Default::default()
    };
    let choice = InviteAnswer { answer: "accepted".into(), sequence: event.sequence, answered_at: 20 };
    for existing in [false, true] {
        if existing {
            let ics = invite.replace("METHOD:REQUEST\r\n", "");
            store.upsert_calendar_object(calendar, &format!("{url}u.ics"), "etag", &ics).unwrap();
        }
        let id = store.queue_invite_answer(account, &draft, "u", &choice).unwrap().unwrap();
        let reply = QueuedReply {
            id,
            key: "u".into(),
            sender: me.email.clone(),
            recovering: false,
            partial_snapshot: None,
        };
        let login = CancelDuringLogin { store: store.clone(), id };
        let result = write_invite_answer_as(&store, &server, &login, account, invite, Answer::Accept, Some(&reply));
        assert_eq!(result.await.unwrap(), AnswerWritten::Skipped);
        assert!(store.outbox_get(id).unwrap().is_none());
        assert_eq!(server.calendar_writes(), 0);
    }
}
