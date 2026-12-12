//! Rustle desktop app.
//!
//! `rustle` uses your real accounts. `rustle --demo` starts with a fake
//! in-memory mailbox, so the UI can be tried without any account.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod account_form;
mod attachments;
mod compose;
mod compose_logic;
mod input;
mod layout;
mod link;
mod pdf;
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

    let (store, engine_cfg) = if demo { demo_setup()? } else { real_setup(&paths)? };
    let engine = Engine::start(engine_cfg);
    engine.send(Command::SyncAll);
    let logs = telemetry.buffer.clone();
    let layout_file = LayoutFile(Some(paths.config_dir.join("layout.json")));

    gpui_platform::application().run(move |cx: &mut App| {
        cx.bind_keys(key_bindings());
        cx.bind_keys(input::key_bindings());
        cx.bind_keys(account_form::key_bindings());
        cx.bind_keys(compose::key_bindings());
        cx.bind_keys(textarea::key_bindings());
        cx.on_action(|_: &Quit, cx| cx.quit());

        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Rustle".into()), ..Default::default() }),
                ..Default::default()
            },
            |window, cx| {
                let view = cx.new(|cx| MailView::new(store, link::EngineLink::new(engine), logs, layout_file, cx));
                window.focus(&view.read(cx).focus_handle_clone(), cx);
                view
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    drop(telemetry);
    Ok(())
}

fn real_setup(paths: &AppPaths) -> Result<(Store, EngineConfig)> {
    let store = Store::open(paths.db_path())?;
    let oauth = OAuthClients::load(&paths.oauth_clients())?;
    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecrets);
    let cfg = EngineConfig {
        store: store.clone(),
        backend: Arc::new(ImapBackend),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), oauth.clone())),
        secrets,
        authorizer: Arc::new(BrowserAuthorizer::new(oauth).with_config_path(paths.oauth_clients())),
        sync_interval: Some(Duration::from_secs(5 * 60)),
        sync_options: SyncOptions::default(),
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
    };
    Ok((store, cfg))
}
