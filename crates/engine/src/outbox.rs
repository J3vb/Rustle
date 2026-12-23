//! The outbox: every message goes through it on its way out.
//!
//! Send puts the message in the `outbox` table and one worker sends what is
//! due, oldest first. A try that fails because the server could not be reached
//! is repeated after a pause that grows. A message the server refuses, or one
//! that needs a new sign-in, waits for the user instead.

use std::sync::Arc;
use std::time::Duration;

use rustle_domain::{AccountId, FolderRole, OutboxId, OutboxItem, OutboxState, OutgoingDraft};
use tracing::{debug, error, info, warn};

use crate::EngineError;
use crate::runtime::{Engine, Event, Kept};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxOptions {
    /// How long to wait after the first, second, ... failed try. The last one repeats.
    pub retry: Vec<Duration>,
    /// When the program closes while a message is going out: how long it may take to finish.
    pub finish_on_close: Duration,
}

impl Default for OutboxOptions {
    fn default() -> Self {
        let secs = [30, 60, 120, 300, 900];
        Self { retry: secs.into_iter().map(Duration::from_secs).collect(), finish_on_close: Duration::from_secs(10) }
    }
}

impl OutboxOptions {
    /// The pause after try number `attempts` (1 = the first) failed.
    pub fn wait_after(&self, attempts: u32) -> Duration {
        let ix = (attempts.max(1) as usize - 1).min(self.retry.len().saturating_sub(1));
        self.retry.get(ix).copied().unwrap_or(Duration::from_secs(900))
    }
}

/// Unix time in milliseconds: what `outbox.next_try_at` holds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// What happens to a message after a failed try.
pub(crate) fn after_failure(e: &EngineError) -> (OutboxState, Kept) {
    if e.needs_sign_in() {
        (OutboxState::SignIn, Kept::Stopped)
    } else if matches!(e, EngineError::Invalid(_) | EngineError::SendUncertain(_)) {
        (OutboxState::Stopped, Kept::Stopped)
    } else {
        (OutboxState::Waiting, Kept::WillRetry)
    }
}

impl Engine {
    /// A message sent as another address must use one the user set up for this account.
    pub(crate) fn check_sender(&self, account: AccountId, draft: &OutgoingDraft) -> Result<(), crate::EngineError> {
        let Some(from) = &draft.from else { return Ok(()) };
        let known = self.cfg.store.aliases(account)?;
        if known.iter().any(|a| a.email.eq_ignore_ascii_case(from.email.trim())) {
            Ok(())
        } else {
            Err(crate::EngineError::Invalid(
                "That sender address is not one of this account's addresses. Add it in the account's settings.".into(),
            ))
        }
    }

    /// Runs as long as the engine: sends what is due, then sleeps until the
    /// next message is due or somebody calls.
    pub(crate) async fn run_outbox(self: Arc<Self>, delivered: async_channel::Sender<OutboxId>) {
        let store = &self.cfg.store;
        match store.outbox_interrupted() {
            Ok(0) => {}
            Ok(n) => {
                warn!(messages = n, "the program was closed while sending; these wait for the user");
                let _ = self.events.send(Event::OutboxChanged).await;
            }
            Err(e) => error!(error = %e, "could not read the outbox"),
        }
        loop {
            let due = match store.outbox_due(now_ms()).and_then(|due| {
                store.outbox_persist_undo_delays()?;
                Ok(due)
            }) {
                Ok(items) => items,
                Err(e) => {
                    error!(error = %e, "could not read the outbox");
                    tokio::select! {
                        _ = self.outbox_wake.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                    }
                    continue;
                }
            };
            for item in due {
                let _busy = self.outbox_busy.lock().await;
                // Closing starts no new send, however much time is left. A send gives no
                // sign of whether the server has the mail yet, so one that is cut off can
                // only be told "it may have gone out". Not started, it stays safely queued.
                if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                self.send_from_outbox(item, &delivered).await;
            }
            self.save_waiting_copies().await;
            let next = [store.outbox_next_due(), store.sent_copy_next_due()].into_iter().filter_map(|n| n.ok()?).min();
            let wait = match next {
                Some(at) => Duration::from_millis((at - now_ms()).clamp(20, 3_600_000) as u64),
                None => Duration::from_secs(3600),
            };
            tokio::select! {
                _ = self.outbox_wake.notified() => {}
                _ = tokio::time::sleep(wait) => {}
            }
        }
    }

