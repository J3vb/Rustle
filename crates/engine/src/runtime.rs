//! Runs the engine on its own thread with its own Tokio runtime, so the UI
//! thread never blocks on the network.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use futures::FutureExt;
use rustle_accounts::{Authorizer, CredentialSource, SecretStore};
use rustle_domain::{AccountId, FolderId, FolderRole};
use rustle_storage::Store;
use tracing::{debug, error, info, warn};

mod account_setup;
mod after;
mod ahead;

use crate::actions::SessionPool;
use crate::backend::MailBackend;
use crate::setup::{AccountSetup, SetupAttempt};
use crate::sync::{SyncOptions, sync_account_kept};

mod calendars;
mod closing;
mod messages;
mod phone;

pub use messages::{Command, Event, Kept, Skipped};
pub use phone::{PhonePick, PhoneStep};

/// Pictures from the web in mail are kept this long, then downloaded again when needed.
const WEB_IMAGE_KEEP_DAYS: i64 = 30;

pub struct EngineConfig {
    pub store: Store,
    pub backend: Arc<dyn MailBackend>,
    pub credentials: Arc<dyn CredentialSource>,
    pub secrets: Arc<dyn SecretStore>,
    pub authorizer: Arc<dyn Authorizer>,
    /// Sync every account on this interval. `None` means only on request.
    pub sync_interval: Option<Duration>,
    pub sync_options: SyncOptions,
    /// Look for new Rustle versions. `None` turns auto-update off (tests, demo, dev builds).
    pub updates: Option<crate::update::UpdateConfig>,
    /// Keep a connection open on each Inbox so new mail arrives by itself. `None`: only timed syncs.
    pub watch: Option<crate::watch::WatchOptions>,
    /// How long the outbox waits between tries.
    pub outbox: crate::outbox::OutboxOptions,
}

/// Count time in the command queue as well as time spent checking attachments.
type Submitted = (Command, Option<SetupAttempt>, Instant);

pub struct EngineHandle {
    commands: Sender<Submitted>,
    pub events: Receiver<Event>,
    thread: Option<JoinHandle<()>>,
}

impl EngineHandle {
    pub fn send(&self, cmd: Command) {
        self.offer(cmd);
    }

    /// Like [`Self::send`], and says if the engine took the command. `false`: it was
    /// dropped (the engine stopped or is swamped).
    pub fn offer(&self, cmd: Command) -> bool {
        self.offer_with_attempt(cmd, None)
    }

    /// The account form keeps its copy of the attempt to cancel and identify the response.
    pub fn offer_with_attempt(&self, cmd: Command, attempt: Option<SetupAttempt>) -> bool {
        let taken = self.commands.try_send((cmd, attempt, Instant::now())).is_ok();
        if !taken {
            warn!("engine is not running; command dropped");
        }
        taken
    }

