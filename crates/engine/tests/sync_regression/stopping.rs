//! Regression tests for closing the engine (lock when away): running changes finish, closing stays quick.

use super::slow_servers::SlowLogin;
use super::*;

fn with_trash() -> Setup {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s
}

/// Review finding (lock when away): stopping the engine cut off a delete that was still
/// running, so the mail came back after the next sync without a word. A running action
/// now gets time to finish, like a message that is going out.
#[test]
fn stopping_lets_a_running_delete_finish() {
    let s = with_trash();
    s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), false)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::Delete(vec![m.id]));
    std::thread::sleep(Duration::from_millis(50));
    handle.shutdown();
    assert!(s.server.uids("INBOX").is_empty(), "the delete was done on the server");
    assert_eq!(s.server.uids("Trash").len(), 1);
}

/// Review finding (lock when away): after sleep the servers are gone, and closing waited
/// for each goodbye until the network timeout, so unlocking hung for minutes.
#[test]
fn closing_does_not_wait_long_for_a_server_that_never_says_goodbye() {
    let s = with_trash();
    s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), true)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    // The delete leaves its session in the pool, to be said goodbye to at closing.
    handle.send(Command::Delete(vec![m.id]));
    rt.block_on(async {
        while !matches!(
            tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap(),
            Event::Relocated { .. }
        ) {}
    });
    let started = std::time::Instant::now();
    handle.shutdown();
    assert!(started.elapsed() < Duration::from_secs(8), "closed in {:?}", started.elapsed());
}

#[test]
fn closing_aborts_in_flight_sync_promptly() {
    let s = with_trash();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), true)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAccount(s.account.id));
    std::thread::sleep(Duration::from_millis(50));
    let started = std::time::Instant::now();
    handle.shutdown();
    assert!(started.elapsed() < Duration::from_secs(5), "closed in {:?}", started.elapsed());
}

#[test]
fn shutdown_during_a_slow_draft_delete_replays_only_the_latest_closed_versions() {
    use rustle_domain::{DraftContent, OutgoingDraft};

    let s = setup();
    let account = s.account.id;
    s.server.add_folder("Drafts", Some(FolderRole::Drafts));
    let raw = b"From: billing@example.com\r\nSubject: Invoice\r\nMIME-Version: 1.0\r\n\
        Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n\
        --b\r\nContent-Type: application/pdf; name=\"inv.pdf\"\r\nContent-Disposition: attachment; filename=\"inv.pdf\"\
        \r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 100, raw.to_vec());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let original = s.first_inbox_message().id;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("quote.pdf");
    std::fs::write(&file, b"before").unwrap();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(SlowLogin(s.server.clone(), false)),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: rustle_engine::OutboxOptions { finish_on_close: Duration::ZERO, ..Default::default() },
        watch: None,
    });
    handle.send(Command::DeleteDraftOnServer { account, token: "older123".into() });
    let mut stale = Vec::new();
    for (token, source, subject) in [("plain123", None, "Latest"), ("forward123", Some(original), "Forward")] {
        let local = DraftContent {
            server_account: Some(account),
            server_token: Some(token.into()),
            subject: subject.into(),
            attachments_from: source,
            files: vec![file.clone()],
            ..Default::default()
        };
        s.store.save_draft(None, account, &local).unwrap();
        let old = OutgoingDraft { subject: "Stale".into(), ..Default::default() };
        let bytes = rustle_protocol::smtp::compose_draft("Me", "me@telenet.be", &old, &[], token).unwrap();
        stale.push(s.store.queue_server_draft(account, token, Some(&bytes)).unwrap().unwrap());
        let next = OutgoingDraft { subject: subject.into(), attachments_from: source, files: local.files, ..old };
        handle.send(Command::SaveDraftOnServer { account, token: token.into(), draft: Box::new(next) });
    }
    handle.shutdown();
    std::fs::write(&file, b"after").unwrap();

    let jobs = s.store.server_draft_jobs(account).unwrap();
    assert!(stale.iter().all(|id| !jobs.contains(id)));
    let pool = s.pool();
    for job in jobs {
        rt.block_on(pool.apply_draft_job(account, job)).unwrap();
    }
    let mut subjects = Vec::new();
    for uid in s.server.uids("Drafts") {
        let raw = s.server.raw("Drafts", uid).unwrap();
        let subject = rustle_protocol::headers::parse(&raw).subject;
        let parts = rustle_protocol::mime::all_attachments(&raw);
        assert_eq!(parts.last().unwrap().data, b"before");
        if subject == "Forward" {
            assert_eq!(parts[0].data, b"%PDF-1.4\n");
        }
        subjects.push(subject);
    }
    subjects.sort();
    assert_eq!(subjects, ["Forward", "Latest"]);
    assert!(s.store.server_draft_jobs(account).unwrap().is_empty());
}
