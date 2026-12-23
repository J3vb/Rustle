//! Regression tests for sending messages and the background outbox.

use super::*;
use rustle_accounts::CredentialSource;
use rustle_domain::OutgoingDraft;
use rustle_engine::MailBackend;

const INVOICE: &[u8] = b"From: billing@example.com\r\nSubject: Invoice\r\nMIME-Version: 1.0\r\n\
    Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
    --b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n\
    --b\r\nContent-Type: application/pdf; name=\"inv.pdf\"\r\n\
    Content-Disposition: attachment; filename=\"inv.pdf\"\r\n\
    Content-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

fn draft(to: &str) -> OutgoingDraft {
    OutgoingDraft { to: vec![to.into()], subject: "Hello".into(), body: "Hi there".into(), ..Default::default() }
}

/// Review: the outbox heard "sent" only after the copy was in Sent, and that copy can
/// wait for a connection that is busy. Closing the app then left a mail that had gone
/// out as "may not have been sent", to be sent a second time.
#[tokio::test]
async fn the_outbox_hears_that_a_mail_went_out_before_the_copy_in_sent_is_made() {
    let s = setup();
    s.sync().await;
    let seen = std::sync::Mutex::new(None);
    let gone_out = || *seen.lock().unwrap() = Some((s.server.sent().len(), s.server.uids("Sent").len()));
    let report = s.pool().send_then(s.account.id, draft("anna@example.be"), gone_out).await.unwrap();
    assert!(report.saved_copy);
    assert_eq!(*seen.lock().unwrap(), Some((1, 0)), "told when the server had it, with no copy yet");
    // A mail the server refused is never reported as gone.
    s.server.fail_send(true);
    let told = std::sync::atomic::AtomicBool::new(false);
    let gone_out = || told.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(s.pool().send_then(s.account.id, draft("anna@example.be"), gone_out).await.is_err());
    assert!(!told.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn sent_mail_goes_out_and_a_copy_lands_in_sent() {
    let s = setup();
    s.sync().await;
    let report = s.pool().send(s.account.id, draft("anna@example.be")).await.unwrap();
    assert!(report.saved_copy);
    let sent = s.server.sent();
    assert_eq!(sent.len(), 1);
    let raw = String::from_utf8_lossy(&sent[0]);
    assert!(raw.contains("To: anna@example.be") && raw.contains("From: Me <me@telenet.be>"), "{raw}");
    let copies = s.server.uids("Sent");
    assert_eq!(copies.len(), 1);
    assert!(s.server.flags("Sent", copies[0]).unwrap().seen);
    assert_eq!(s.server.raw("Sent", copies[0]).unwrap(), sent[0], "the copy is the exact message sent");
}

/// Review finding: there was no Bcc. The people in Bcc must get the mail,
/// nobody else may see them, and our own copy in Sent keeps the list.
#[tokio::test]
async fn bcc_is_delivered_hidden_from_others_and_kept_in_our_sent_copy() {
    let s = setup();
    s.sync().await;
    let mut d = draft("anna@example.be");
    d.bcc = vec!["Boss <boss@example.com>".into()];
    let report = s.pool().send(s.account.id, d).await.unwrap();
    assert!(report.saved_copy);
    assert_eq!(s.server.sent_to(), vec![vec!["anna@example.be".to_string(), "boss@example.com".to_string()]]);
    let wire = String::from_utf8_lossy(&s.server.sent()[0]).to_string();
    assert!(!wire.contains("boss@example.com"), "{wire}");
    let copies = s.server.uids("Sent");
    let copy = String::from_utf8_lossy(&s.server.raw("Sent", copies[0]).unwrap()).to_string();
    assert!(copy.contains("Bcc: Boss <boss@example.com>"), "{copy}");
}

#[tokio::test]
async fn reply_threads_and_marks_original_answered() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Question", "anna@example.be", 100);
    s.sync().await;
    let original = s.first_inbox_message();
    let mut d = draft("anna@example.be");
    d.subject = "Re: Question".into();
    d.in_reply_to = Some(format!("<{uid}.100@fake>"));
    d.replying_to = Some(original.id);
    s.pool().send(s.account.id, d).await.unwrap();
    let raw = String::from_utf8_lossy(&s.server.sent()[0]).into_owned();
    assert!(raw.contains(&format!("In-Reply-To: <{uid}.100@fake>")), "{raw}");
    assert!(s.server.flags("INBOX", uid).unwrap().answered);
    assert!(s.store.message_flags(original.id).unwrap().answered);
}

#[tokio::test]
async fn forward_carries_the_attachments() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 100, INVOICE.to_vec());
    s.sync().await;
    let original = s.first_inbox_message();
    let mut d = draft("bookkeeper@example.be");
    d.subject = "Fwd: Invoice".into();
    d.attachments_from = Some(original.id);
    s.pool().send(s.account.id, d).await.unwrap();
    let out = rustle_protocol::mime::all_attachments(&s.server.sent()[0]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].filename, "inv.pdf");
    assert_eq!(out[0].data, b"%PDF-1.4\n");
}

