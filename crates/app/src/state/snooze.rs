//! Snoozing mail out of the list; the times and the menu are in `snooze.rs` and `view/snooze.rs`.

use tracing::{error, info};

use super::{MailState, Status};

impl MailState {
    /// Hide the selected mail until `until` (Unix seconds). Returns how many were hidden.
    pub fn snooze_selected(&mut self, until: i64) -> usize {
        let ids = self.selection();
        if ids.is_empty() {
            return 0;
        }
        if let Err(e) = self.store.snooze(&ids, until) {
            error!(error = %e, "could not snooze");
            self.status = Status::Error("Could not snooze the mail".into());
            return 0;
        }
        self.take_out(&ids);
        self.refresh_counts();
        info!(count = ids.len(), until, "mail snoozed");
        ids.len()
    }
}
