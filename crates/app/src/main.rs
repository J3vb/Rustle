//! Rustle desktop app.
//!
//! `rustle` uses your real accounts. `rustle --demo` starts with a fake
//! in-memory mailbox, so the UI can be tried without any account.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod about;
mod account_colour;
mod account_form;
mod attachments;
mod autostart;
mod away;
mod body_window;
mod calendar_state;
mod calendar_view;
mod click;
mod columns;
mod compose;
mod compose_logic;
mod contacts_edit;
mod contacts_sources;
mod contacts_state;
mod contacts_view;
mod editing;
mod event_draft;
mod event_form;
mod folder_dialog;
mod folder_prefs;
mod icons;
mod input;
mod installer;
mod invite;
mod layout;
mod link;
mod lock;
mod notices;
mod notify;
mod office;
mod open_request;
mod pdf;
mod phone_window;
mod problems;
mod reminders;
mod rules_dialog;
mod scan;
mod selection;
mod settings;
mod settings_view;
mod sidebar;
mod snooze;
mod spawn;
mod spellcheck;
mod start_failed;
mod state;
mod support_bundle;
mod tab_inside;
mod tasks_view;
mod textarea;
mod theme;
mod tray;
mod view;
mod web_calendar_form;
mod window_place;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use gpui::prelude::*;
use gpui::{AnyWindowHandle, App, Bounds, Entity, Focusable, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use rustle_accounts::{
    BrowserAuthorizer, FakeAuthorizer, KeyringKeySlot, KeyringSecrets, MemorySecrets, OAuthClients, OAuthSource,
    SecretKind, SecretStore, StoredCredentials, preset,
};
use rustle_domain::Provider;
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Command, Engine, EngineConfig, ImapBackend, SyncOptions};
use rustle_storage::paths::AppPaths;
use rustle_storage::{DbKey, KeySlot, Store, StoreError, Vault};
use rustle_telemetry::{LogBuffer, TelemetryOptions};
use rustle_winshell::single::{self, Claim};

use crate::layout::{Layout, LayoutFile};
use crate::lock::{Security, UnlockEvent, UnlockMode, UnlockView};
use crate::settings::SettingsFile;
use crate::view::{Locked, MailView, Quit, key_bindings};
use crate::window_place::WindowPlace;

thread_local! {
    /// The window a second start brings to the front: the unlock window, then the mail window.
    static FRONT: std::cell::Cell<Option<AnyWindowHandle>> = const { std::cell::Cell::new(None) };
}

/// Bring Rustle's window to the front, also when it is minimized.
fn show_front_window(cx: &mut App) {
    cx.activate(true);
    if let Some(handle) = FRONT.get() {
        let _ = handle.update(cx, |_, window, _| tray::bring_back(window));
    }
}

/// Started by Windows at sign-in: the first window opens minimized and does not take the focus.
/// Cleared once the user has typed the unlock password, because then they are here.
static START_HIDDEN: AtomicBool = AtomicBool::new(false);

fn start_hidden() -> bool {
    START_HIDDEN.load(Ordering::Relaxed)
}