#[tokio::test]
async fn check_outgoing_counts_cached_forwarded_attachments() {
    let s = setup();
    let big = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo0NTY3ODkwMTIzNDU2Nzg5MDEyMzQ1Njc4OTAxMjM0NTY3ODkwMTIzNDU2Nzg5";
    // Build a cached raw body whose attachment exceeds 25 MB.
    let mut b64 = String::with_capacity(36_000_000);
    while b64.len() < 36_000_000 {
        b64.push_str(big);
    }
    let raw = format!(
        "From: billing@example.com\r\nSubject: Big\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n--b\r\nContent-Type: application/octet-stream; name=\"big.bin\"\r\nContent-Disposition: attachment; filename=\"big.bin\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{b64}\r\n--b--\r\n"
    );
    s.server.deliver("INBOX", "Big", "billing@example.com", 100);
    s.sync().await;
    let original = s.first_inbox_message();
    s.store.save_body(original.id, raw.as_bytes()).unwrap();
    let mut d = draft("bookkeeper@example.be");
    d.subject = "Fwd: Big".into();
    d.attachments_from = Some(original.id);
    let err = s.pool().check_outgoing(s.account.id, &d).await.unwrap_err();
    assert!(err.to_string().contains("25 MB"), "{err}");
}

/// Test report: there was no way to attach a file to a new message.
#[tokio::test]
async fn files_from_disk_are_attached() {
    let s = setup();
    s.sync().await;
    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("Offerte 2027.pdf");
    std::fs::write(&pdf, b"%PDF-1.4\n").unwrap();
    let part = dir.path().join("bracket.3mf");
    std::fs::write(&part, [0u8, 1, 2, 3]).unwrap();
    let mut d = draft("anna@example.be");
    d.files = vec![pdf, part];
    s.pool().send(s.account.id, d).await.unwrap();
    let out = rustle_protocol::mime::all_attachments(&s.server.sent()[0]);
    let got: Vec<_> = out.iter().map(|a| (a.filename.as_str(), a.mime.as_str(), a.data.len())).collect();
    assert_eq!(got, [("Offerte 2027.pdf", "application/pdf", 9), ("bracket.3mf", "model/3mf", 4)]);
}

#[tokio::test]
async fn missing_or_huge_files_stop_the_send_with_a_clear_reason() {
    let s = setup();
    s.sync().await;
    let dir = tempfile::tempdir().unwrap();
    let mut d = draft("anna@example.be");
    d.files = vec![dir.path().join("gone.pdf")];
    let err = s.pool().send(s.account.id, d).await.unwrap_err().to_string();
    assert!(err.contains("Could not read gone.pdf"), "{err}");

    let big = dir.path().join("video.mp4");
    std::fs::write(&big, vec![0u8; rustle_engine::MAX_ATTACHMENTS + 1]).unwrap();
    let mut d = draft("anna@example.be");
    d.files = vec![big];
    let err = s.pool().send(s.account.id, d).await.unwrap_err().to_string();
    assert!(err.contains("25 MB"), "{err}");
    assert!(s.server.sent().is_empty(), "nothing went out");
}

