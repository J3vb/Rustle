//! What the status line says when a message goes into the Outbox.

use rustle_domain::OutboxId;

use super::MailState;

impl MailState {
    /// "Sending…", or when it waits for a set time, when it will go.
    pub(super) fn queued_text(&self, id: OutboxId) -> String {
        let later = self.store.outbox_get(id).ok().flatten().map(|i| i.send_at);
        match later.filter(|at| *at > chrono::Utc::now().timestamp_millis()) {
            Some(at) => format!("In the Outbox, sends {}", crate::compose_logic::local_time(at)),
            None => "Sending…".into(),
        }
    }
}
