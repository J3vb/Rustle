//! Watches each account's Inbox so new mail shows up within seconds.
//!
//! One extra connection per account stays open on the Inbox and waits there
//! (IMAP IDLE) until the server says something changed. Then only the Inbox is
//! synced, on that same connection. The timed full sync stays as the safety net,
//! and it is the only thing that runs for servers without IDLE.
//!
//! A watch starts after an account's full sync succeeded, so there always is a
//! synced Inbox to watch. A lost connection is retried with growing pauses. A
//! refused login stops the watch; the next successful sync starts it again.

use std::time::Duration;

use async_channel::Sender;
use rustle_accounts::CredentialSource;
use rustle_domain::folder_label;
use rustle_domain::{AccountId, FolderRole};
use rustle_protocol::IdleEnd;
use rustle_storage::Store;
use std::sync::Arc;
use tracing::{Instrument, debug, info, info_span, warn};

use crate::EngineError;
use crate::backend::MailBackend;
use crate::runtime::Event;
use crate::sync::{SyncOptions, sync_folder};

/// How often the rules run again on mail found while their own refresh looked at the Inbox.
const RULE_ROUNDS: usize = 3;

#[derive(Debug, Clone)]
pub struct WatchOptions {
    /// Without news, end the wait after this long and start a fresh one.
    /// Servers drop a wait after about 30 minutes, home routers often sooner.
    pub idle_for: Duration,
    /// Pause before connecting again after the connection was lost. Doubles up to `max_retry`.
    pub retry: Duration,
    pub max_retry: Duration,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            idle_for: Duration::from_secs(9 * 60),
            retry: Duration::from_secs(10),
            max_retry: Duration::from_secs(5 * 60),
        }
    }
}

/// How many refused logins in a row end the watch. The first one can be a stale
/// OAuth token, which the next try replaces.
const MAX_REFUSED_LOGINS: u32 = 2;

enum Stop {
    NoIdle,
    NoInbox,
}

pub(crate) struct Watcher {
    pub store: Store,
    pub backend: Arc<dyn MailBackend>,
    pub credentials: Arc<dyn CredentialSource>,
    pub sync_options: SyncOptions,
    pub options: WatchOptions,
    pub events: Sender<Event>,
    /// The engine's connections, for what the mail rules do to new mail (not the watch's own).
    pub rules: Arc<crate::actions::SessionPool>,
    /// Told about new mail, so it is downloaded ahead of time.
    pub ahead: Arc<tokio::sync::Notify>,
}

impl Watcher {
    /// Runs until the account cannot be watched. For a server without IDLE the task
    /// then stays parked, so the engine does not connect again after every sync just
    /// to find that out. A refused login or a missing Inbox ends the task; the
    /// account's next successful sync starts a new one.
    pub async fn run(self, account: AccountId) {
        let span = info_span!("watch", account = account.0);
        async {
            let mut pause = self.options.retry;
            let mut refused = 0;
            loop {
                match self.watch(account, &mut pause, &mut refused).await {
                    Ok(Stop::NoIdle) => {
                        info!("inbox watch off: the server cannot report new mail by itself (no IDLE)");
                        break;
                    }
                    Ok(Stop::NoInbox) => {
                        info!("inbox watch off: the account has no Inbox yet");
                        return;
                    }
                    Err(EngineError::Store(rustle_storage::StoreError::NotFound(_))) => {
                        info!("inbox watch off: the account was removed");
                        return;
                    }
                    // A missing password or an expired sign-in cannot fix itself; a refused login gets one more try.
                    Err(e) if e.needs_sign_in() && (!e.is_auth() || refused >= MAX_REFUSED_LOGINS) => {
                        info!(error = %e, "inbox watch stopped until the account is signed in again");
                        return;
                    }
                    Err(e) => {
                        warn!(error = %e, retry_in_ms = pause.as_millis() as u64, "inbox watch lost its connection")
                    }
                }
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(self.options.max_retry);
            }
            std::future::pending::<()>().await;
        }
        .instrument(span)
        .await
    }