#[tokio::test]
async fn refused_message_saves_no_copy() {
    let s = setup();
    s.sync().await;
    s.server.fail_send(true);
    assert!(s.pool().send(s.account.id, draft("anna@example.be")).await.is_err());
    assert!(s.server.uids("Sent").is_empty());
}

#[tokio::test]
async fn bad_recipient_is_caught_before_sending() {
    let s = setup();
    s.sync().await;
    let err = s.pool().send(s.account.id, draft("not an address")).await.unwrap_err();
    assert!(matches!(err, rustle_engine::EngineError::Invalid(_)), "{err:?}");
    assert!(s.server.sent().is_empty());
    let mut none = draft("x@y.be");
    none.to.clear();
    assert!(s.pool().send(s.account.id, none).await.is_err());
}

#[tokio::test]
async fn sent_copy_failure_still_counts_as_sent() {
    let s = setup();
    s.sync().await;
    s.server.fail_actions(true);
    let report = s.pool().send(s.account.id, draft("anna@example.be")).await.unwrap();
    assert!(!report.saved_copy);
    // Audit M8: the user is told there is no copy, not just "Sent".
    assert!(report.copy_failed);
    assert_eq!(s.server.sent().len(), 1);
}

#[test]
fn engine_send_reports_and_refreshes_sent() {
    let s = setup();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    s.server.take_examined();
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    let mut events = Vec::new();
    rt.block_on(async {
        while !matches!(events.last(), Some(Event::FoldersRefreshed { .. } | Event::SendFailed { .. })) {
            events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
        }
    });
    // Into the outbox first, then out of it.
    assert!(matches!(events[0], Event::SendQueued { .. }), "{events:?}");
    assert!(
        events.contains(&Event::MessageSent { account: s.account.id, saved_copy: true, copy_failed: false }),
        "{events:?}"
    );
    assert!(s.store.outbox_list().unwrap().is_empty(), "sent mail leaves the outbox");
    let sent_folder = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Sent").unwrap();
    assert_eq!(sent_folder.total, 1, "the copy shows up after the refresh");
    assert_eq!(s.server.take_examined(), ["Sent"], "only Sent is synced, not every folder");
    handle.shutdown();
}

/// An engine whose outbox tries again after `retry_ms`.
fn outbox_engine(s: &Setup, retry_ms: u64) -> rustle_engine::EngineHandle {
    outbox_engine_closing_within(s, retry_ms, Duration::from_secs(5))
}

fn outbox_engine_closing_within(s: &Setup, retry_ms: u64, finish_on_close: Duration) -> rustle_engine::EngineHandle {
    Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: rustle_engine::OutboxOptions { retry: vec![Duration::from_millis(retry_ms)], finish_on_close },
        watch: None,
    })
}

/// Read events until one fits. Gives up after five seconds.
fn wait_for(handle: &rustle_engine::EngineHandle, fits: impl Fn(&Event) -> bool) -> Vec<Event> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut events = Vec::new();
    rt.block_on(async {
        while !events.last().is_some_and(&fits) {
            let next = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await;
            events.push(next.expect("the event did not come").unwrap());
        }
    });
    events
}

fn synced() -> Setup {
    let s = setup();
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(s.sync());
    s
}

/// Review: "Outbox. Today: when the server cannot be reached the mail stays in the compose screen."
#[test]
fn mail_that_cannot_go_out_waits_in_the_outbox_and_is_sent_later_by_itself() {
    use rustle_domain::OutboxState;
    use rustle_engine::Kept;
    let s = synced();
    s.server.fail_send(true);
    let handle = outbox_engine(&s, 40);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    assert!(matches!(events[0], Event::SendQueued { .. }), "{events:?}");
    assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::WillRetry, .. })), "{events:?}");
    let waiting = s.store.outbox_list().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].draft.subject, "Hello");
    assert!(matches!(waiting[0].state, OutboxState::Waiting | OutboxState::Sending));
    assert!(waiting[0].last_error.as_deref().is_some_and(|e| e.contains("refused")));
    assert!(s.server.sent().is_empty());

    // The server is back: nobody has to press anything.
    s.server.fail_send(false);
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert!(s.store.outbox_list().unwrap().is_empty());
    assert_eq!(s.server.sent().len(), 1, "sent once, not once per try");
    handle.shutdown();
}