fn main() -> Result<()> {
    rustle_webpane::load_system_dlls_only();
    if std::env::args().nth(1).as_deref() == Some(pdf::worker::WORKER_ARG) {
        std::process::exit(pdf::worker::run_worker());
    }
    // With a link or file to open, other arguments are not ours: a crafted link could add them.
    let request = open_request::from_args(std::env::args_os());
    let demo = request.is_none() && std::env::args().any(|a| a == "--demo");
    let background = request.is_none() && autostart::started_in_background();
    START_HIDDEN.store(!demo && background, Ordering::Relaxed);
    let paths = AppPaths::resolve();
    let telemetry = rustle_telemetry::init(TelemetryOptions {
        log_dir: Some(paths.log_dir()),
        file_prefix: "rustle".into(),
        console: true,
        ..Default::default()
    });
    tracing::info!(demo, db = %paths.db_path().display(), "starting Rustle");

    // Before asking for the single copy: the one that runs reads this when it wakes.
    let requests = open_requests_dir(&paths);
    if !demo
        && let Some(request) = &request
        && let Err(e) = open_request::leave(&requests, request)
    {
        tracing::warn!(kind = ?e.kind(), "could not keep what was asked to open");
    }

    let slot: Arc<dyn KeySlot> = Arc::new(KeyringKeySlot::for_db(paths.db_path()));
    let (start, second_starts) = if demo {
        (Start::Ready(Box::new(demo_setup()?), None), None)
    } else {
        let instance = start_instance(
            single::NAME,
            std::env::args_os().len(),
            || single::claim(!background),
            || Ok(first_start(&paths, &slot).unwrap_or_else(Start::Failed)),
        )?;
        let Some((start, asks)) = instance else { return Ok(()) };
        offer_as_mail_program();
        (start, Some(asks))
    };
    let logs = telemetry.buffer.clone();

    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys(key_bindings());
        cx.bind_keys(input::key_bindings());
        cx.bind_keys(account_form::key_bindings());
        cx.bind_keys(event_form::key_bindings());
        cx.bind_keys(compose::key_bindings());
        cx.bind_keys(calendar_view::key_bindings());
        cx.bind_keys(contacts_view::key_bindings());
        cx.bind_keys(textarea::key_bindings());
        cx.bind_keys(settings_view::key_bindings());
        cx.bind_keys(folder_dialog::key_bindings());
        cx.bind_keys(rules_dialog::key_bindings());
        cx.bind_keys(lock::key_bindings());
        cx.on_action(|_: &Quit, cx| view::quit_from_anywhere(cx));
        theme::add_bundled_fonts(cx);
        if let Some(asks) = second_starts {
            cx.spawn(async move |cx| {
                while asks.recv().await.is_ok() {
                    cx.update(|cx| {
                        START_HIDDEN.store(false, Ordering::Relaxed);
                        show_front_window(cx);
                        if let Some(view) = view::main_view(cx) {
                            view.update(cx, |v, cx| v.open_waiting(&requests, cx));
                        }
                    });
                }
            })
            .detach();
        }
        notify::identify(cx);

        match start {
            Start::Ready(ready, security) => {
                let (store, cfg) = *ready;
                open_main(store, cfg, security, &paths, logs, None, cx).detach_and_log_err(cx)
            }
            Start::Locked(mode) => {
                open_unlock(mode, slot, paths, logs, AfterLock::default(), cx).detach_and_log_err(cx);
            }
            Start::Failed(e) => open_start_failed(e, slot, paths, logs, cx),
        }
        if start_hidden() {
            tracing::info!("started with Windows: the window waits minimized");
        } else {
            cx.activate(true);
        }
    });
    tracing::info!("windows closed; Rustle is stopping");
    // Windows' parts go now, while Windows still answers: at the very end of the program
    // letting go of them can hang it (the process then never ends).
    tray::remove();
    view::remove_taskbar_badge();
    spellcheck::let_go();
    view::let_go_of_voice();
    // An engine stopped by a lock or quit may still be finishing a send: let it release rustle.db.
    link::wait_for_stopping_engines();
    // Only now that every window, Store, COM worker, and engine has stopped: release the
    // single-instance lock and spawn the updated executable if an update restart was scheduled.
    installer::run_pending_restart();
    tracing::info!("Rustle stopped");
    drop(telemetry);
    Ok(())
}

enum Start {
    Ready(Box<(Store, EngineConfig)>, Option<Security>),
    Locked(UnlockMode),
    /// The mail cannot be opened: say why in a window.
    Failed(anyhow::Error),
}

/// Legacy updaters start their replacement without arguments, before shutdown.
/// Wait before taking the mutex or opening the outbox, even if the mutex is free.
fn start_instance(
    _name: &str,
    _argc: usize,
    claim: impl FnOnce() -> Claim,
    open: impl FnOnce() -> Result<Start>,
) -> Result<Option<(Start, async_channel::Receiver<()>)>> {
    // The old instance can still hold the regular mutex (0.1) or have
    // released it before finishing a send (0.2). Serialize new launches
    // across the entire check, including retries, until the mutex is held.
    #[cfg(windows)]
    let Some(starting) = single::reserve_start(_name)? else { return Ok(None) };
    #[cfg(windows)]
    if _argc == 1 && !installer::previous::wait_for_previous() {
        return Ok(None);
    }
    let instance = claim();
    // A second launch can now ask the first to show itself, including
    // while a slow background start is still opening its database.
    #[cfg(windows)]
    drop(starting);
    match instance {
        Claim::Second => {
            tracing::info!("Rustle already runs: asked it to show itself");
            Ok(None)
        }
        Claim::First { asks } => Ok(Some((open()?, asks))),
    }
}

