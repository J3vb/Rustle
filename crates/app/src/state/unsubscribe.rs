//! What the status line says after an Unsubscribe.

use rustle_domain::MessageId;

use super::{MailState, Status};

impl MailState {
    pub fn begin_unsubscribe(&mut self, message: MessageId) -> bool {
        if !self.pending_unsubscribe.insert(message) {
            return false;
        }
        self.clear_unsubscribe_error(message);
        true
    }

    /// A retry can finish in another window. Keep newer problems and the notice history.
    pub(super) fn clear_unsubscribe_error(&mut self, message: MessageId) {
        if let Some((_, old)) = self.unsubscribe_error.take_if(|(id, _)| *id == message)
            && matches!(&self.status, Status::Error(text) if *text == old)
        {
            self.status = Status::Ok("Ready".into());
        }
    }
}

pub(super) fn status(error: Option<&str>) -> Status {
    match error {
        None => Status::Ok("Unsubscribed. Some lists take a few days to stop.".into()),
        Some(e) => Status::Error(format!("Could not unsubscribe ({e}). The list's own page may still work.")),
    }
}
