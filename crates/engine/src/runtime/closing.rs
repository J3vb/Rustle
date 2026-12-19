//! Starting and closing the engine's background work: indexing at start; on close, running
//! changes get time to finish, then everything stops.
//!
//! Changes the user asked for (send, move, delete, flags, folders, events, drafts on the
//! server) run in the `busy` set: cut off, a change would quietly come undone at the next
//! sync. Reading (bodies, pictures, older mail), sign-ins and updates are simply cut off.

use std::sync::{Arc, PoisonError};

use tracing::{debug, info, warn};

use super::{Engine, WEB_IMAGE_KEEP_DAYS};

/// How long closing waits for the servers to answer a goodbye (LOGOUT).
const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

impl Engine {
    /// Search indexing and cleanup at start. Holds a database connection: stopping waits
    /// for it, so the key never outlives the engine.
    pub(super) fn start_indexing(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(e) = crate::search::index_pending(&me.cfg.store, &me.stopping) {
                warn!(error = %e, "search indexing stopped");
            }
            let before = chrono::Utc::now().timestamp() - WEB_IMAGE_KEEP_DAYS * 86_400;
            match me.cfg.store.web_images_forget_before(before) {
                Ok(n) => debug!(removed = n, "old web pictures forgotten"),
                Err(e) => warn!(error = %e, "could not forget old web pictures"),
            }
        })
    }

    pub(super) async fn close(
        self: &Arc<Self>,
        mut busy: tokio::task::JoinSet<()>,
        outbox: tokio::task::JoinHandle<()>,
        indexing: tokio::task::JoinHandle<()>,
    ) {
        // A message that is going out right now gets time to finish:
        // cut off, it would wait for the user at the next start.
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
        // The same for a move or delete that is at the mail server right now:
        // cut off, the mail is gone here and comes back at the next sync.
        // All share one wait, so closing never takes longer than before.
        let until = tokio::time::Instant::now() + self.cfg.outbox.finish_on_close;
        let finish = async {
            let _sent = self.outbox_busy.lock().await;
            let _moved = self.relocating.write().await;
        };
        if tokio::time::timeout_at(until, finish).await.is_err() {
            warn!("closing while a message, a move or a delete is still on its way");
        }
        while busy.try_join_next().is_some() {}
        if !busy.is_empty() {
            info!(running = busy.len(), "letting running actions finish before closing");
            let all_done = async { while busy.join_next().await.is_some() {} };
            if tokio::time::timeout_at(until, all_done).await.is_err() {
                warn!(cut_off = busy.len(), "closing while actions are still running");
                busy.abort_all();
                let _ = tokio::time::timeout(CLOSE_TIMEOUT, async { while busy.join_next().await.is_some() {} }).await;
            }
        }
        outbox.abort();
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, outbox).await;
        let drained_watchers: Vec<_> =
            self.watchers.lock().unwrap_or_else(PoisonError::into_inner).drain().map(|(_, w)| w).collect();
        for watch in &drained_watchers {
            watch.abort();
        }
        for watch in drained_watchers {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, watch).await;
        }
        let mut reading = std::mem::take(&mut *self.reading.lock().unwrap_or_else(PoisonError::into_inner));
        reading.abort_all();
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, async { while reading.join_next().await.is_some() {} }).await;
        // Indexing sees `stopping` between two mails.
        if indexing.await.is_err() {
            warn!("search indexing ended with a panic");
        }
        // Saying goodbye to a server that is gone (after sleep) would wait for the network timeout.
        if tokio::time::timeout(CLOSE_TIMEOUT, self.pool.close_all()).await.is_err() {
            warn!("servers did not answer the goodbye in time; closing anyway");
        }
    }
}