/// Open the encrypted database straight away when no password is set.
fn first_start(paths: &AppPaths, slot: &Arc<dyn KeySlot>) -> Result<Start> {
    let key = match Vault::new(&**slot).open_without_password_for(&paths.db_path()) {
        Ok(Some(key)) => key,
        Ok(None) => {
            tracing::info!("unlock password set; asking for it");
            return Ok(Start::Locked(UnlockMode::Password));
        }
        Err(rustle_storage::VaultError::MissingKey) => {
            tracing::error!("no database key is saved for the existing encrypted database");
            return Ok(Start::Locked(UnlockMode::KeyLost));
        }
        Err(e) => return Err(e.into()),
    };
    match real_setup(paths, &key) {
        Ok(ready) => Ok(Start::Ready(Box::new(ready), Some(Security { slot: slot.clone(), key }))),
        Err(e) if is_wrong_key(&e) => {
            tracing::error!("the saved key does not open the database");
            Ok(Start::Locked(UnlockMode::KeyLost))
        }
        Err(e) => Err(e),
    }
}

/// The window that says why the mail could not be opened, with "Try again".
fn open_start_failed(error: anyhow::Error, slot: Arc<dyn KeySlot>, paths: AppPaths, logs: LogBuffer, cx: &mut App) {
    tracing::error!(error = %format!("{error:#}"), "Rustle could not start");
    START_HIDDEN.store(false, Ordering::Relaxed);
    theme::use_appearance(
        SettingsFile(Some(paths.config_dir.join("settings.json"))).load().appearance,
        cx.window_appearance(),
    );
    let log_dir = paths.log_dir();
    let retry: start_failed::Retry = Rc::new(move |cx: &mut App| match first_start(&paths, &slot) {
        Ok(Start::Ready(ready, security)) => {
            let opening = open_main(ready.0, ready.1, security, &paths, logs.clone(), None, cx);
            cx.spawn(async move |_| opening.await.map(drop))
        }
        Ok(Start::Locked(mode)) => {
            let opening = open_unlock(mode, slot.clone(), paths.clone(), logs.clone(), AfterLock::default(), cx);
            cx.spawn(async move |_| opening.await.map(drop))
        }
        Ok(Start::Failed(e)) | Err(e) => gpui::Task::ready(Err(e)),
    });
    let opened = cx.open_window(window_options("Rustle", 560., 420., cx), move |window, cx| {
        FRONT.set(Some(window.window_handle()));
        window.on_window_should_close(cx, |_, cx| {
            cx.quit();
            true
        });
        let view = cx.new(|cx| start_failed::StartFailedView::new(&error, log_dir, retry, cx));
        window.focus(&view.read(cx).focus_handle(cx), cx);
        view
    });
    cx.spawn(async move |cx| {
        if let Err(e) = opened.await {
            tracing::error!(error = %e, "could not open the window that says why");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn is_wrong_key(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<StoreError>(), Some(StoreError::WrongKey))
}

fn window_options(title: &str, w: f32, h: f32, cx: &App) -> WindowOptions {
    placed_window_options(title, w, h, None, cx)
}

/// Opens at `place` when it is still on a screen, else in the middle of the main screen.
fn placed_window_options(title: &str, w: f32, h: f32, place: Option<WindowPlace>, cx: &App) -> WindowOptions {
    let displays = cx.displays();
    let screens: Vec<_> = displays.iter().map(|d| d.bounds()).collect();
    let (display_id, bounds) = match place.and_then(|p| p.to_bounds(&screens)) {
        Some((ix, bounds)) => (Some(displays[ix].id()), bounds),
        None => (None, WindowBounds::Windowed(Bounds::centered(None, size(px(w), px(h)), cx))),
    };
    WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        focus: !start_hidden(),
        // Linux matches the window to rustle.desktop (and so to its icon) by this.
        app_id: Some("rustle".into()),
        titlebar: Some(TitlebarOptions { title: Some(title.to_string().into()), ..Default::default() }),
        ..Default::default()
    }
}

/// What a lock leaves for the unlock screen.
#[derive(Default)]
struct AfterLock {
    /// What could not be kept, shown on the unlock screen.
    not_kept: Option<String>,
    /// Mail that waits while locked, shown on the unlock screen.
    mail_waits: Option<String>,
    /// Closes when the old engine has stopped. A new engine waits for it, so two never run at once.
    stopping: Option<async_channel::Receiver<()>>,
    /// What the mail window gets back after unlocking.
    back: Option<Back>,
}

/// The lock passes on reminder ids and times, and encrypted unsaved edits.
#[derive(Clone)]
struct Back {
    reminders: crate::reminders::KeptReminders,
    drafts: Vec<rustle_storage::vault::LockedDraft>,
    contact: Option<rustle_storage::vault::LockedContact>,
}

/// The small window that asks for the unlock password; opens the mail window once it is right.
/// The task ends when the window is open, or with why it could not open.
fn open_unlock(
    mode: UnlockMode,
    slot: Arc<dyn KeySlot>,
    paths: AppPaths,
    logs: LogBuffer,
    after: AfterLock,
    cx: &mut App,
) -> gpui::Task<anyhow::Result<gpui::WindowHandle<UnlockView>>> {
    let appearance = SettingsFile(Some(paths.config_dir.join("settings.json"))).load().appearance;
    theme::use_appearance(appearance, cx.window_appearance());
    let recovering = after.back.as_ref().is_some_and(|back| !back.drafts.is_empty() || back.contact.is_some());
    if recovering {
        lock::begin_recovery(cx);
    }
    cx.open_window(window_options("Rustle", 560., 420., cx), move |window, cx| {
        let db = paths.db_path();
        let view = cx.new(|cx| {
            UnlockView::new(mode, slot.clone(), Arc::new(KeyringSecrets), db, cx)
                .with_note(after.not_kept)
                .with_mail_waiting(after.mail_waits)
        });
        let handle = window.window_handle();
        FRONT.set(Some(handle));
        let stopping = Rc::new(RefCell::new(after.stopping));
        let back = after.back;
        if recovering {
            lock::guard_recovery(&view, window, cx);
        }
        cx.subscribe(&view, move |view, ev: &UnlockEvent, cx| {
            let UnlockEvent::Unlocked(key) = ev;
            let (key, slot, paths, logs, back) = (key.clone(), slot.clone(), paths.clone(), logs.clone(), back.clone());
            let open = move |view: Entity<UnlockView>, cx: &mut App| match real_setup(&paths, &key) {
                Ok(ready) => {
                    START_HIDDEN.store(false, Ordering::Relaxed);
                    let security = Security { slot, key };
                    // Remove the unlock window only once the mail window exists: with no window
                    // at all for a moment, the app would quit.
                    let opening = open_main(ready.0, ready.1, Some(security), &paths, logs, back, cx);
                    cx.spawn(async move |cx| {
                        let opened = opening.await;
                        cx.update(|cx| match opened {
                            Ok(_) => {
                                if recovering {
                                    lock::finish_recovery(cx);
                                }
                                let _ = handle.update(cx, |_, window, _| window.remove_window());
                            }
                            Err(e) => {
                                tracing::error!(error = %e, "could not open the mail window");
                                view.update(cx, |v, cx| v.fail(format!("Could not open the mail window: {e}"), cx));
                            }
                        })
                    })
                    .detach();
                }
                Err(e) => {
                    tracing::error!(error = %e, "could not open the mail after unlocking");
                    let text = match (is_wrong_key(&e), mode) {
                        (true, UnlockMode::Away) => {
                            "This key does not open the mail on this PC. Close Rustle and open it again to start fresh."
                                .to_string()
                        }
                        (true, _) => "This key does not open the mail on this PC. You can start fresh.".to_string(),
                        (false, _) => format!("Could not open the mail: {e}"),
                    };
                    view.update(cx, |v, cx| v.fail(text, cx));
                }
            };
            match stopping.borrow_mut().take().filter(|s| !s.is_closed()) {
                None => open(view, cx),
                Some(stopped) => {
                    tracing::info!("waiting for the old engine to stop before opening the mail");
                    view.update(cx, |v, cx| {
                        v.set_waiting(Some("Finishing what was still running (a mail being sent, a move)…"), cx)
                    });
                    cx.spawn(async move |cx| {
                        // Closed (an error) once the engine has stopped.
                        let _ = stopped.recv().await;
                        cx.update(|cx| {
                            view.update(cx, |v, cx| v.set_waiting(None, cx));
                            open(view, cx)
                        })
                    })
                    .detach();
                }
            }
        })
        .detach();
        window.focus(&view.read(cx).first_field(cx), cx);
        if start_hidden() {
            window.minimize_window();
        }
        view
    })
}

fn open_main(
    store: Store,
    mut engine_cfg: EngineConfig,
    security: Option<Security>,
    paths: &AppPaths,
    logs: LogBuffer,
    back: Option<Back>,
    cx: &mut App,
) -> gpui::Task<anyhow::Result<gpui::WindowHandle<MailView>>> {
    // Only the demo has no key (its store is in memory); it keeps its own quick sync time.
    let demo = security.is_none();
    let settings_file = SettingsFile::for_profile(&paths.config_dir, demo);
    if !demo {
        engine_cfg.sync_interval = settings_file.load().sync_interval();
    }
    let engine = Engine::start(engine_cfg);
    engine.send(Command::SyncAll);
    // Demo mode remembers nothing: its made-up mail must not touch the real layout.
    let layout_file = LayoutFile((!demo).then(|| paths.config_dir.join("layout.json")));
    let web_maker = web_maker(paths.data_dir.join("webview"));
    // Only where the key is kept, never the key itself: the lock handler outlives the window.
    let slot = security.as_ref().map(|s| s.slot.clone());
    let paths = paths.clone();
    let log_dir = paths.log_dir();
    // The demo must not change the real sign-in ids.
    let oauth_file = (!demo).then(|| paths.oauth_clients());
    let place = layout_file.0.as_deref().map(Layout::load).and_then(|l| l.window);
    let mut options = placed_window_options("Rustle", 1280., 800., place, cx);
    if let Some(bar) = options.titlebar.as_mut() {
        bar.appears_transparent = view::OWN_TITLE_BAR;
    }
    cx.open_window(options, move |window, cx| {
        let mut back = back;
        let contact = back.as_mut().and_then(|kept| kept.contact.take());
        let view = cx.new(|cx| {
            let mut view = MailView::new(store, link::EngineLink::new(engine), logs.clone(), layout_file, cx);
            view.use_settings(settings_file, cx);
            view.use_log_dir(log_dir);
            if let Some(file) = oauth_file {
                view.use_oauth_file(file);
            }
            view.use_security(security, cx);
            if let Some(kept) = back {
                view.restore_reminders(kept.reminders);
                if !kept.drafts.is_empty() {
                    view.recover_drafts(kept.drafts, cx);
                }
            }
            if let Some(maker) = web_maker {
                view.use_web(maker, cx);
            }
            view.open_last_folder();
            view.remember_window_place(window, cx);
            view
        });
        tray::start(&view, show_front_window, cx);
        if start_hidden() && !tray::hide(window, false, cx) {
            window.minimize_window();
        }
        window.focus(&view.read(cx).focus_handle_clone(), cx);
        if let Some(contact) = contact {
            view.update(cx, |v, cx| v.recover_contact(&contact, window, cx));
        }
        FRONT.set(Some(window.window_handle()));
        notify::open_on_click(window, &view, cx);
        view::set_main_window(&view, cx);
        if !demo {
            view.update(cx, |v, cx| v.open_waiting(&open_requests_dir(&paths), cx));
        }
        view::show_unread_on_taskbar(window, &view, cx);
        // The windows that show one mail close together with the main window.
        let main = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let to_tray = main.upgrade().is_some_and(|view| view.read(cx).close_to_tray());
            if to_tray && tray::hide(window, true, cx) {
                let _ = main.update(cx, |view, _| view.save_before_closing());
                return false;
            }
            // Not while a web view is being made: then the window closes right after.
            main.update(cx, |view, cx| view.prepare_main_close(cx)).unwrap_or(true)
        });
        if let Some(slot) = slot {
            let handle = window.window_handle();
            cx.subscribe(&view, move |view, locked: &Locked, cx| {
                tracing::info!(why = ?locked.why, "locked; asking for the unlock password again");
                tray::remove();
                view::remove_taskbar_badge();
                let stopping = view.update(cx, |v, _| v.take_engine_stopper());
                view.update(cx, |v, _| v.save_layout_now());
                let back = Some(Back {
                    reminders: locked.reminders.clone(),
                    drafts: locked.drafts.clone(),
                    contact: locked.contact.clone(),
                });
                let mail_waits = locked.mail_waits.clone();
                let after = AfterLock { not_kept: locked.not_kept.clone(), mail_waits, stopping, back };
                // The unlock window opens first, so the app is never without a window. Without
                // it the mail must not stay on screen: close Rustle instead.
                let opening = open_unlock(UnlockMode::Away, slot.clone(), paths.clone(), logs.clone(), after, cx);
                let mail = view.downgrade();
                cx.spawn(async move |cx| {
                    let opened = opening.await;
                    cx.update(|cx| {
                        if let Err(e) = opened {
                            tracing::error!(error = %e, "closing Rustle: the lock could not show the unlock window");
                            cx.quit();
                        }
                        // A web view being made: hide the OS window at once so mail never stays visible
                        // while the window waits for WebView2 startup to finish before closing.
                        let ready = mail.update(cx, |view, cx| view.ready_to_close(cx)).unwrap_or(true);
                        if ready {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        } else {
                            let _ = handle.update(cx, |_, window, _| view::hide_deferred_window(window));
                        }
                    })
                })
                .detach();
            })
            .detach();
        }
        view
    })
}

