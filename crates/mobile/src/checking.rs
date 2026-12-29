//! One look for new mail that says when it is over, for the check the phone runs while
//! the app is closed.

use std::collections::HashSet;

use rustle_engine::Command;
use tracing::{info, instrument};

use crate::CoreError;
use crate::mailbox::{Mailbox, closed};

#[uniffi::export(async_runtime = "tokio")]
impl Mailbox {
    /// Sync every account. Returns after `new_mail` was called for what arrived.
    #[instrument(skip_all)]
    pub async fn check_mail(&self) -> Result<(), CoreError> {
        let accounts: HashSet<_> = self.store.list_accounts()?.iter().map(|a| a.id).collect();
        if accounts.is_empty() {
            return Ok(());
        }
        info!(accounts = accounts.len(), "looking for new mail");
        let done = self.events.wait_for_check(accounts);
        self.send(Command::SyncAll)?;
        done.await.map_err(|_| closed())
    }
}