    async fn send_from_outbox(self: &Arc<Self>, item: OutboxItem, delivered: &async_channel::Sender<OutboxId>) {
        let (id, account) = (item.id, item.account);
        let store = &self.cfg.store;
        match store.outbox_claim(id) {
            Ok(true) => {}
            // Deleted or taken back to change it since the list was read.
            Ok(false) => return,
            Err(e) => return error!(error = %e, "could not read the outbox"),
        }
        let _ = self.events.send(Event::OutboxChanged).await;
        debug!(%account, outbox = id.0, attempt = item.attempts + 1, "sending from the outbox");
        // Mail that waited (sent for later, or for Undo) is checked again: the address
        // it goes out from may have been taken off the account in the meantime.
        // Out of the outbox as soon as the server has it. The copy in Sent can take a while
        // (it waits for a free connection); closing the app meanwhile must not leave a
        // mail that went out looking unsent, to be sent a second time.
        let reply = item.draft.calendar.as_ref().is_some_and(|part| part.method == "REPLY");
        let mut recorded = false;
        let gone_out = |copy: Option<&[u8]>| match store.outbox_sent_keeping(id, copy).or_else(|e| {
            // No room for the copy must not leave a mail that went out looking unsent.
            warn!(error = %e, "could not write down the copy for Sent");
            store.outbox_sent(id).map(|()| None)
        }) {
            Ok(waiting) => {
                recorded = true;
                waiting
            }
            Err(e) => {
                error!(error = %e, "sent, but the message could not be taken out of the outbox");
                None
            }
        };
        let sent = async {
            self.check_sender(account, &item.draft)?;
            let expected = item.draft.minimum_attachments();
            let parts = store.outbox_attachments(id)?.filter(|a| a.len() >= expected).ok_or_else(|| {
                EngineError::Invalid("Missing attachment copies. Choose Change and check the attachments.".into())
            })?;
            self.pool.send_prepared(account, item.draft, parts, gone_out).await
        }
        .await;
        match sent {
            Ok(report) => {
                info!(%account, outbox = id.0, "message left the outbox");
                let _ = self
                    .events
                    .send(Event::MessageSent {
                        account,
                        saved_copy: report.saved_copy,
                        copy_failed: report.copy_failed,
                    })
                    .await;
                if reply {
                    if recorded {
                        // Only the durable, confirmed answer can now be claimed for CalDAV.
                        let _ = delivered.try_send(id);
                    } else {
                        let failure = Event::InviteAnswerNotWritten {
                            error: "Could not record delivery. Check Sent before retrying.".into(),
                            needs_sign_in: false,
                        };
                        let _ = self.events.send(failure).await;
                    }
                }
                if report.saved_copy {
                    let sent = self.folder_with_role(account, FolderRole::Sent);
                    self.clone().spawn_refresh(account, sent.into_iter().collect());
                }
            }
            Err(e) => {
                let (state, kept) = after_failure(&e);
                let wait = self.cfg.outbox.wait_after(item.attempts + 1);
                warn!(%account, outbox = id.0, error = %e, ?state, retry_in = ?wait, "send failed");
                let next = now_ms() + wait.as_millis() as i64;
                if let Err(e) = store.outbox_failed(id, state, &e.to_string(), next) {
                    error!(error = %e, "could not update the outbox");
                }
                let _ = self.events.send(Event::SendFailed { account, error: e.to_string(), kept }).await;
            }
        }
    }