#[test]
fn a_message_that_fails_the_checks_never_enters_the_outbox() {
    use rustle_engine::Kept;
    let s = synced();
    let handle = outbox_engine(&s, 40);
    let mut with_file = draft("anna@example.be");
    with_file.files = vec![std::env::temp_dir().join("rustle-test-no-such-file.pdf")];
    handle.send(Command::Send { account: s.account.id, draft: with_file, source: None });
    let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    match events.last() {
        Some(Event::SendFailed { kept: Kept::No, error, .. }) => {
            assert!(error.contains("Could not read rustle-test-no-such-file.pdf"), "the reason is for the user")
        }
        other => panic!("{other:?}"),
    }
    assert!(s.store.outbox_list().unwrap().is_empty());
    assert!(s.server.sent().is_empty());
    handle.shutdown();
}

/// Feature list: "Aliases". Only addresses set up for the account can be the sender.
#[test]
fn mail_goes_out_only_as_an_address_of_the_account() {
    use rustle_domain::Address;
    let s = synced();
    let handle = outbox_engine(&s, 40);
    let alias = Address { name: Some("Shop".into()), email: "info@example.be".into() };
    let mut as_alias = draft("anna@example.be");
    as_alias.from = Some(alias.clone());
    handle.send(Command::Send { account: s.account.id, draft: as_alias.clone(), source: None });
    let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    assert!(
        matches!(events.last(), Some(Event::SendFailed { error, .. }) if error.contains("not one of this account"))
    );
    assert!(s.store.outbox_list().unwrap().is_empty());

    s.store.set_aliases(s.account.id, &[Address { email: "INFO@example.be".into(), ..alias }]).unwrap();
    handle.send(Command::Send { account: s.account.id, draft: as_alias, source: None });
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    handle.shutdown();
}

/// Review: mail that waits (send later, undo send) must not go out as an alias
/// that was taken off the account while it waited.
#[test]
fn waiting_mail_does_not_go_out_as_an_address_taken_off_the_account() {
    use rustle_domain::{Address, OutboxState};
    use rustle_engine::Kept;
    let s = synced();
    let handle = outbox_engine(&s, 40);
    let alias = Address { name: None, email: "info@example.be".into() };
    s.store.set_aliases(s.account.id, std::slice::from_ref(&alias)).unwrap();
    let mut later = draft("anna@example.be");
    later.from = Some(alias);
    later.send_at = Some(chrono::Utc::now().timestamp_millis() + 300);
    handle.send(Command::Send { account: s.account.id, draft: later, source: None });
    wait_for(&handle, |e| matches!(e, Event::SendQueued { .. }));
    s.store.set_aliases(s.account.id, &[]).unwrap();
    let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. } | Event::MessageSent { .. }));
    assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::Stopped, .. })), "{events:?}");
    assert!(s.server.sent().is_empty());
    let parked = s.store.outbox_list().unwrap();
    assert_eq!(parked[0].state, OutboxState::Stopped);
    handle.shutdown();
}

#[test]
fn a_refused_sign_in_parks_the_mail_until_send_now_is_pressed() {
    use rustle_domain::OutboxState;
    use rustle_engine::Kept;
    let s = synced();
    s.server.reject_login(true);
    let handle = outbox_engine(&s, 20);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::Stopped, .. })), "{events:?}");
    // Trying again and again with a wrong password can lock the account: it waits.
    std::thread::sleep(Duration::from_millis(150));
    let parked = s.store.outbox_list().unwrap();
    assert_eq!((parked[0].state, parked[0].attempts), (OutboxState::SignIn, 1));

    s.server.reject_login(false);
    assert!(s.store.outbox_retry_now(parked[0].id).unwrap());
    handle.send(Command::SendOutbox);
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert!(s.store.outbox_list().unwrap().is_empty());
    assert_eq!(s.server.sent().len(), 1);
    handle.shutdown();
}

