//! Keeps the search index filled with the text of downloaded messages.

use rustle_domain::MessageId;
use rustle_storage::Store;
use tracing::{info, warn};

use crate::EngineError;

const BATCH: u32 = 50;

/// The words a message can be found by: its readable text and attachment names.
pub fn searchable_text(raw: &[u8]) -> String {
    let body = rustle_protocol::mime::parse_body(raw);
    let mut text = body.text;
    for a in &body.attachments {
        text.push('\n');
        text.push_str(&a.filename);
    }
    text
}

pub fn index_one(store: &Store, id: MessageId, raw: &[u8]) -> Result<(), EngineError> {
    store.index_body_text(id, &searchable_text(raw))?;
    Ok(())
}

/// Index every downloaded message that is not searchable yet, e.g. mail that
/// was opened before search existed. Returns how many were indexed.
/// Stops between two mails once `stop` is set (the engine is closing).
pub fn index_pending(store: &Store, stop: &std::sync::atomic::AtomicBool) -> Result<usize, EngineError> {
    let mut total = 0;
    loop {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            info!(count = total, "search indexing paused: closing");
            break;
        }
        let batch = store.unindexed_bodies(BATCH)?;
        if batch.is_empty() {
            break;
        }
        for (id, raw) in &batch {
            if stop.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            if let Err(e) = index_one(store, *id, raw) {
                warn!(message_id = id.0, error = %e, "could not index message");
                return Err(e);
            }
            total += 1;
        }
    }
    if total > 0 {
        info!(count = total, "downloaded messages made searchable");
    }
    Ok(total)
}
