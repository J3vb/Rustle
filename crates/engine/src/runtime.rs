//! Runs the engine on its own thread with its own Tokio runtime, so the UI
//! thread never blocks on the network.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use async_channel::{Receiver, Sender};
use rustle_accounts::CredentialSource;
use rustle_domain::{AccountId, Flags, MessageId};
use rustle_storage::Store;
use tracing::{debug, error, info, warn};

use crate::actions::{FlagChange, SessionPool};
use crate::backend::MailBackend;
use crate::sync::{SyncOptions, SyncReport, sync_account};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    SyncAll,
    SyncAccount(AccountId),
    /// Download a message's full content so it can be shown.
    FetchBody(MessageId),
    SetFlags {
        message: MessageId,
        change: FlagChange,
    },
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    SyncStarted {
        account: AccountId,
    },
    SyncFinished {
        account: AccountId,
        report: SyncReport,
    },
    SyncFailed {
        account: AccountId,
        error: String,
        needs_sign_in: bool,
    },
    BodyReady {
        message: MessageId,
    },
    BodyFailed {
        message: MessageId,
        error: String,
    },
    /// Flags now in effect. Sent after success, and after a failed change was undone.
    FlagsUpdated {
        message: MessageId,
        flags: Flags,
    },
    ActionFailed {
        message: MessageId,
        error: String,
    },
}

pub struct EngineConfig {
    pub store: Store,
    pub backend: Arc<dyn MailBackend>,
    pub credentials: Arc<dyn CredentialSource>,
    /// Sync every account on this interval. `None` means only on request.
    pub sync_interval: Option<Duration>,
    pub sync_options: SyncOptions,
}

pub struct EngineHandle {
    commands: Sender<Command>,
    pub events: Receiver<Event>,
    thread: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn send(&self, cmd: Command) {
        if self.commands.try_send(cmd).is_err() {
            warn!("engine is not running; command dropped");
        }
    }

    /// Stop the engine and wait for it to finish.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.try_send(Command::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct Engine {
    cfg: EngineConfig,
    running: Mutex<HashSet<AccountId>>,
    events: Sender<Event>,
    pool: SessionPool,
}

impl Engine {
    pub fn start(cfg: EngineConfig) -> EngineHandle {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        let thread = std::thread::Builder::new()
            .name("rustle-engine".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .thread_name("rustle-engine-worker")
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        error!(error = %e, "could not start engine runtime");
                        return;
                    }
                };
                let pool = SessionPool::new(cfg.store.clone(), cfg.backend.clone(), cfg.credentials.clone());
                let engine = Arc::new(Engine { cfg, running: Mutex::new(HashSet::new()), events: ev_tx, pool });
                rt.block_on(engine.run(cmd_rx));
                rt.shutdown_timeout(Duration::from_secs(5));
                info!("engine stopped");
            })
            .expect("spawn engine thread");
        EngineHandle { commands: cmd_tx, events: ev_rx, thread: Some(thread) }
    }

    async fn run(self: Arc<Self>, commands: Receiver<Command>) {
        info!(interval = ?self.cfg.sync_interval, "engine started");
        let mut ticker = self.cfg.sync_interval.map(|d| {
            let mut t = tokio::time::interval(d);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            t
        });
        loop {
            let cmd = match &mut ticker {
                Some(t) => tokio::select! {
                    _ = t.tick() => Command::SyncAll,
                    c = commands.recv() => c.unwrap_or(Command::Shutdown),
                },
                None => commands.recv().await.unwrap_or(Command::Shutdown),
            };
            debug!(?cmd, "engine command");
            match cmd {
                Command::Shutdown => {
                    self.pool.close_all().await;
                    break;
                }
                Command::SyncAll => match self.cfg.store.list_accounts() {
                    Ok(accounts) => {
                        for a in accounts {
                            self.clone().spawn_sync(a.id);
                        }
                    }
                    Err(e) => error!(error = %e, "could not list accounts"),
                },
                Command::SyncAccount(id) => self.clone().spawn_sync(id),
                Command::FetchBody(message) => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        let ev = match me.pool.fetch_body(message).await {
                            Ok(()) => Event::BodyReady { message },
                            Err(e) => {
                                warn!(message = message.0, error = %e, "body fetch failed");
                                Event::BodyFailed { message, error: e.to_string() }
                            }
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::SetFlags { message, change } => {
                    let me = self.clone();
                    tokio::spawn(async move {
                        match me.pool.set_flags(message, change).await {
                            Ok(flags) => {
                                let _ = me.events.send(Event::FlagsUpdated { message, flags }).await;
                            }
                            Err(e) => {
                                if let Ok(flags) = me.cfg.store.message_flags(message) {
                                    let _ = me.events.send(Event::FlagsUpdated { message, flags }).await;
                                }
                                let _ = me.events.send(Event::ActionFailed { message, error: e.to_string() }).await;
                            }
                        }
                    });
                }
            }
        }
    }

    fn spawn_sync(self: Arc<Self>, account: AccountId) {
        if !self.running.lock().unwrap().insert(account) {
            debug!(%account, "sync already running, skipped");
            return;
        }
        tokio::spawn(async move {
            let _ = self.events.send(Event::SyncStarted { account }).await;
            let event = match self.cfg.store.get_account(account) {
                Ok(acc) => {
                    match sync_account(
                        &self.cfg.store,
                        self.cfg.backend.as_ref(),
                        self.cfg.credentials.as_ref(),
                        &acc,
                        &self.cfg.sync_options,
                    )
                    .await
                    {
                        Ok(report) => Event::SyncFinished { account, report },
                        Err(e) => {
                            let needs_sign_in = e.is_auth()
                                || matches!(
                                    e,
                                    crate::EngineError::Accounts(rustle_accounts::AccountsError::MissingSecret { .. })
                                );
                            error!(%account, error = %e, needs_sign_in, "sync failed");
                            Event::SyncFailed { account, error: e.to_string(), needs_sign_in }
                        }
                    }
                }
                Err(e) => Event::SyncFailed { account, error: e.to_string(), needs_sign_in: false },
            };
            self.running.lock().unwrap().remove(&account);
            let _ = self.events.send(event).await;
        });
    }
}