#[test]
fn signing_in_again_sends_the_mail_that_waited_for_it() {
    use rustle_engine::Kept;
    let s = synced();
    s.server.reject_login(true);
    // A pause of a minute: only the sign-in can make it go out in time.
    let handle = outbox_engine(&s, 60_000);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    let events = wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    assert!(matches!(events.last(), Some(Event::SendFailed { kept: Kept::Stopped, .. })), "{events:?}");

    s.server.reject_login(false);
    let again =
        Command::SignIn { account: s.account.id, password: Some(rustle_domain::Secret::new("pw")), servers: None };
    handle.send(again);
    let events = wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert!(events.contains(&Event::SignedIn { account: s.account.id }), "{events:?}");
    assert!(s.store.outbox_list().unwrap().is_empty());
    assert_eq!(s.server.sent().len(), 1);
    handle.shutdown();
}

#[test]
fn the_outbox_is_picked_up_again_when_the_program_starts() {
    use rustle_domain::OutboxState;
    let s = synced();
    // Left behind by the last run: one that waited, one that was cut off in the middle.
    s.store.outbox_add(s.account.id, &draft("anna@example.be"), None).unwrap();
    let cut_off = s.store.outbox_add(s.account.id, &draft("bart@example.be"), None).unwrap();
    assert!(s.store.outbox_claim(cut_off).unwrap());

    let handle = outbox_engine(&s, 40);
    let events = wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert!(events.contains(&Event::OutboxChanged), "{events:?}");
    assert_eq!(s.server.sent_to(), vec![vec!["anna@example.be".to_string()]]);
    std::thread::sleep(Duration::from_millis(150));
    let left = s.store.outbox_list().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!((left[0].id, left[0].state), (cut_off, OutboxState::Stopped));
    assert!(left[0].last_error.as_deref().is_some_and(|e| e.contains("look in Sent")));
    assert_eq!(s.server.sent().len(), 1, "a mail that may have gone out is not sent twice by itself");
    handle.shutdown();
}

/// Send, then close the program at once: the mail still goes out.
#[test]
fn closing_right_after_send_lets_the_mail_go_out_first() {
    let s = synced();
    s.server.slow_send(Some(Duration::from_millis(300)));
    let handle = outbox_engine(&s, 40);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    // Wait until it is on its way, then close.
    wait_for(&handle, |e| matches!(e, Event::OutboxChanged));
    assert!(s.server.sent().is_empty(), "still going out");
    handle.shutdown();
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.outbox_list().unwrap().is_empty(), "nothing is left half-sent");
}

/// Review 23 Dec 2026 (ENGINE-SEND-1): closing lets the mail that is going out finish,
/// and starts no other. Started now and cut off by the end of the wait, the one behind it
/// would say "it may have gone out" at the next start. Left alone it goes out then.
#[test]
fn closing_starts_no_new_send_so_the_mail_behind_stays_safely_queued() {
    use rustle_domain::OutboxState;
    let s = synced();
    s.server.slow_send(Some(Duration::from_millis(1_500)));
    let close_waits = Duration::from_millis(2_500);
    let handle = outbox_engine_closing_within(&s, 60_000, close_waits);
    for to in ["anna@example.be", "bert@example.be"] {
        handle.send(Command::Send { account: s.account.id, draft: draft(to), source: None });
        // The first is going out before the second is queued behind it.
        until("the first is on its way", || {
            s.store.outbox_list().unwrap().iter().any(|i| i.state == OutboxState::Sending)
        });
    }
    until("both queued", || s.store.outbox_list().unwrap().len() == 2);
    handle.shutdown();
    assert_eq!(s.server.sent().len(), 1, "the mail that was going out got its time");
    let left = s.store.outbox_list().unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!((left[0].state, left[0].attempts), (OutboxState::Waiting, 0), "never tried");

    s.server.slow_send(None);
    let handle = outbox_engine(&s, 60_000);
    until("the second goes out at the next start", || s.server.sent().len() == 2);
    handle.shutdown();
    assert!(s.store.outbox_list().unwrap().is_empty());
}

#[test]
fn a_working_sync_sends_waiting_mail_without_waiting_for_its_turn() {
    let s = synced();
    s.server.fail_send(true);
    // A pause of a minute: only the sync can make it go out in time.
    let handle = outbox_engine(&s, 60_000);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    s.server.fail_send(false);
    handle.send(Command::SyncAccount(s.account.id));
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert!(s.store.outbox_list().unwrap().is_empty());
    handle.shutdown();
}

