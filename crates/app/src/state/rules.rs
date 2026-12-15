//! What the mail list does after the mail rules ran on a folder.

use super::{MailState, Status};

impl MailState {
    pub(super) fn rules_ran(&mut self, acted: usize, error: Option<&str>) {
        self.status = match (error, acted) {
            (Some(e), _) => Status::Error(format!("The rules could not run: {e}")),
            (None, 0) => Status::Ok("The rules found nothing to do.".into()),
            (None, 1) => Status::Ok("The rules sorted 1 mail.".into()),
            (None, n) => Status::Ok(format!("The rules sorted {n} mails.")),
        };
        self.reload();
    }
}
