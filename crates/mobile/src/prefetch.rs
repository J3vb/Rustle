//! Fetching mail ahead of time while the app is open, so it opens at once and also
//! without a connection. Newest first, one at a time, whole mails up to [`LIMIT`].

use std::collections::HashMap;
use std::sync::Weak;
use std::sync::mpsc::Receiver;

use rustle_domain::MessageId;
use rustle_engine::Command;
use tracing::{debug, instrument, warn};

use crate::CoreError;
use crate::mailbox::{Mailbox, closed};

/// Bigger mail, mostly mail with files, waits until it is opened.
const LIMIT: u32 = 250 * 1024;

/// After this many failures in a row the connection is the likely cause: wait for the next sync.
const IN_A_ROW: usize = 3;

/// A mail that failed this often is left until it is opened.
const TRIES: u8 = 3;

/// Runs on its own thread. Each message on `synced` means there may be new mail to fetch.
pub(crate) fn run(mailbox: Weak<Mailbox>, synced: Receiver<()>) {
    let mut failed = HashMap::new();
    while synced.recv().is_ok() {
        // Several syncs can end while one round runs: one more round covers them.
        while synced.try_recv().is_ok() {}
        let Some(mailbox) = mailbox.upgrade() else { return };
        if let Err(e) = mailbox.fetch_ahead(&mut failed) {
            warn!(error = %e, "could not fetch mail ahead of time");
        }
    }
}

impl Mailbox {
    #[instrument(skip_all)]
    fn fetch_ahead(&self, failed: &mut HashMap<MessageId, u8>) -> Result<(), CoreError> {
        let missing = self.store.messages_without_body(LIMIT)?;
        let mut fetched = 0usize;
        let mut in_a_row = 0;
        for message in missing {
            if failed.get(&message).is_some_and(|tries| *tries >= TRIES) {
                continue;
            }
            let answer = self.events.wait_quietly_for_body(message);
            self.send(Command::FetchBody(message))?;
            match answer.blocking_recv().map_err(|_| closed())? {
                Ok(()) => {
                    fetched += 1;
                    in_a_row = 0;
                }
                Err(e) => {
                    debug!(message_id = message.0, error = %e, "not fetched ahead");
                    *failed.entry(message).or_default() += 1;
                    in_a_row += 1;
                    if in_a_row >= IN_A_ROW {
                        break;
                    }
                }
            }
        }
        if fetched > 0 {
            debug!(fetched, "mail fetched ahead of time");
            // Once for the whole round: the lists read their previews again.
            self.events.changed();
        }
        Ok(())
    }
}