#[test]
fn fetching_forwarded_attachments_does_not_spend_the_undo_delay() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 100, INVOICE.to_vec());
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(s.sync());
    let mut mail = draft("anna@example.be");
    mail.attachments_from = Some(s.first_inbox_message().id);
    s.server.slow_open(Some(Duration::from_millis(250)));
    let handle = outbox_engine(&s, 60_000);
    let initial_deadline = chrono::Utc::now().timestamp_millis() + 5_000;
    mail.undo_delay = true;
    mail.send_at = Some(initial_deadline);
    handle.send(Command::Send { account: s.account.id, draft: mail, source: None });
    wait_for(&handle, |e| matches!(e, Event::SendQueued { .. }));

    // Even 200 ms beyond the original deadline, the five seconds after admission have not passed.
    let queued = s.store.outbox_list().unwrap().remove(0);
    assert_eq!(queued.scheduled_at(), None);
    assert!(s.store.outbox_due(initial_deadline + 200).unwrap().is_empty());
    assert_eq!(s.store.outbox_due(queued.send_at).unwrap()[0].id, queued.id);
    handle.shutdown();
}

#[test]
fn queued_and_retried_mail_keeps_local_and_forwarded_attachment_bytes() {
    let s = setup();
    s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 100, INVOICE.to_vec());
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(s.sync());
    let original = s.first_inbox_message();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("quote.pdf");
    std::fs::write(&file, b"before").unwrap();
    let mut later = draft("anna@example.be");
    later.send_at = Some(i64::MAX);
    later.attachments_from = Some(original.id);
    later.files.push(file.clone());

    let handle = outbox_engine(&s, 60_000);
    handle.send(Command::Send { account: s.account.id, draft: later, source: None });
    wait_for(&handle, |e| matches!(e, Event::SendQueued { .. }));
    let id = s.store.outbox_list().unwrap()[0].id;
    std::fs::write(&file, b"change").unwrap();
    let loc = s.store.message_location(original.id).unwrap();
    s.store.delete_uids(loc.folder, &[loc.uid]).unwrap();
    s.server.fail_send(true);
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    wait_for(&handle, |e| matches!(e, Event::SendFailed { .. }));
    std::fs::remove_file(file).unwrap();
    s.server.fail_send(false);
    assert!(s.store.outbox_retry_now(id).unwrap());
    handle.send(Command::SendOutbox);
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    handle.shutdown();

    let sent = s.server.sent();
    assert_eq!(sent.len(), 1);
    let parts = rustle_protocol::mime::all_attachments(&sent[0]);
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].data, b"%PDF-1.4\n");
    assert_eq!(parts[1].data, b"before");
    assert!(s.store.outbox_attachments(id).unwrap().is_none());
}

#[tokio::test]
async fn an_append_that_lost_its_acknowledgement_is_never_replayed() {
    let s = setup();
    s.sync().await;
    let pool = s.pool();
    let first = pool.send(s.account.id, draft("first@example.be")).await.unwrap();
    assert!(first.saved_copy);
    s.server.lose_answer_of_next_append();
    let next = pool.send(s.account.id, draft("second@example.be")).await.unwrap();
    assert!(next.copy_failed);
    assert_eq!(s.server.sent().len(), 2);
    assert_eq!(s.server.uids("Sent").len(), 2);
}

/// The copies of sent mail that are not in Sent yet.
fn waiting_copies(s: &Setup) -> usize {
    s.store.sent_copies_due(i64::MAX).unwrap().len()
}

fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("{what} did not happen");
}

