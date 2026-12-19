//! What the status line says after an Unsubscribe.

use rustle_domain::MessageId;

use super::{MailState, Status};

impl MailState {
    pub fn begin_unsubscribe(&mut self, message: MessageId) -> bool {
        if !self.pending_unsubscribe.insert(message) {
            return false;
        }
        if let Some((id, old)) = &self.unsubscribe_error
            && *id == message
            && matches!(&self.status, Status::Error(text) if text == old)
        {
            self.status = Status::Idle;
            self.unsubscribe_error = None;
        }
        true
    }
}

pub(super) fn status(error: Option<&str>) -> Status {
    match error {
        None => Status::Ok("Unsubscribed. Some lists take a few days to stop.".into()),
        Some(e) => Status::Error(format!("Could not unsubscribe ({e}). The list's own page may still work.")),
    }
}