fn open_requests_dir(paths: &AppPaths) -> std::path::PathBuf {
    paths.data_dir.join("open")
}

/// List Rustle in Windows' default apps. Not from a development build or a test profile,
/// which would take the place of the installed copy.
fn offer_as_mail_program() {
    if !rustle_winshell::mail_app::AVAILABLE
        || cfg!(debug_assertions)
        || std::env::var_os(rustle_storage::paths::HOME_ENV).is_some()
    {
        return;
    }
    let done =
        std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| rustle_winshell::mail_app::register(&exe));
    match done {
        Ok(true) => tracing::info!("listed as a mail program in Windows"),
        Ok(false) => {}
        Err(e) => tracing::warn!(error = %e, "could not list Rustle as a mail program"),
    }
}

/// HTML mail in its original look needs the system's web view (WebView2), so it is there
/// on Windows only. Set RUSTLE_NO_WEBVIEW=1 to turn it off: every mail is then shown in
/// the clean view and no web view is ever started.
fn web_maker(data_dir: std::path::PathBuf) -> Option<view::WebMaker> {
    if !rustle_webpane::AVAILABLE || std::env::var_os("RUSTLE_NO_WEBVIEW").is_some() {
        tracing::info!("original look of mail is off (no web view in this build, or RUSTLE_NO_WEBVIEW is set)");
        return None;
    }
    Some(std::rc::Rc::new(move |window, links| {
        let window = window.ok_or("this window has no handle for a web view")?;
        rustle_webpane::system_pane(window, data_dir.clone(), links)
    }))
}

