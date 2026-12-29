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
    if !body.attachments.is_empty() {
        text.push(rustle_storage::ATTACHMENT_NAMES);
    }
    for a in &body.attachments {
        text.push('\n');
        text.push_str(&a.filename);
    }
    text
}

/// Make one downloaded message searchable. A note in the store says it is being read, so
/// a mail that stops the program here is found at the next start and not read again.
pub fn index_one(store: &Store, id: MessageId, raw: &[u8]) -> Result<(), EngineError> {
    store.note_bodies_reading(&[id], true)?;
    let indexed = store.index_body_text(id, &searchable_text(raw));
    store.forget_bodies_reading(&[id])?;
    Ok(indexed?)
}

/// The mails that were being read when the program last stopped. One that was read on its
/// own did it: it is left out of search for good, so Rustle cannot stop at every start. The
/// others shared a batch with it: each is read on its own now, which finds the one.
/// Returns how many were indexed.
fn settle_interrupted(store: &Store, stop: &std::sync::atomic::AtomicBool) -> Result<usize, EngineError> {
    let mut indexed = 0;
    for (id, alone) in store.bodies_left_reading()? {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        if alone {
            warn!(message_id = id.0, "reading this mail stopped Rustle before: it is left out of search");
            store.mark_body_indexed(id)?;
            store.forget_bodies_reading(&[id])?;
        } else if let Some(raw) = store.get_body(id)? {
            index_one(store, id, &raw)?;
            indexed += 1;
        } else {
            store.forget_bodies_reading(&[id])?;
        }
    }
    Ok(indexed)
}

/// Index every downloaded message that is not searchable yet, e.g. mail that
/// was opened before search existed. Returns how many were indexed.
/// Stops between two mails once `stop` is set (the engine is closing).
pub fn index_pending(store: &Store, stop: &std::sync::atomic::AtomicBool) -> Result<usize, EngineError> {
    let mut total = settle_interrupted(store, stop)?;
    loop {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            info!(count = total, "search indexing paused: closing");
            break;
        }
        let batch = store.unindexed_bodies(BATCH)?;
        if batch.is_empty() {
            break;
        }
        let ids: Vec<MessageId> = batch.iter().map(|(id, _)| *id).collect();
        store.note_bodies_reading(&ids, false)?;
        let done = index_batch(store, stop, &batch);
        store.forget_bodies_reading(&ids)?;
        let (indexed, go_on) = done?;
        total += indexed;
        if !go_on {
            break;
        }
    }
    if total > 0 {
        info!(count = total, "downloaded messages made searchable");
    }
    Ok(total)
}

/// Read and index one batch. Returns how many were indexed and whether to go on.
fn index_batch(
    store: &Store,
    stop: &std::sync::atomic::AtomicBool,
    batch: &[(MessageId, Vec<u8>)],
) -> Result<(usize, bool), EngineError> {
    let mut prepared = Vec::with_capacity(batch.len());
    let mut stopped = false;
    for (id, raw) in batch {
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            stopped = true;
            break;
        }
        prepared.push((*id, searchable_text(raw)));
    }
    if prepared.is_empty() {
        return Ok((0, false));
    }
    let mut indexed = 0;
    if let Err(e) = store.index_body_texts(&prepared) {
        warn!(error = %e, "batch search indexing failed, falling back per message");
        for (id, text) in prepared {
            if let Err(err) = store.index_body_text(id, &text) {
                if err.is_busy() {
                    warn!(message_id = id.0, error = %err, "database busy while indexing; will retry later");
                    return Err(err.into());
                }
                warn!(message_id = id.0, error = %err, "could not index message");
                store.mark_body_indexed(id)?;
            } else {
                indexed += 1;
            }
        }
    } else {
        indexed = prepared.len();
    }
    Ok((indexed, !stopped))
}
