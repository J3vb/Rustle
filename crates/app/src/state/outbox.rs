//! What the status line says when a message goes into the Outbox.

use rustle_domain::{OutboxId, OutboxItem, OutboxState};

use super::{MailState, Status};

fn scheduled(item: &OutboxItem) -> bool {
    item.state == OutboxState::Waiting && item.attempts == 0 && item.send_at > chrono::Utc::now().timestamp_millis()
}

impl MailState {
    /// Remember the exact row. Two different replies can have the same Send later time.
    pub(crate) fn scheduled_status(&mut self, id: OutboxId) -> Option<Status> {
        let item = self.store.outbox_get(id).ok().flatten().filter(scheduled)?;
        let status = Status::Ok(format!("In the Outbox, sends {}", crate::compose_logic::local_time(item.send_at)));
        self.scheduled_send = Some((id, item.send_at, status.clone()));
        Some(status)
    }

    /// A local Change, Delete or Send now can retire a schedule without an engine event.
    /// Return the old text too, in case printing temporarily covered it.
    pub(crate) fn retire_schedule(&mut self, list: Option<&[OutboxItem]>, ended: Option<OutboxId>) -> Option<Status> {
        let (id, at, _) = self.scheduled_send.as_ref()?;
        // A failed read only tells us about the row whose change succeeded.
        let current = |item: &OutboxItem| item.id == *id && item.send_at == *at && scheduled(item);
        if ended != Some(*id) && list.is_none_or(|rows| rows.iter().any(current)) {
            return None;
        }
        let (_, _, old) = self.scheduled_send.take()?;
        if self.status == old {
            self.status = Status::Idle;
        }
        Some(old)
    }
}