    /// Stop the engine and wait for it to finish.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let _ = self.commands.try_send((Command::Shutdown, None, Instant::now()));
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

/// A look at a folder that lost its connection is tried again after this long.
const REFRESH_AGAIN_AFTER: Duration = Duration::from_secs(2);

pub struct Engine {
    pub(crate) cfg: EngineConfig,
    running: Mutex<HashSet<AccountId>>,
    /// Accounts that need a sync that starts after now (one running may have started too early).
    sync_again: Mutex<HashSet<AccountId>>,
    pub(crate) events: Sender<Event>,
    pub(crate) pool: Arc<SessionPool>,
    /// Wakes the outbox worker, see [`crate::outbox`].
    pub(crate) outbox_wake: tokio::sync::Notify,
    /// Wakes the worker of [`ahead`]: there may be new mail to download.
    pub(crate) ahead_wake: Arc<tokio::sync::Notify>,
    /// Held while a message is being sent, so closing the program can wait for it.
    pub(crate) outbox_busy: tokio::sync::Mutex<()>,
    /// Read-held while a move or delete is at the mail server, so closing the program can
    /// wait for it: cut off, the mail is gone here and comes back at the next sync.
    relocating: Arc<tokio::sync::RwLock<()>>,
    /// The engine is closing: the outbox starts nothing new.
    pub(crate) stopping: std::sync::atomic::AtomicBool,
    /// When each Outlook account's calendars were last read in full, see [`calendars::outlook_calendar_due`].
    outlook_calendar_at: Mutex<HashMap<AccountId, std::time::Instant>>,
    /// One inbox watch per account, see [`crate::watch`].
    watchers: Mutex<HashMap<AccountId, tokio::task::JoinHandle<()>>>,
    /// Folders waiting for a look after a delete, move or send. A folder that waits already
    /// is not queued again: ten quick deletes are one look at Trash, not ten.
    refresh_waiting: Mutex<HashSet<(AccountId, FolderId)>>,
    /// One look at a time per account, so a connection stays free for what the user clicks.
    refresh_turn: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// Counts sign-in attempts. A browser sign-in can wait five minutes; when
    /// the user has started a newer attempt, the old one's failure is not news.
    setup_attempt: std::sync::atomic::AtomicU64,
    /// Background tasks whose progress need not delay shutdown (reading, syncs, setup, updates).
    /// Closing aborts and drains them so no task retains a database handle past shutdown.
    pub(super) reading: Mutex<tokio::task::JoinSet<()>>,
    /// Look for a newer Rustle by itself every day (Settings › About).
    update_check_on: Arc<std::sync::atomic::AtomicBool>,
    /// Per-account mutex serializing calendar sync and calendar writes (Save/Delete/InviteAnswer).
    pub(super) calendar_locks: Mutex<HashMap<AccountId, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes `AccountSetup::sign_in` commit against `RemoveAccount` so secrets never orphan.
    setup_lock: Arc<tokio::sync::Mutex<()>>,
    /// Accounts on their way to a phone, see [`phone`].
    phone: Mutex<Option<phone::PhoneMove>>,
}

/// The answer to an update check or download in a build without updates (debug, not Windows).
pub const UPDATES_OFF: &str = "updates are off in this build";

impl Engine {
    pub fn start(cfg: EngineConfig) -> EngineHandle {
        let (cmd_tx, cmd_rx) = async_channel::unbounded();
        let (ev_tx, ev_rx) = async_channel::unbounded();
        // Before the windows read the drafts: mail that was sent as Rustle closed left its draft.
        if let Err(e) = cfg.store.drop_sent_drafts() {
            warn!(error = %e, "could not remove the drafts of sent mail");
        }
        // Also before the windows: none has a forward open yet.
        if let Err(e) = cfg.store.release_unused_forward_sources() {
            warn!(error = %e, "could not remove the copies kept for closed forwards");
        }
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
                let pool = Arc::new(
                    SessionPool::new(cfg.store.clone(), cfg.backend.clone(), cfg.credentials.clone())
                        .with_leaving(cfg.sync_options.leaving.clone()),
                );
                let cfg_check_by_itself = cfg.updates.as_ref().is_some_and(|u| u.check_by_itself);
                let engine = Arc::new(Engine {
                    cfg,
                    running: Mutex::new(HashSet::new()),
                    sync_again: Mutex::new(HashSet::new()),
                    events: ev_tx,
                    pool,
                    outbox_wake: tokio::sync::Notify::new(),
                    ahead_wake: Default::default(),
                    outbox_busy: tokio::sync::Mutex::new(()),
                    relocating: Arc::new(tokio::sync::RwLock::new(())),
                    stopping: std::sync::atomic::AtomicBool::new(false),
                    outlook_calendar_at: Mutex::new(HashMap::new()),
                    watchers: Mutex::new(HashMap::new()),
                    refresh_waiting: Mutex::new(HashSet::new()),
                    refresh_turn: Mutex::new(HashMap::new()),
                    setup_attempt: std::sync::atomic::AtomicU64::new(0),
                    update_check_on: Arc::new(std::sync::atomic::AtomicBool::new(cfg_check_by_itself)),
                    reading: Mutex::new(tokio::task::JoinSet::new()),
                    calendar_locks: Mutex::new(HashMap::new()),
                    setup_lock: Arc::new(tokio::sync::Mutex::new(())),
                    phone: Mutex::new(None),
                });
                rt.block_on(engine.run(cmd_rx));
                rt.shutdown_timeout(Duration::from_secs(5));
                info!("engine stopped");
            })
            .expect("spawn engine thread");
        EngineHandle { commands: cmd_tx, events: ev_rx, thread: Some(thread) }
    }

    pub(crate) fn spawn_reading<F>(&self, fut: F)
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut set = self.reading.lock().unwrap_or_else(PoisonError::into_inner);
        while set.try_join_next().is_some() {}
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        set.spawn(fut);
    }

    #[expect(clippy::too_many_lines, reason = "one match over every command; each arm is short")]
    async fn run(self: Arc<Self>, commands: Receiver<Submitted>) {
        info!(interval = ?self.cfg.sync_interval, "engine started");
        if let Err(e) = self.cfg.store.clear_pending_moves() {
            warn!(error = %e, "could not recover moves interrupted by shutdown");
        }
        let indexing = self.start_indexing();
        self.start_fetching_ahead();
        // Keep release answers in order. A slow daily check must not reinstate
        // an offer that a later check or download found had been withdrawn.
        let update_work = Arc::new(tokio::sync::Mutex::new(()));
        let downloads = Arc::new(Mutex::new(HashSet::new()));
        if let Some(updates) = self.cfg.updates.clone() {
            let events = self.events.clone();
            let on = self.update_check_on.clone();
            let work = update_work.clone();
            self.spawn_reading(async move {
                loop {
                    if on.load(std::sync::atomic::Ordering::SeqCst) {
                        let _work = work.lock().await;
                        let _ = events.send(crate::update::check(&crate::update::WebGet, &updates).await).await;
                    }
                    tokio::time::sleep(updates.interval).await;
                }
            });
        }
        // Recover accepted replies before starting SMTP. A shutdown between the
        // Outbox transaction and the notification below cannot lose the write.
        let (delivered, replies) = async_channel::unbounded();
        match self.cfg.store.delivered_calendar_replies() {
            Ok(ids) => {
                for id in ids {
                    let _ = delivered.try_send(id);
                }
            }
            Err(e) => warn!(error = %e, "could not recover delivered calendar replies"),
        }
        let outbox = tokio::spawn(self.clone().run_outbox(delivered));
        // The app asks for a sync at startup itself, so the first tick waits a full period.
        let timer = |every: Duration| {
            let mut t = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            t
        };
        let mut ticker = self.cfg.sync_interval.map(timer);
        // Changes the user asked for: closing lets them finish (see runtime/closing.rs).
        let mut busy = tokio::task::JoinSet::new();
        loop {
            while busy.try_join_next().is_some() {}
            let mut scheduled = false;
            let (cmd, form, submitted) = tokio::select! {
                Ok(id) = replies.recv() => {
                    busy.spawn(self.clone().write_invite_answer(id));
                    continue;
                }
                _ = async { if let Some(t) = &mut ticker { t.tick().await; } }, if ticker.is_some() => {
                    scheduled = true;
                    (Command::SyncAll, None, Instant::now())
                },
                c = commands.recv() => c.unwrap_or_else(|_| (Command::Shutdown, None, Instant::now())),
            };
            debug!(cmd = %cmd.summary(), "engine command");
            let permanent = matches!(cmd, Command::Expunge(_) | Command::ExpungeFolder(_));
            match cmd {
                Command::Shutdown => {
                    self.close(busy, outbox, indexing).await;
                    break;
                }
                Command::SyncAll => match self.cfg.store.list_accounts() {
                    Ok(accounts) => {
                        for a in accounts {
                            if scheduled {
                                self.clone().spawn_sync(a.id);
                            } else {
                                self.clone().sync_after_now(a.id);
                            }
                        }
                    }
                    Err(e) => error!(error = %e, "could not list accounts"),
                },
                Command::SyncAccount(id) => {
                    // Asked for by the user: Outlook calendars are read too, however recent.
                    self.outlook_calendar_at.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
                    self.clone().sync_after_now(id)
                }
                Command::SetSyncInterval(every) => {
                    info!(interval = ?every, "sync interval changed");
                    ticker = every.filter(|d| !d.is_zero()).map(timer);
                }
                Command::CheckUpdate => {
                    let me = self.clone();
                    let work = update_work.clone();
                    self.spawn_reading(async move {
                        let _work = work.lock().await;
                        let ev = match &me.cfg.updates {
                            None => Event::UpdateCheckFailed { error: UPDATES_OFF.into() },
                            Some(cfg) => crate::update::check(&crate::update::WebGet, cfg).await,
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::SetUpdateCheck(on) => {
                    info!(on, "daily update check switched");
                    self.update_check_on.store(on, std::sync::atomic::Ordering::SeqCst);
                }
                Command::DownloadUpdate(version) => {
                    // Duplicate clicks coalesce, but a newly offered version gets its own request.
                    if !downloads.lock().unwrap_or_else(PoisonError::into_inner).insert(version.clone()) {
                        debug!("update download already in progress; skipped duplicate request");
                        continue;
                    }
                    let me = self.clone();
                    let work = update_work.clone();
                    let slot = DownloadSlot { downloads: downloads.clone(), version };
                    self.spawn_reading(async move {
                        let _work = work.lock().await;
                        let ev = match &me.cfg.updates {
                            None => Event::UpdateFailed { version: slot.version.clone(), error: UPDATES_OFF.into() },
                            Some(cfg) => crate::update::download(&crate::update::WebGet, cfg, &slot.version).await,
                        };
                        drop(slot);
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::AddAccount { .. } | Command::SignIn { .. } | Command::UseGoogle(_) => {
                    self.spawn_setup(cmd, form);
                }
                Command::ShowPhoneCode { request } => self.show_phone_code(request),
                Command::ConfirmPhone { request, pick } => self.confirm_phone(request, *pick),
                Command::CancelPhone { request } => self.cancel_phone(request),
                Command::RemoveAccount(account) => {
                    self.stop_watching(account);
                    let sessions = self.pool.evict(account).await;
                    self.outlook_calendar_at.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
                    self.calendar_locks.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
                    let ev = {
                        let _setup_guard = self.setup_lock.lock().await;
                        match self.setup().remove(account) {
                            Ok(()) => Event::AccountRemoved { account },
                            Err(e) => Event::AccountSetupFailed { account: Some(account), error: e.to_string() },
                        }
                    };
                    // Stop any watcher started by an in-flight sync right before `remove` deleted the account.
                    self.stop_watching(account);
                    if !sessions.is_empty() {
                        self.spawn_reading(async move {
                            for session in sessions {
                                let _ = tokio::time::timeout(Duration::from_secs(5), session.logout()).await;
                            }
                        });
                    }
                    self.setup_result(form, ev).await;
                }
                Command::Send { account, mut draft, source } => {
                    let me = self.clone();
                    busy.spawn(async move {
                        let queued = match me.check_sender(account, &draft) {
                            Err(e) => Err(e),
                            Ok(()) => me.pool.prepare_outgoing(account, &draft).await,
                        };
                        let queued = match queued {
                            Ok(attachments) => {
                                if draft.message_id.is_none() {
                                    let sender_email = draft
                                        .from
                                        .as_ref()
                                        .map(|a| a.email.trim())
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .or_else(|| me.cfg.store.get_account(account).ok().map(|a| a.config.email))
                                        .unwrap_or_else(|| "x@rustle.invalid".into());
                                    draft.message_id = Some(rustle_protocol::smtp::message_id_for(&sender_email));
                                }
                                // Only an immediate send gets this time back. An explicit schedule stays fixed.
                                if draft.undo_delay
                                    && let Some(until) = &mut draft.send_at
                                {
                                    let ms = i64::try_from(submitted.elapsed().as_millis()).unwrap_or(i64::MAX);
                                    *until = until.saturating_add(ms);
                                }
                                me.pool.add_original(&mut draft, &attachments);
                                me.cfg
                                    .store
                                    .outbox_add_with_attachments(account, &draft, source.as_deref(), &attachments)
                                    .map_err(Into::into)
                            }
                            Err(e) => Err(e),
                        };
                        match queued {
                            Ok(id) => {
                                let _ = me.events.send(Event::SendQueued { account, id }).await;
                                me.outbox_wake.notify_one();
                            }
                            Err(e) => {
                                let e: crate::EngineError = e;
                                warn!(%account, error = %e.for_log(), "message not accepted for sending");
                                let ev = Event::SendFailed { account, error: e.to_string(), kept: Kept::No };
                                let _ = me.events.send(ev).await;
                            }
                        }
                    });
                }
                Command::SendOutbox => self.outbox_wake.notify_one(),
                Command::SaveDraftOnServer { account, draft, token } => {
                    self.clone().change_server_draft(account, token, Some(*draft), &mut busy).await
                }
                Command::DeleteDraftOnServer { account, token } => {
                    self.clone().change_server_draft(account, token, None, &mut busy).await
                }
                Command::Move { messages, to } => {
                    let account = self.cfg.store.folder(to).map(|f| f.account_id).ok();
                    let me = self.clone();
                    let moving = self.relocating.clone().read_owned().await;
                    busy.spawn(async move {
                        let result = me.pool.move_messages(&messages, to).await;
                        drop(moving);
                        me.after_relocate(account, messages, vec![to], result).await;
                    });
                }
                Command::Delete(messages) | Command::Expunge(messages) => {
                    let mut by_account: Vec<(Option<AccountId>, Vec<rustle_domain::MessageId>, Vec<FolderId>)> =
                        Vec::new();
                    for id in &messages {
                        let loc = self.cfg.store.message_location(*id).ok();
                        let account = loc.as_ref().map(|l| l.account);
                        match by_account.iter_mut().find(|(a, _, _)| *a == account) {
                            Some((_, ids, landed)) => {
                                ids.push(*id);
                                if landed.is_empty()
                                    && let Some(a) = account
                                    && let Some(trash) = self.folder_with_role(a, FolderRole::Trash)
                                    && loc.as_ref().is_none_or(|l| l.folder != trash)
                                {
                                    landed.push(trash);
                                }
                            }
                            None => {
                                let trash = account
                                    .and_then(|a| self.folder_with_role(a, FolderRole::Trash))
                                    .filter(|t| loc.as_ref().is_none_or(|l| l.folder != *t));
                                by_account.push((account, vec![*id], trash.into_iter().collect()));
                            }
                        }
                    }
                    let me = self.clone();
                    let moving = self.relocating.clone().read_owned().await;
                    busy.spawn(async move {
                        if by_account.is_empty() {
                            let result = me.pool.delete_confirmed(&messages, permanent).await;
                            drop(moving);
                            me.after_relocate(None, messages, Vec::new(), result).await;
                            return;
                        }
                        if by_account.len() == 1 {
                            let (account, group, landed) = by_account.remove(0);
                            let result = me.pool.delete_confirmed(&group, permanent).await;
                            drop(moving);
                            me.after_relocate(account, group, landed, result).await;
                            return;
                        }
                        let mut outcomes = Vec::with_capacity(by_account.len());
                        for (account, group, landed) in by_account {
                            let result = me.pool.delete_confirmed(&group, permanent).await;
                            outcomes.push((account, group, landed, result));
                        }
                        drop(moving);
                        for (account, group, landed, result) in outcomes {
                            me.clone().after_relocate(account, group, landed, result).await;
                        }
                    });
                }
                Command::SaveEvent(draft) => {
                    let me = self.clone();
                    busy.spawn(async move {
                        let cfg = &me.cfg;
                        let cal_lock =
                            cfg.store.calendar(draft.calendar).ok().flatten().map(|c| me.calendar_lock(c.account_id));
                        let result = {
                            let _guard = match &cal_lock {
                                Some(lock) => Some(lock.lock().await),
                                None => None,
                            };
                            crate::calendar::save_event(
                                &cfg.store,
                                cfg.backend.as_ref(),
                                cfg.credentials.as_ref(),
                                &draft,
                            )
                            .await
                        };
                        me.after_event_write(result, false, draft.request).await;
                    });
                }
                Command::DeleteEvent { calendar, target, series, request } => {
                    let me = self.clone();
                    busy.spawn(async move {
                        let cfg = &me.cfg;
                        let cal_lock =
                            cfg.store.calendar(calendar).ok().flatten().map(|c| me.calendar_lock(c.account_id));
                        let result = {
                            let _guard = match &cal_lock {
                                Some(lock) => Some(lock.lock().await),
                                None => None,
                            };
                            crate::calendar::delete_event(
                                &cfg.store,
                                cfg.backend.as_ref(),
                                cfg.credentials.as_ref(),
                                calendar,
                                &target,
                                series,
                            )
                            .await
                        };
                        me.after_event_write(result, true, request).await;
                    });
                }
                Command::WriteInviteAnswer { account, invite, answer, draft } => {
                    self.queue_invite_answer(account, invite, answer, *draft).await;
                }
                Command::SubscribeCalendar { account, url, request } => {
                    _ = busy.spawn(self.clone().subscribe_web_calendar(account, url, request))
                }
                Command::RemoveWebCalendar(calendar) => self.remove_web_calendar(calendar).await,
                Command::RunRules(folder) => _ = busy.spawn(self.clone().run_rules(folder)),
                Command::Unsubscribe { message, url } => self.spawn_unsubscribe(message, url),
                Command::FetchImages { message, urls } => {
                    let me = self.clone();
                    self.spawn_reading(async move {
                        crate::images::fetch_all(&me.cfg.store, me.cfg.backend.as_ref(), &urls).await;
                        let _ = me.events.send(Event::ImagesReady { message }).await;
                    });
                }
                Command::LoadOlder(folder) => {
                    let me = self.clone();
                    self.spawn_reading(async move {
                        let cfg = &me.cfg;
                        let result = match cfg.store.folder(folder).and_then(|f| cfg.store.get_account(f.account_id)) {
                            Ok(acc) => {
                                crate::sync::load_older(
                                    &cfg.store,
                                    cfg.backend.as_ref(),
                                    cfg.credentials.as_ref(),
                                    &acc,
                                    folder,
                                    &cfg.sync_options,
                                )
                                .await
                            }
                            Err(e) => Err(e.into()),
                        };
                        let ev = match result {
                            Ok(r) => {
                                me.ahead_wake.notify_one();
                                Event::OlderLoaded { folder, loaded: r.loaded, remaining: r.remaining }
                            }
                            Err(e) => {
                                warn!(%folder, error = %e, "loading older mail failed");
                                Event::OlderFailed { folder, error: e.to_string() }
                            }
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::FetchBody(message) => {
                    let me = self.clone();
                    self.spawn_reading(async move {
                        let ev = match me.pool.fetch_body(message).await {
                            Ok(()) => Event::BodyReady { message },
                            Err(e) => {
                                warn!(message_id = message.0, error = %e, "body fetch failed");
                                Event::BodyFailed { message, error: e.to_string() }
                            }
                        };
                        let _ = me.events.send(ev).await;
                    });
                }
                Command::SetFlagsMany { messages, change } => {
                    let (me, started) = (self.clone(), self.pool.start_flags_many(&messages, change));
                    busy.spawn(async move {
                        let report = me.pool.send_flags_many(started).await;
                        let error = report.error.map(|e| e.to_string());
                        let _ = me.events.send(Event::FlagsChanged { changed: report.changed, error }).await;
                    });
                }
                Command::MarkFolderRead(folder) => {
                    let (me, started) = (self.clone(), self.pool.start_mark_folder_read(folder));
                    busy.spawn(async move {
                        let report = me.pool.send_flags_many(started).await;
                        let error = report.error.map(|e| e.to_string());
                        let _ = me.events.send(Event::FlagsChanged { changed: report.changed, error }).await;
                    });
                }
                Command::EmptyFolder(shown) => {
                    let folder = shown.id;
                    let account = self.cfg.store.folder(folder).map(|f| f.account_id).ok();
                    let me = self.clone();
                    busy.spawn(async move {
                        match me.pool.empty_folder_as_shown(shown).await {
                            Ok((account, count)) => {
                                let _ = me.events.send(Event::FolderEmptied { account, count }).await;
                            }
                            Err(e) => {
                                warn!(%folder, error = %e, "emptying the folder failed");
                                let _ = me
                                    .events
                                    .send(Event::RelocateFailed { error: e.to_string(), messages: Vec::new() })
                                    .await;
                                // Some batches may have been accepted before the failure.
                                if let Some(account) = account {
                                    me.sync_after_now(account);
                                }
                            }
                        }
                    });
                }
                Command::CreateFolder { account, parent, name } => {
                    let me = self.clone();
                    busy.spawn(async move {
                        let result = me.pool.create_folder(account, parent, &name).await;
                        me.after_folder_edit(None, result.map(|edit| (account, edit, None))).await;
                    });
                }
                Command::RenameFolder { folder: shown, name } => {
                    let folder = shown.id;
                    let me = self.clone();
                    busy.spawn(async move {
                        let result = me.pool.rename_folder_as_shown(shown, &name).await;
                        me.after_folder_edit(Some(folder), result.map(|(account, edit)| (account, edit, None))).await;
                    });
                }
                Command::DeleteFolder(shown) | Command::ExpungeFolder(shown) => {
                    let folder = shown.id;
                    let me = self.clone();
                    busy.spawn(async move {
                        let account = me.cfg.store.folder(folder).ok().map(|f| f.account_id);
                        let result = me.pool.delete_folder_as_shown(shown, permanent).await;
                        if result.is_err()
                            && let Some(account) = account
                        {
                            me.clone().sync_after_now(account);
                        }
                        me.after_folder_edit(Some(folder), result).await;
                    });
                }
                Command::SetFlags { message, change } => {
                    let (me, started) = (self.clone(), self.pool.start_flags(message, change));
                    busy.spawn(async move {
                        match me.pool.send_flags(started).await {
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

    pub(crate) fn folder_with_role(&self, account: AccountId, role: FolderRole) -> Option<FolderId> {
        self.cfg
            .store
            .list_folders(account)
            .ok()?
            .into_iter()
            .find(|f| f.role == Some(role) && f.selectable)
            .map(|f| f.id)
    }

    /// Sync just these folders in the background, then tell the UI to reload.
    pub(crate) fn spawn_refresh(self: Arc<Self>, account: AccountId, folders: Vec<FolderId>) {
        self.spawn_refresh_try(account, folders, true);
    }

    fn spawn_refresh_try(self: Arc<Self>, account: AccountId, folders: Vec<FolderId>, first_try: bool) {
        // Closing: no new connections to the servers.
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            debug!(%account, "closing; no new sync");
            return;
        }
        // A folder that already waits for its look will show this change too.
        let folders: Vec<FolderId> = {
            let mut waiting = self.refresh_waiting.lock().unwrap_or_else(PoisonError::into_inner);
            folders.into_iter().filter(|f| waiting.insert((account, *f))).collect()
        };
        if folders.is_empty() {
            return;
        }
        let me = self.clone();
        self.spawn_reading(async move {
            if !first_try {
                tokio::time::sleep(REFRESH_AGAIN_AFTER).await;
            }
            let turn =
                me.refresh_turn.lock().unwrap_or_else(PoisonError::into_inner).entry(account).or_default().clone();
            let turn = turn.lock().await;
            // From here on a new change to these folders needs a look of its own.
            {
                let mut waiting = me.refresh_waiting.lock().unwrap_or_else(PoisonError::into_inner);
                for folder in &folders {
                    waiting.remove(&(account, *folder));
                }
            }
            // A single folder that failed is logged where it happened.
            let looked = me.pool.refresh_folders(account, &folders, &me.cfg.sync_options).await;
            drop(turn);
            let _ = me.events.send(Event::FoldersRefreshed { account }).await;
            // Several deletes may count on this one look: the folders that lost their
            // connection are tried once more a little later. Quietly; the next sync shows
            // them anyway.
            let again = match looked {
                // Sync already matched moves back to the Inbox. The remaining arrivals
                // deserve the same rules and notifications as a full sync or IDLE.
                Ok(mut report) => {
                    let mail = me.rules_on_new_mail(account, report.take_arrivals()).await;
                    if !mail.is_empty() {
                        let _ = me.events.send(Event::NewMail { account, mail }).await;
                    }
                    report.lost_folders
                }
                Err(e) if e.connection_lost() => {
                    warn!(%account, error = %e, "folder refresh failed");
                    folders
                }
                Err(e) => {
                    warn!(%account, error = %e, "folder refresh failed, the next sync will show it");
                    Vec::new()
                }
            };
            if first_try && !again.is_empty() {
                debug!(%account, count = again.len(), "trying the look at these folders once more");
                me.spawn_refresh_try(account, again, false);
            }
        });
    }

    /// Start the account's inbox watch unless one is running.
    fn ensure_watching(&self, account: AccountId) {
        let Some(options) = self.cfg.watch.clone() else { return };
        let mut watchers = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        // Closing or removed: no new watch. Checked under the lock: closing and RemoveAccount
        // update state before taking this lock.
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) || self.cfg.store.get_account(account).is_err() {
            return;
        }
        if watchers.get(&account).is_some_and(|w| !w.is_finished()) {
            return;
        }
        let watcher = crate::watch::Watcher {
            store: self.cfg.store.clone(),
            backend: self.cfg.backend.clone(),
            credentials: self.cfg.credentials.clone(),
            sync_options: self.cfg.sync_options.clone(),
            options,
            events: self.events.clone(),
            rules: self.pool.clone(),
            ahead: self.ahead_wake.clone(),
        };
        watchers.insert(account, tokio::spawn(watcher.run(account)));
    }

    fn stop_watching(&self, account: AccountId) {
        if let Some(watch) = self.watchers.lock().unwrap_or_else(PoisonError::into_inner).remove(&account) {
            watch.abort();
            debug!(%account, "inbox watch ended");
        }
    }

    fn next_setup_attempt(&self) -> u64 {
        self.setup_attempt.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }

    fn is_newest_setup_attempt(&self, attempt: u64) -> bool {
        self.setup_attempt.load(std::sync::atomic::Ordering::SeqCst) == attempt
    }

    fn setup(&self) -> AccountSetup<'_> {
        AccountSetup {
            store: &self.cfg.store,
            backend: self.cfg.backend.as_ref(),
            secrets: self.cfg.secrets.as_ref(),
            authorizer: self.cfg.authorizer.as_ref(),
            credentials: self.cfg.credentials.as_ref(),
        }
    }

    /// Close the account's connections and forget what the engine knew about its
    /// last sign-in (after a new sign-in or removal).
    async fn forget_connections(&self, account: AccountId) {
        self.pool.forget(account).await;
        self.outlook_calendar_at.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
    }

    pub(crate) fn spawn_sync(self: Arc<Self>, account: AccountId) {
        // Closing: no new connections to the servers.
        if self.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            debug!(%account, "closing; no new sync");
            return;
        }
        if !self.running.lock().unwrap_or_else(PoisonError::into_inner).insert(account) {
            debug!(%account, "sync already running, skipped");
            return;
        }
        let me = self.clone();
        self.spawn_reading(async move {
            // Frees the account's slot however this task ends, so one bad sync
            // can never block all later syncs of the account.
            let slot = SyncSlot { running: &me.running, account };
            me.sync_again.lock().unwrap_or_else(PoisonError::into_inner).remove(&account);
            let _ = me.events.send(Event::SyncStarted { account }).await;
            let crashed = std::panic::AssertUnwindSafe(me.sync_once(account)).catch_unwind().await.is_err();
            // Free the slot before telling anyone, so "try again" right after the report is not skipped.
            drop(slot);
            if crashed {
                error!(%account, "sync crashed");
                let error = "sync stopped unexpectedly; the log has the details".to_string();
                let _ = me.events.send(Event::SyncFailed { account, error, needs_sign_in: false }).await;
            }
            // After this sync's last word, so the screen never sees the next one end first.
            if me.sync_again.lock().unwrap_or_else(PoisonError::into_inner).contains(&account) {
                me.clone().spawn_sync(account);
            }
        });
    }

    /// One full round for an account: mail, then calendars and contacts.
    async fn sync_once(self: &Arc<Self>, account: AccountId) {
        let mut new_mail = Vec::new();
        let event = match self.cfg.store.get_account(account) {
            Ok(acc) => {
                let mut ticket = self.pool.take_for_sync(account).await;
                let kept = ticket.session.take();
                let (result, session) = sync_account_kept(
                    &self.cfg.store,
                    self.cfg.backend.as_ref(),
                    self.cfg.credentials.as_ref(),
                    &acc,
                    &self.cfg.sync_options,
                    kept,
                )
                .await;
                if let Some(s) = session {
                    self.pool.keep_for_sync(account, ticket, s).await;
                }
                match result {
                    Ok(mut report) => {
                        new_mail = report.take_arrivals();
                        Event::SyncFinished { account, report }
                    }
                    Err(e) => {
                        let needs_sign_in = e.needs_sign_in();
                        error!(%account, error = %e, needs_sign_in, "sync failed");
                        Event::SyncFailed { account, error: e.to_string(), needs_sign_in }
                    }
                }
            }
            Err(e) => Event::SyncFailed { account, error: e.to_string(), needs_sign_in: false },
        };
        // Removed while this ran: its folders went away under the sync. That is no error,
        // and there is nothing left to do for it.
        if matches!(self.cfg.store.get_account(account), Err(rustle_storage::StoreError::NotFound(_))) {
            debug!(%account, "account removed during its sync");
            let _ = self.events.send(Event::SyncFinished { account, report: Default::default() }).await;
            let _ = self.events.send(Event::MailAnnounced { account }).await;
            return;
        }
        let mail_ok = matches!(event, Event::SyncFinished { .. });
        let _ = self.events.send(event).await;
        let new_mail = self.rules_on_new_mail(account, new_mail).await;
        if !new_mail.is_empty() {
            let _ = self.events.send(Event::NewMail { account, mail: new_mail }).await;
        }
        // The server can be reached: mail that waited for a connection goes out now. Before
        // the announcement, so the phone's background check sees it as due and waits for it.
        if mail_ok {
            self.hurry_outbox(account, false);
        }
        let _ = self.events.send(Event::MailAnnounced { account }).await;
        if mail_ok {
            self.ahead_wake.notify_one();
            self.retry_server_drafts(account);
            self.ensure_watching(account);
            if let Err(e) = self.pool.retry_wakes(account).await {
                warn!(%account, error = %e, "snoozed mail still waits to be marked unread");
            }
        }
        // IMAP, CalDAV, web feeds and contacts can fail independently.
        let outlook =
            self.cfg.store.get_account(account).is_ok_and(|a| a.config.provider == rustle_domain::Provider::Microsoft);
        let last = self.outlook_calendar_at.lock().unwrap_or_else(PoisonError::into_inner).get(&account).copied();
        if calendars::outlook_calendar_due(outlook, last, std::time::Instant::now()) {
            if let Some(ev) = self.sync_calendars(account).await {
                if outlook && matches!(ev, Event::CalendarSynced { .. }) {
                    self.outlook_calendar_at
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(account, std::time::Instant::now());
                }
                let _ = self.events.send(ev).await;
            }
        } else {
            debug!(%account, "outlook calendars read recently, skipped");
        }
        if let Some(ev) = self.sync_contacts(account).await {
            let _ = self.events.send(ev).await;
        }
    }
}

/// Marks an account as "sync running" until dropped.
struct SyncSlot<'a> {
    running: &'a Mutex<HashSet<AccountId>>,
    account: AccountId,
}

impl Drop for SyncSlot<'_> {
    fn drop(&mut self) {
        self.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.account);
    }
}

/// Release this version whenever its download completes, fails, or is aborted.
struct DownloadSlot {
    downloads: Arc<Mutex<HashSet<String>>>,
    version: String,
}

impl Drop for DownloadSlot {
    fn drop(&mut self) {
        self.downloads.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.version);
    }
}
