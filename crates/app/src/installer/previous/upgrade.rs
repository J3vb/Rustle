//! Re-run this test as the old process and its replacement. The supervisor
//! can check both exit codes even though the old process must exit first.

use std::fs;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::{self, Child, Command};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustle_accounts::{SecretKind, preset};
use rustle_domain::{AccountId, OutboxState, OutgoingDraft, Provider};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Engine, EngineConfig, Event};
use rustle_storage::paths::AppPaths;
use rustle_storage::{DbKey, Store};
use rustle_winshell::single::{self, Claim};
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use crate::Start;

const ROLE: &str = "RUSTLE_TEST_UPGRADE_ROLE";
const INSTANCE: &str = "RUSTLE_TEST_UPGRADE_INSTANCE";
static PROFILE: OnceLock<AppPaths> = OnceLock::new();
static PARENT: OnceLock<OwnedHandle> = OnceLock::new();

#[test]
fn from_0_2_0_waits_for_the_send_even_with_a_free_mutex() {
    run("from_0_2_0_waits_for_the_send_even_with_a_free_mutex", true);
}

#[test]
fn from_0_1_0_takes_over_the_mutex_after_the_parent_exits() {
    run("from_0_1_0_takes_over_the_mutex_after_the_parent_exits", false);
}

fn run(test: &str, finishing_send: bool) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.arg("--exact").arg(format!("installer::previous::upgrade::{test}")).arg("--nocapture");
    let Ok(role) = std::env::var(ROLE) else {
        let home = tempfile::tempdir().unwrap();
        let name = format!("RustleTest.{}.{test}", process::id());
        fs::write(home.path().join("fixture"), &name).unwrap();
        command.env("RUSTLE_HOME", home.path()).env(INSTANCE, name).env(ROLE, "old");
        supervise(command.spawn().unwrap(), home.path());
        return;
    };

    // Bound even a blocked engine shutdown or a Windows retry dialog in either subprocess.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30));
        process::exit(1);
    });
    let name = std::env::var(INSTANCE).unwrap();
    let paths = AppPaths::resolve();
    assert_eq!(fs::read_to_string(paths.data_dir.join("fixture")).unwrap(), name);
    PROFILE.set(paths).unwrap();
    match role.as_str() {
        "old" => legacy(&name, command.env(ROLE, "new"), finishing_send),
        "new" => replacement(&name),
        _ => panic!("unknown upgrade role"),
    }
}

#[expect(unsafe_code, reason = "monitor the replacement process after its parent exits")]
fn supervise(mut old: Child, home: &Path) {
    let deadline = Instant::now() + Duration::from_secs(40);
    let mut replacement = None;
    loop {
        if let Some(status) = old.try_wait().unwrap() {
            assert!(status.success(), "legacy fixture exited with {status}");
            break;
        }
        if Instant::now() >= deadline {
            let _ = old.kill();
            let _ = old.wait();
            panic!("legacy fixture did not stop");
        }
        if replacement.is_none() && home.join("waiting").exists() {
            let pid = fs::read_to_string(home.join("waiting")).unwrap().parse().unwrap();
            let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
            // SAFETY: request only query and wait access to the child, without inheritance.
            let handle = unsafe { OpenProcess(access, 0, pid) };
            assert!(!handle.is_null());
            // SAFETY: OpenProcess returned this new owned handle.
            replacement = Some(unsafe { OwnedHandle::from_raw_handle(handle) });
            fs::write(home.join("finish"), []).unwrap();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let child = replacement.expect("the legacy fixture never launched a waiting replacement");
    // SAFETY: the owned process handle remains open throughout the wait and exit-code query.
    let finished = unsafe { WaitForSingleObject(child.as_raw_handle(), 35_000) };
    assert_eq!(finished, WAIT_OBJECT_0);
    let mut code = 0;
    // SAFETY: the handle is still open, and code is writable.
    let queried = unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) };
    assert_ne!(queried, 0);
    assert_eq!(code, 0, "the replacement failed");
}

#[expect(unsafe_code, reason = "check the state of the exact process handle used by startup")]
fn status(parent: &OwnedHandle) -> u32 {
    // SAFETY: the borrowed process handle stays open for this nonblocking check.
    unsafe { WaitForSingleObject(parent.as_raw_handle(), 0) }
}

/// Called after startup has found its direct parent and opened the real process handle.
pub(super) fn waiting(parent: &OwnedHandle) {
    let Some(paths) = PROFILE.get() else { return };
    assert_eq!(status(parent), WAIT_TIMEOUT, "the previous process must still be alive");
    PARENT.set(parent.try_clone().unwrap()).unwrap();
    let home = &paths.data_dir;
    fs::write(home.join("pid"), process::id().to_string()).unwrap();
    fs::rename(home.join("pid"), home.join("waiting")).unwrap();
}