/// Review D2: Rustle closed (or locked) while the copy went to Sent. The mail was sent,
/// but was nowhere to be found, and nothing tried again.
#[test]
fn a_copy_cut_off_by_closing_reaches_sent_at_the_next_start() {
    let s = synced();
    s.server.stall_next_append();
    let engine = || {
        Engine::start(EngineConfig {
            store: s.store.clone(),
            backend: Arc::new(s.server.clone()),
            credentials: s.creds.clone(),
            secrets: Arc::new(MemorySecrets::default()),
            authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
            sync_interval: None,
            sync_options: SyncOptions::default(),
            updates: None,
            outbox: rustle_engine::OutboxOptions { finish_on_close: Duration::from_millis(50), ..Default::default() },
            watch: None,
        })
    };
    let handle = engine();
    let mut bcc = draft("anna@example.be");
    bcc.bcc = vec!["boss@example.com".into()];
    handle.send(Command::Send { account: s.account.id, draft: bcc, source: None });
    until("the mail going out", || s.server.sent().len() == 1);
    until("it leaving the outbox", || s.store.outbox_list().unwrap().is_empty());
    handle.shutdown();
    assert!(s.server.uids("Sent").is_empty());
    assert_eq!(waiting_copies(&s), 1, "written down, so closing cannot lose it");

    let handle = engine();
    until("the copy reaching Sent", || waiting_copies(&s) == 0);
    handle.shutdown();
    let copies = s.server.uids("Sent");
    assert_eq!(copies.len(), 1);
    let copy = String::from_utf8_lossy(&s.server.raw("Sent", copies[0]).unwrap()).into_owned();
    assert!(copy.contains("Bcc: boss@example.com"), "{copy}");
    assert_eq!(s.server.sent().len(), 1, "the mail itself is not sent again");
}

/// A large copy can take longer to upload than closing waits. The mail that was replied to
/// lost its answered mark then, and nothing set it later.
#[tokio::test(start_paused = true)]
async fn the_answered_mark_does_not_wait_for_the_copy_in_sent() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Question", "anna@example.be", 100);
    s.sync().await;
    let original = s.first_inbox_message();
    let mut reply = draft("anna@example.be");
    reply.replying_to = Some(original.id);
    s.server.stall_next_append();
    let pool = s.pool();
    let sending = pool.send(s.account.id, reply);
    assert!(tokio::time::timeout(Duration::from_secs(5), sending).await.is_err(), "the copy is still on its way");
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.server.uids("Sent").is_empty());
    assert!(s.server.flags("INBOX", uid).unwrap().answered);
    assert!(s.store.message_flags(original.id).unwrap().answered);
}

/// Review D2: a server that could not take the copy was never asked again.
#[test]
fn a_copy_the_server_would_not_take_is_tried_again() {
    let s = synced();
    s.server.fail_actions(true);
    let handle = outbox_engine(&s, 60_000);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    let events = wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert!(matches!(events.last(), Some(Event::MessageSent { copy_failed: true, .. })), "{events:?}");
    assert_eq!(waiting_copies(&s), 1);

    s.server.fail_actions(false);
    handle.send(Command::SyncAccount(s.account.id));
    until("the copy reaching Sent", || waiting_copies(&s) == 0);
    handle.shutdown();
    assert_eq!(s.server.uids("Sent").len(), 1);
}

/// The server had the copy but its answer got lost: looking first keeps it single.
#[test]
fn a_copy_that_did_arrive_is_not_put_in_sent_twice() {
    let s = synced();
    s.server.lose_answer_of_next_append();
    let handle = outbox_engine(&s, 60_000);
    handle.send(Command::Send { account: s.account.id, draft: draft("anna@example.be"), source: None });
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert_eq!(waiting_copies(&s), 1);
    handle.send(Command::SyncAccount(s.account.id));
    until("the waiting copy being settled", || waiting_copies(&s) == 0);
    handle.shutdown();
    assert_eq!(s.server.uids("Sent").len(), 1);
}

/// Review E2: no test sent a mail with the Undo wait (the app's default) through the
/// real send code.
#[test]
fn mail_with_an_undo_wait_goes_out_after_it() {
    let s = synced();
    let handle = outbox_engine(&s, 60_000);
    let mut mail = draft("anna@example.be");
    mail.undo_delay = true;
    mail.send_at = Some(chrono::Utc::now().timestamp_millis() + 600);
    handle.send(Command::Send { account: s.account.id, draft: mail, source: None });
    wait_for(&handle, |e| matches!(e, Event::SendQueued { .. }));
    std::thread::sleep(Duration::from_millis(200));
    assert!(s.server.sent().is_empty(), "still waiting for Undo");
    wait_for(&handle, |e| matches!(e, Event::MessageSent { .. }));
    assert_eq!(s.server.sent().len(), 1);
    assert!(s.store.outbox_list().unwrap().is_empty());
    handle.shutdown();
}

