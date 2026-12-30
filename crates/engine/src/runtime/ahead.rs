//! Downloading mail before it is opened, so it can be read and searched without a
//! connection. Newest first, one mail at a time, so one of an account's two connections
//! stays free for what the user clicks.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use rustle_domain::{AccountId, MessageId};
use tracing::{debug, info, instrument, warn};

use super::{Engine, Event};

/// After this many failures in a row for an account its connection is the likely cause:
/// the rest of it waits for the next sync.
const IN_A_ROW: usize = 3;

/// A mail that failed this often is left until it is opened.
const TRIES: u8 = 3;

/// Per account and day. Gmail locks IMAP out for a day after about 2.5 GB.
const A_DAY: u64 = 1024 * 1024 * 1024;

const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[derive(Default)]
struct Memory {
    failed: HashMap<MessageId, u8>,
    fetched: HashMap<AccountId, (tokio::time::Instant, u64)>,
}

impl Engine {
    pub(super) fn start_fetching_ahead(self: &Arc<Self>) {
        let Some(limit) = self.cfg.sync_options.fetch_ahead else { return };
        let me = self.clone();
        self.spawn_reading(async move {
            let mut memory = Memory::default();
            loop {
                me.ahead_wake.notified().await;
                me.fetch_ahead(limit, &mut memory).await;
            }
        });
    }

    #[instrument(skip_all)]
    async fn fetch_ahead(&self, limit: u32, memory: &mut Memory) {
        let missing = match self.cfg.store.messages_without_body(limit) {
            Ok(missing) => missing,
            Err(e) => return warn!(error = %e, "could not list mail to fetch ahead"),
        };
        let mut in_a_row: HashMap<AccountId, usize> = HashMap::new();
        let mut fetched = 0usize;
        for (message, account, size) in missing {
            if self.stopping.load(Ordering::SeqCst) {
                break;
            }
            let day = memory.fetched.entry(account).or_insert((tokio::time::Instant::now(), 0));
            if day.0.elapsed() >= DAY {
                *day = (tokio::time::Instant::now(), 0);
            }
            if day.1 >= A_DAY
                || in_a_row.get(&account).is_some_and(|n| *n >= IN_A_ROW)
                || memory.failed.get(&message).is_some_and(|n| *n >= TRIES)
            {
                continue;
            }
            match self.pool.fetch_body(message).await {
                Ok(()) => {
                    day.1 += u64::from(size);
                    in_a_row.remove(&account);
                    fetched += 1;
                }
                Err(e) => {
                    debug!(message_id = message.0, error = %e, "not fetched ahead");
                    *memory.failed.entry(message).or_default() += 1;
                    *in_a_row.entry(account).or_default() += 1;
                }
            }
        }
        if fetched > 0 {
            info!(fetched, "mail fetched ahead of time");
            let _ = self.events.send(Event::FetchedAhead).await;
        }
    }
}