/// Auto-update only for release builds on Windows (that is what GitHub Releases
/// publish). Set RUSTLE_NO_UPDATE=1 to turn it off.
fn update_config(paths: &AppPaths) -> Option<rustle_engine::update::UpdateConfig> {
    if !cfg!(windows) || cfg!(debug_assertions) || std::env::var_os("RUSTLE_NO_UPDATE").is_some() {
        tracing::info!("auto-update is off for this build");
        return None;
    }
    Some(rustle_engine::update::UpdateConfig {
        current_version: env!("CARGO_PKG_VERSION").into(),
        releases_url: rustle_engine::update::RELEASES_URL.into(),
        dir: paths.data_dir.join("updates"),
        interval: Duration::from_secs(24 * 60 * 60),
        // Settings › About can turn the daily look off; the button there still works.
        check_by_itself: SettingsFile(Some(paths.config_dir.join("settings.json"))).load().check_updates,
        signing_key: rustle_engine::update::SIGNING_KEY.into(),
    })
}

/// The window and the engine each get their own database connection, so a big
/// sync write never makes the window wait.
fn real_setup(paths: &AppPaths, key: &DbKey) -> Result<(Store, EngineConfig)> {
    let engine_store = Store::open(paths.db_path(), key)?;
    let store = Store::open(paths.db_path(), key)?;
    if let Ok(accounts) = store.list_accounts() {
        let ids: Vec<_> = accounts.into_iter().map(|a| a.id).collect();
        if let Err(e) = KeyringKeySlot::for_db(paths.db_path()).migrate_legacy_profile(&store, &ids, &KeyringSecrets) {
            tracing::warn!(error = %e, "could not migrate legacy keyring entries to scoped RUSTLE_HOME service");
        }
    }
    let oauth = OAuthSource::File(paths.oauth_clients());
    match oauth.clients() {
        Ok(own) => {
            tracing::info!(google = own.google.is_some(), microsoft = own.microsoft.is_some(), "own sign-in ids")
        }
        Err(e) => tracing::warn!(error = %e, "oauth_clients.toml could not be read"),
    }
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecrets);
    let cfg = EngineConfig {
        store: engine_store,
        backend: Arc::new(ImapBackend),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), oauth.clone())),
        secrets,
        authorizer: Arc::new(BrowserAuthorizer::new(oauth)),
        sync_interval: Some(Duration::from_secs(5 * 60)),
        sync_options: SyncOptions {
            // Mail with bigger files waits until it is opened.
            fetch_ahead: Some(2 * 1024 * 1024),
            // RUSTLE_FULL_SYNC=1: compare every folder on every sync, as a way out if a folder ever looks stale.
            skip_unchanged: std::env::var_os("RUSTLE_FULL_SYNC").is_none(),
            ..Default::default()
        },
        updates: update_config(paths),
        // RUSTLE_NO_WATCH=1: no open connection per Inbox; new mail then only comes with the timed sync.
        outbox: Default::default(),
        watch: std::env::var_os("RUSTLE_NO_WATCH").is_none().then(rustle_engine::WatchOptions::default),
    };
    Ok((store, cfg))
}

