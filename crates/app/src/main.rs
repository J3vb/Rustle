//! Rustle desktop app.
//!
//! `rustle` uses your real accounts. `rustle --demo` starts with a fake
//! in-memory mailbox, so the UI can be tried without any account.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod account_form;
mod attachments;
mod body_window;
mod calendar_state;
mod calendar_view;
mod compose;
mod compose_logic;
mod contacts_state;
mod contacts_view;
mod event_draft;
mod event_form;
mod folder_dialog;
mod icons;
mod input;
mod installer;
mod invite;
mod layout;
mod link;
mod notify;
mod pdf;
mod reminders;
mod rich;
mod selection;
mod settings;
mod settings_view;
mod sidebar;
mod state;
mod textarea;
mod theme;
mod view;

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use gpui::prelude::*;
use gpui::{App, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px, size};
use rustle_accounts::{
    BrowserAuthorizer, FakeAuthorizer, KeyringSecrets, MemorySecrets, OAuthClients, SecretKind, SecretStore,
    StoredCredentials, preset,
};
use rustle_domain::Provider;
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Command, Engine, EngineConfig, ImapBackend, SyncOptions};
use rustle_storage::Store;
use rustle_storage::paths::AppPaths;
use rustle_telemetry::TelemetryOptions;

use crate::layout::LayoutFile;
use crate::settings::SettingsFile;
use crate::view::{MailView, Quit, key_bindings};

fn main() -> Result<()> {
    let demo = std::env::args().any(|a| a == "--demo");
    let paths = AppPaths::resolve();
    let telemetry = rustle_telemetry::init(TelemetryOptions {
        log_dir: Some(paths.log_dir()),
        file_prefix: "rustle".into(),
        console: true,
        ..Default::default()
    });
    tracing::info!(demo, db = %paths.db_path().display(), "starting Rustle");

    let settings_file = SettingsFile(Some(paths.config_dir.join("settings.json")));
    let (store, mut engine_cfg) = if demo { demo_setup()? } else { real_setup(&paths)? };
    if !demo {
        engine_cfg.sync_interval = settings_file.load().sync_interval();
    }
    let engine = Engine::start(engine_cfg);
    engine.send(Command::SyncAll);
    let logs = telemetry.buffer.clone();
    let layout_file = LayoutFile(Some(paths.config_dir.join("layout.json")));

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
        cx.on_action(|_: &Quit, cx| cx.quit());
        theme::add_bundled_fonts(cx);

        notify::identify(cx);
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Rustle".into()), ..Default::default() }),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| {
                    let mut view = MailView::new(store, link::EngineLink::new(engine), logs, layout_file, cx);
                    view.use_settings(settings_file, cx);
                    view
                });
                window.focus(&view.read(cx).focus_handle_clone(), cx);
                notify::open_on_click(window, &view, cx);
                // The windows that show one mail close together with the main window.
                let main = view.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    let _ = main.update(cx, |view, cx| view.close_readers(cx));
                    true
                });
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    drop(telemetry);
    Ok(())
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
    })
}

/// The window and the engine each get their own database connection, so a big
/// sync write never makes the window wait.
fn real_setup(paths: &AppPaths) -> Result<(Store, EngineConfig)> {
    let engine_store = Store::open(paths.db_path())?;
    let store = Store::open(paths.db_path())?;
    let oauth = OAuthClients::load_with_built_in(&paths.oauth_clients())?;
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecrets);
    let cfg = EngineConfig {
        store: engine_store,
        backend: Arc::new(ImapBackend),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), oauth.clone())),
        secrets,
        authorizer: Arc::new(BrowserAuthorizer::new(oauth).with_config_path(paths.oauth_clients())),
        sync_interval: Some(Duration::from_secs(5 * 60)),
        sync_options: SyncOptions {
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
        let (window, cfg) = real_setup(&paths).unwrap();
        assert!(!window.same_connection(&cfg.store));

        let acc = cfg.store.insert_account(&preset(Provider::Custom, "me@example.com", "Me")).unwrap();
        assert_eq!(window.list_accounts().unwrap()[0].id, acc, "both see the same data");
    }
}
