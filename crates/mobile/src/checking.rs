//! One look for new mail that says when it is over, for the check the phone runs while
//! the app is closed.

use std::collections::HashSet;
use std::time::Duration;

use rustle_domain::OutboxState;
use rustle_engine::Command;
use tracing::{info, instrument};

use crate::CoreError;
use crate::mailbox::{Mailbox, closed};
use crate::writing::{MAX_UNDO_SECONDS, now_ms};

#[uniffi::export(async_runtime = "tokio")]
impl Mailbox {
    /// Sync every account. Returns after `new_mail` was called for what arrived, and
    /// after the outbox sent what was due: closing would cut a send off.
    #[instrument(skip_all)]
    pub async fn check_mail(&self) -> Result<(), CoreError> {
        let accounts: HashSet<_> = self.store.list_accounts()?.iter().map(|a| a.id).collect();
        if accounts.is_empty() {
            return Ok(());
        }
        info!(accounts = accounts.len(), "looking for new mail");
        let done = self.events.wait_for_check(accounts);
        self.send(Command::SyncAll)?;
        done.await.map_err(|_| closed())?;
        self.outbox_settled().await?;
        self.bring_back_stopped()
    }
}

impl Mailbox {
    /// Waits while a mail is going out or is about to. One that waits for a later retry is left.
    async fn outbox_settled(&self) -> Result<(), CoreError> {
        loop {
            self.with_engine(|_| ())?;
            let now = now_ms();
            let soon = now + i64::from(MAX_UNDO_SECONDS) * 1000;
            let going = self.store.outbox_list()?.iter().any(|item| match item.state {
                OutboxState::Sending => true,
                OutboxState::Waiting => {
                    let due = item.next_try_at.max(item.send_at);
                    due <= now || (item.attempts == 0 && due <= soon)
                }
                OutboxState::Stopped | OutboxState::SignIn => false,
            });
            if !going {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}