    /// One connection's life. `Ok` means watching makes no sense for this account right now.
    async fn watch(&self, account: AccountId, pause: &mut Duration, refused: &mut u32) -> Result<Stop, EngineError> {
        let acc = self.store.get_account(account)?;
        let inbox = self.store.list_folders(account)?.into_iter().find(|f| f.role == Some(FolderRole::Inbox));
        let Some(inbox) = inbox.filter(|f| f.selectable) else {
            return Ok(Stop::NoInbox);
        };

        let credentials = self.credentials.credentials(&acc).await?;
        let mut session = match self.backend.connect(&acc, &credentials).await {
            Ok(s) => s,
            Err(e) => {
                if e.is_auth() {
                    *refused += 1;
                    self.credentials.invalidate(account);
                }
                return Err(e);
            }
        };
        *refused = 0;
        if !session.can_idle().await? {
            session.logout().await;
            return Ok(Stop::NoIdle);
        }
        info!(folder = %folder_label(&inbox.path), "watching the inbox");

        loop {
            // Look first, then wait: mail that came in while we were not waiting is not missed.
            let mut report =
                sync_folder(&self.store, session.as_mut(), inbox.id, &inbox.path, &self.sync_options).await?;
            report.collect_arrivals(&self.store, &[inbox.id])?;
            if report.new_messages + report.flag_changes + report.removed_messages > 0 {
                debug!(
                    new = report.new_messages,
                    flags = report.flag_changes,
                    removed = report.removed_messages,
                    "inbox changed"
                );
                let _ = self.events.send(Event::FoldersRefreshed { account }).await;
            }
            if report.new_messages > 0 {
                self.ahead.notify_one();
            }
            let mut left_inbox = false;
            // Mail found in the Inbox again while the rules' folders were looked at goes
            // through the rules too (a few rounds at most; what is left after that only
            // gets its notice).
            let mut pending = report.take_arrivals();
            let mut rounds = 0;
            let mut retry = Vec::new();
            while !pending.is_empty() {
                rounds += 1;
                let new = std::mem::take(&mut pending);
                let (keep, done) = crate::rules::on_arrivals(
                    &self.store,
                    &self.rules,
                    account,
                    new.clone(),
                    &retry,
                    rounds <= RULE_ROUNDS,
                )
                .await;
                retry.clear();
                for &trouble in &done.troubles {
                    let _ = self.events.send(Event::RuleFailed { account, trouble }).await;
                }
                let mut fatal_err: Option<EngineError> = None;
                // On the watch's own connection: no extra login. When rules refreshed another
                // folder, loop back to re-sync the Inbox before IDLE so mail arriving in the
                // meantime is noticed right away.
                for folder in &done.refresh {
                    let path = match self.store.folder(*folder) {
                        Ok(f) => f.path,
                        Err(e) => {
                            warn!(%folder, error = %e, "folder for the rules refresh is gone");
                            continue;
                        }
                    };
                    if *folder != inbox.id {
                        left_inbox = true;
                    }
                    match sync_folder(&self.store, session.as_mut(), *folder, &path, &self.sync_options).await {
                        Ok(mut refreshed) if *folder == inbox.id => {
                            refreshed.collect_arrivals(&self.store, &[inbox.id])?;
                            // A mail whose rule waits for another try is still queued. Only
                            // a new delivery asks for another pass here.
                            pending.extend(refreshed.take_arrivals().into_iter().filter(|m| {
                                !keep.iter().any(|k| k.message == m.message) && !done.waiting.contains(&m.message)
                            }));
                        }
                        Ok(_) => {}
                        Err(e) if e.is_auth() || e.connection_lost() => {
                            warn!(%folder, error = %e, "refresh after the mail rules lost the connection");
                            fatal_err = Some(e);
                            break;
                        }
                        Err(e) => {
                            warn!(%folder, error = %e, "refresh after the mail rules failed");
                        }
                    }
                }
                // A failed move keeps its original row now. If a new delivery already
                // requires another rules pass, include definitively refused moves once more.
                if !pending.is_empty() && rounds < RULE_ROUNDS {
                    retry = done.retry;
                    pending.extend(new.into_iter().filter(|n| retry.contains(&n.message)));
                }
                if done.acted > 0 || !done.refresh.is_empty() {
                    let _ = self.events.send(Event::FoldersRefreshed { account }).await;
                }
                if !keep.is_empty() {
                    let _ = self.events.send(Event::NewMail { account, mail: keep }).await;
                }
                if let Some(e) = fatal_err {
                    return Err(e);
                }
            }
            if left_inbox {
                continue;
            }

            let (back, end) = session.idle(self.options.idle_for).await?;
            *pause = self.options.after_wait(*pause, end);
            session = back;
            debug!(?end, "inbox wait ended");
        }
    }
}

impl WatchOptions {
    fn after_wait(&self, pause: Duration, end: IdleEnd) -> Duration {
        match end {
            // An EXISTS during FETCH asks for another sync, but tells us nothing about IDLE.
            IdleEnd::Pending => pause,
            IdleEnd::Changed | IdleEnd::Quiet => self.retry,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn news_before_idle_preserves_the_backoff_between_refusals() {
        let options = WatchOptions::default();
        let mut pause = options.retry;
        for seconds in [10, 20, 40, 80, 160, 300, 300] {
            pause = options.after_wait(pause, IdleEnd::Pending);
            assert_eq!(pause, Duration::from_secs(seconds));
            pause = (pause * 2).min(options.max_retry);
        }
        assert_eq!(options.after_wait(pause, IdleEnd::Changed), options.retry);
        assert_eq!(options.after_wait(pause, IdleEnd::Quiet), options.retry);
    }
}
