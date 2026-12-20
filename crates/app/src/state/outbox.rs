//! What the status line says when a message goes into the Outbox.

use rustle_domain::{OutboxId, OutboxItem, OutboxState};

use super::{MailState, Status};

fn scheduled(item: &OutboxItem) -> bool {
    item.state == OutboxState::Waiting
        && item.attempts == 0
        && item.scheduled_at().is_some_and(|at| at > chrono::Utc::now().timestamp_millis())
}

impl MailState {
    /// An immediate send has no promised time. Only an action on this exact
    /// row can retract the acknowledgement, even if another row has the same text.
    pub(crate) fn queued_status(&mut self, id: OutboxId, text: &str) -> Status {
        let stopped = self.store.outbox_get(id).ok().flatten().is_some_and(|item| item.state == OutboxState::Stopped);
        let status = if stopped {
            Status::Error("Not sent. Your message is in the Outbox. Choose Send now or Change.".into())
        } else {
            Status::Ok(text.into())
        };
        self.outbox_status = Some((id, None, status.clone()));
        status
    }

    /// Remember the exact row. Two different replies can have the same Send later time.
    pub(crate) fn scheduled_status(&mut self, id: OutboxId) -> Option<Status> {
        let item = self.store.outbox_get(id).ok().flatten().filter(scheduled)?;
        let status = Status::Ok(format!("In the Outbox, sends {}", crate::compose_logic::local_time(item.send_at)));
        self.outbox_status = Some((id, Some(item.send_at), status.clone()));
        Some(status)
    }

    /// A local Change, Delete or Send now can retire a status without an engine event.
    /// Return the old text too, in case printing temporarily covered it.
    pub(crate) fn retire_schedule(&mut self, list: Option<&[OutboxItem]>, ended: Option<OutboxId>) -> Option<Status> {
        let (id, at, _) = self.outbox_status.as_ref()?;
        if ended != Some(*id) {
            // A failed read only tells us about the row whose change succeeded.
            let at = (*at)?;
            let current = |item: &OutboxItem| item.id == *id && item.send_at == at && scheduled(item);
            if list?.iter().any(current) {
                return None;
            }
        }
        let (_, _, old) = self.outbox_status.take()?;
        if self.status == old {
            self.status = Status::Idle;
        }
        Some(old)
    }
}