fn database() -> Store {
    Store::open(PROFILE.get().unwrap().db_path(), &DbKey::from_bytes([7; 32])).unwrap()
}

fn config(store: &Store, id: AccountId, server: &Arc<FakeBackend>) -> EngineConfig {
    let (_, mut cfg) = crate::demo_setup().unwrap();
    cfg.store = store.clone();
    cfg.backend = server.clone();
    cfg.secrets.set(id, SecretKind::Password, "demo").unwrap();
    cfg.watch = None;
    cfg.sync_interval = None;
    cfg
}

fn draft(to: &str) -> OutgoingDraft {
    OutgoingDraft { to: vec![to.into()], subject: "Upgrade".into(), body: "Test".into(), ..Default::default() }
}

// The supervisor holds a separate Windows handle and checks this child's exit status.
fn wait_until_supervised(mut child: Child) {
    let finish = PROFILE.get().unwrap().data_dir.join("finish");
    while !finish.exists() {
        assert!(child.try_wait().unwrap().is_none(), "replacement exited before waiting for its parent");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn legacy(name: &str, command: &mut Command, finishing_send: bool) {
    let Claim::First { asks } = single::claim_named(name, false) else { panic!("expected an isolated instance") };
    let store = database();
    let account = store.insert_account(&preset(Provider::Custom, "me@example.com", "Me")).unwrap();
    let server = Arc::new(FakeBackend::new());
    let pending = finishing_send.then(|| {
        let (started, accept) = server.hold_next_send();
        let id = store.outbox_add(account, &draft("first@example.com"), None).unwrap();
        let engine = Engine::start(config(&store, account, &server));
        started.blocking_recv().unwrap();
        // 0.2.0 released the mutex before starting the replacement.
        single::release();
        (engine, id, accept)
    });

    wait_until_supervised(command.spawn().unwrap());
    // Simulate another launch during the handoff. Even a background start
    // that skips the parent lookup must not reach the free instance mutex.
    for argc in [1, 2] {
        let extra = crate::start_instance(
            name,
            argc,
            || panic!("a second launch tried to claim the instance while the parent was closing"),
            || panic!("a second launch reached the database"),
        )
        .unwrap();
        assert!(extra.is_none());
    }
    if let Some((engine, id, accept)) = pending {
        assert!(matches!(single::claim_named(name, false), Claim::First { .. }), "the mutex should still be free");
        single::release();
        let item = store.outbox_get(id).unwrap().unwrap();
        assert_eq!((item.state, item.attempts, item.last_error), (OutboxState::Sending, 1, None));
        engine.send(rustle_engine::Command::Shutdown);
        accept.send(()).unwrap();
        engine.shutdown();
        assert_eq!(server.sent_to(), [vec!["first@example.com"]]);
        assert_eq!(store.outbox_count().unwrap(), 0);
    } else {
        // 0.1.0 keeps the mutex right up to process exit.
        assert!(matches!(single::claim_named(name, false), Claim::Second));
        assert!(asks.try_recv().is_err(), "the replacement woke the closing window");
    }
    store.outbox_add(account, &draft("next@example.com"), None).unwrap();
}

fn replacement(name: &str) {
    let server = Arc::new(FakeBackend::new());
    // The test runner needs a filter. Model the no-argument launch used by both updaters.
    let startup = crate::start_instance(
        name,
        1,
        || {
            assert_eq!(status(PARENT.get().unwrap()), WAIT_OBJECT_0, "claimed before parent exit");
            single::claim_named(name, true)
        },
        || {
            assert_eq!(status(PARENT.get().unwrap()), WAIT_OBJECT_0, "opened the outbox before parent exit");
            assert!(matches!(single::claim_named(name, false), Claim::Second), "claim the mutex before opening");
            assert!(single::reserve_start(name).unwrap().is_some(), "release the guard once the mutex is held");
            let store = database();
            let account = store.list_accounts().unwrap()[0].id;
            let cfg = config(&store, account, &server);
            Ok(Start::Ready(Box::new((store, cfg)), None))
        },
    )
    .unwrap();
    let Some((Start::Ready(ready, _), _asks)) = startup else { panic!("the new window would never open") };
    assert!(matches!(single::claim_named(name, false), Claim::Second), "replacement must own the mutex");
    let (store, cfg) = *ready;
    let engine = Engine::start(cfg);
    loop {
        match engine.events.recv_blocking().unwrap() {
            Event::MessageSent { .. } => break,
            Event::SendFailed { error, .. } => panic!("{error}"),
            _ => {}
        }
    }
    engine.shutdown();
    assert_eq!(server.sent_to(), [vec!["next@example.com"]]);
    assert_eq!(store.outbox_count().unwrap(), 0);
    single::release();
}