/// Review D4: closing right after Send sent the mail and left the same text in Drafts.
#[test]
fn a_draft_whose_mail_was_sent_is_gone_at_the_next_start() {
    use rustle_domain::DraftContent;
    let s = synced();
    let written = DraftContent { to: "anna@example.be".into(), body: "Hi there".into(), ..Default::default() };
    let gone = s.store.save_draft(None, s.account.id, &written).unwrap();
    let changed = s.store.save_draft(None, s.account.id, &written).unwrap();
    let handle = outbox_engine(&s, 60_000);
    for id in [gone, changed] {
        let mut mail = draft("anna@example.be");
        mail.local_draft = Some(id);
        let source = Some(Box::new(written.clone()));
        handle.send(Command::Send { account: s.account.id, draft: mail, source });
    }
    until("both going out", || s.server.sent().len() == 2);
    // The window never heard of it. One of the two was typed in after Send.
    let later = DraftContent { body: "Hi there, and one more thing".into(), ..written };
    s.store.save_draft(Some(changed), s.account.id, &later).unwrap();
    handle.shutdown();
    assert_eq!(s.store.list_drafts().unwrap().len(), 2);

    outbox_engine(&s, 60_000).shutdown();
    let left: Vec<_> = s.store.list_drafts().unwrap().into_iter().map(|d| d.id).collect();
    assert_eq!(left, [changed], "only the one with newer words stays");
}

/// Review C12: the saved password belonged to other servers, the message said to sign
/// in again, and nothing offered to.
#[test]
fn servers_that_changed_ask_for_a_new_sign_in() {
    let e = rustle_engine::EngineError::Accounts(rustle_accounts::AccountsError::ServersChanged);
    assert!(e.needs_sign_in());
    assert_eq!(e.to_string(), "The saved servers changed. Please sign in again.");
}

/// Round 8 (ATONCE-1): a forward could not be sent once the original was archived, here or
/// on the phone: the send said it "was deleted".
#[tokio::test]
async fn a_forward_can_still_be_sent_after_the_original_moved() {
    for on_the_phone in [false, true] {
        let s = setup();
        s.server.add_folder("Archive", Some(FolderRole::Archive));
        s.server.add_folder("Drafts", Some(FolderRole::Drafts));
        let uid = s.server.deliver_with_raw("INBOX", "Invoice", "billing@example.com", 100, INVOICE.to_vec());
        s.sync().await;
        let (src, pool) = (s.first_inbox_message().id, s.pool());
        pool.fetch_body(src).await.unwrap();
        // The forward opens, and the original is archived while it is written.
        s.store.keep_forward_source(src).unwrap();
        if on_the_phone {
            let creds = s.creds.credentials(&s.account).await.unwrap();
            let mut phone = s.server.connect(&s.account, &creds).await.unwrap();
            phone.select("INBOX").await.unwrap();
            phone.move_messages(&[uid], "Archive").await.unwrap();
            s.sync().await;
        } else {
            pool.move_messages(&[src], folder_id(&s, "Archive")).await.unwrap();
        }
        assert!(s.store.get_body(src).unwrap().is_none(), "the row is gone, and its body with it");

        let forward = OutgoingDraft { attachments_from: Some(src), ..draft("anna@example.be") };
        let token = rustle_protocol::smtp::draft_token();
        pool.save_draft_on_server(s.account.id, forward.clone(), token).await.unwrap();
        assert_eq!(s.server.uids("Drafts").len(), 1, "on_the_phone={on_the_phone}");
        pool.send(s.account.id, forward).await.unwrap();
        let sent = rustle_protocol::mime::all_attachments(&s.server.sent()[0]);
        assert_eq!(sent, rustle_protocol::mime::all_attachments(INVOICE));
        assert_eq!(sent[0].filename, "inv.pdf");
    }
}