    /// Copies of sent mail that did not get into Sent: closed or locked meanwhile, or the
    /// server said no or could not be reached.
    async fn save_waiting_copies(self: &Arc<Self>) {
        let store = &self.cfg.store;
        let due = match store.sent_copies_due(now_ms()) {
            Ok(due) => due,
            Err(e) => return error!(error = %e, "could not read the copies waiting for Sent"),
        };
        for id in due {
            let _busy = self.outbox_busy.lock().await;
            if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let copy = match store.sent_copy(id) {
                Ok(Some(copy)) => copy,
                Ok(None) => continue,
                Err(e) => {
                    error!(error = %e, "could not read a copy waiting for Sent");
                    continue;
                }
            };
            let account = copy.account;
            let noted = match self.pool.save_sent_copy(&copy).await {
                Ok(()) => {
                    info!(%account, "the copy of a sent mail is in Sent now");
                    let sent = self.folder_with_role(account, FolderRole::Sent);
                    self.clone().spawn_refresh(account, sent.into_iter().collect());
                    store.sent_copy_done(id)
                }
                Err(e) if no_copy_ever(&e, now_ms() / 1000 - copy.created_at) => {
                    warn!(%account, error = %e, "giving up on the copy in Sent");
                    store.sent_copy_done(id)
                }
                Err(e) => {
                    let (refused, wait) = after_failed_copy(&e, copy.refused);
                    warn!(%account, error = %e, retry_in = ?wait, "could not save a copy in Sent");
                    store.sent_copy_failed(id, refused, now_ms() + wait.as_millis() as i64)
                }
            };
            if let Err(e) = noted {
                error!(error = %e, "could not update a copy waiting for Sent");
                return;
            }
        }
    }

    /// The account's server answered (or was signed in to again): send its waiting mail now.
    pub(crate) fn hurry_outbox(&self, account: rustle_domain::AccountId, signed_in: bool) {
        let store = &self.cfg.store;
        let waiting =
            store.outbox_hurry(account, signed_in).and_then(|mail| Ok(mail + store.sent_copies_hurry(account)?));
        match waiting {
            Ok(0) => {}
            Ok(n) => {
                debug!(%account, messages = n, "outbox woken");
                self.outbox_wake.notify_one();
            }
            Err(e) => error!(error = %e, "could not read the outbox"),
        }
    }
}

/// The server answered and said no, rather than not being reached.
fn said_no(e: &EngineError) -> bool {
    matches!(e, EngineError::Server(_) | EngineError::NotUnderstood(_) | EngineError::Invalid(_))
}

/// After a copy did not get into Sent: did the server refuse it, and how long to wait.
/// Every refusal waits longer, as each try sends the whole mail again.
pub(crate) fn after_failed_copy(e: &EngineError, refused_before: u32) -> (bool, Duration) {
    if !said_no(e) {
        return (false, Duration::from_secs(900));
    }
    let secs = [30, 300, 1_800, 7_200, 21_600];
    (true, Duration::from_secs(secs[(refused_before as usize).min(secs.len() - 1)]))
}

/// A copy the server keeps saying no to is let go after a week. One that could not be
/// delivered to the server at all is kept.
fn no_copy_ever(e: &EngineError, age_secs: i64) -> bool {
    said_no(e) && age_secs > 7 * 86_400
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_only_given_up_after_a_week_of_refusals() {
        let week = 7 * 86_400;
        let no = EngineError::Server("over quota".into());
        assert!(!no_copy_ever(&no, week - 60));
        assert!(no_copy_ever(&no, week + 60));
        assert!(!no_copy_ever(&EngineError::Lost("gone".into()), 10 * week));
        assert!(!no_copy_ever(&EngineError::Auth("535".into()), 10 * week));
        assert_eq!(after_failed_copy(&no, 0), (true, Duration::from_secs(30)));
        assert_eq!(after_failed_copy(&no, 20), (true, Duration::from_secs(21_600)));
        assert_eq!(after_failed_copy(&EngineError::Lost("gone".into()), 20), (false, Duration::from_secs(900)));
    }

    #[test]
    fn the_pause_between_tries_grows_and_then_stays() {
        let o = OutboxOptions::default();
        let secs: Vec<u64> = (1..=8).map(|n| o.wait_after(n).as_secs()).collect();
        assert_eq!(secs, [30, 60, 120, 300, 900, 900, 900, 900]);
        assert_eq!(OutboxOptions { retry: vec![], ..o }.wait_after(1).as_secs(), 900);
    }

    #[test]
    fn only_trouble_reaching_the_server_is_tried_again() {
        use rustle_domain::OutboxState::*;
        assert_eq!(after_failure(&EngineError::Server("timed out".into())), (Waiting, Kept::WillRetry));
        assert_eq!(after_failure(&EngineError::SendUncertain("reply lost".into())), (Stopped, Kept::Stopped));
        assert_eq!(after_failure(&EngineError::Invalid("bad address".into())), (Stopped, Kept::Stopped));
        assert_eq!(after_failure(&EngineError::Auth("535".into())), (SignIn, Kept::Stopped));
    }
}