fn demo_setup() -> Result<(Store, EngineConfig)> {
    let store = Store::open_in_memory()?;
    let mut acc = preset(Provider::Custom, "demo@rustle.local", "Demo");
    acc.imap.host = "demo.invalid".into();
    acc.smtp.host = "demo.invalid".into();
    let id = store.insert_account(&acc)?;
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, "demo")?;
    let cfg = EngineConfig {
        store: store.clone(),
        backend: Arc::new(FakeBackend::with_demo_data()),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), OAuthClients::default())),
        secrets,
        authorizer: Arc::new(FakeAuthorizer { refuse: false }),
        sync_interval: Some(Duration::from_secs(30)),
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: Some(rustle_engine::WatchOptions::default()),
    };
    Ok((store, cfg))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review finding: the window shared the engine's database connection and froze during big syncs.
    #[test]
    fn the_window_gets_its_own_database_connection() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::in_dir(dir.path().to_path_buf());
        let (window, cfg) = real_setup(&paths, &DbKey::from_bytes([1; 32])).unwrap();
        assert!(!window.same_connection(&cfg.store));

        let acc = cfg.store.insert_account(&preset(Provider::Custom, "me@example.com", "Me")).unwrap();
        assert_eq!(window.list_accounts().unwrap()[0].id, acc, "both see the same data");
    }
}
