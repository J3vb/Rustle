//! End-to-end tests against a real IMAP/SMTP server (GreenMail).
//! Ignored by default; CI starts GreenMail and runs them with `--ignored`.
//!
//! Locally:
//!   docker run --rm -p 3025:3025 -p 3143:3143 -e GREENMAIL_OPTS="-Dgreenmail.setup.test.smtp -Dgreenmail.setup.test.imap -Dgreenmail.hostname=0.0.0.0 -Dgreenmail.users=alice:secret@localhost" greenmail/standalone:2.1.17
//!   cargo test -p rustle-engine --test greenmail -- --ignored

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustle_accounts::{Credentials, MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials};
use rustle_domain::{Account, AccountConfig, AuthKind, Provider, Security, ServerConfig};
use rustle_engine::{ImapBackend, SyncOptions, sync_account};
use rustle_protocol::{ImapConnection, smtp};
use rustle_storage::Store;

fn host() -> String {
    std::env::var("RUSTLE_TEST_MAIL_HOST").unwrap_or_else(|_| "127.0.0.1".into())
}

fn imap() -> ServerConfig {
    ServerConfig { host: host(), port: 3143, security: Security::Plain }
}

fn smtp_server() -> ServerConfig {
    ServerConfig { host: host(), port: 3025, security: Security::Plain }
}

/// GreenMail creates a mailbox on first delivery, with login and password equal to the address.
fn unique_user() -> String {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("u{n}@localhost")
}

async fn deliver(to: &str, subject: &str) {
    let msg = smtp::build(&smtp::Draft { from: "sender@localhost", to: &[to], subject, body: "body text" }).unwrap();
    smtp::send(&smtp_server(), "alice", &Credentials::Password("secret".into()), msg).await.unwrap();
}

async fn wait_for_messages(user: &str, count: usize) {
    for _ in 0..50 {
        if let Ok(mut c) = ImapConnection::connect(&imap(), user, &Credentials::Password(user.into())).await {
            c.examine("INBOX").await.unwrap();
            let n = c.all_uids().await.unwrap().len();
            c.logout().await;
            if n >= count {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("{count} messages never arrived for {user}");
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn smtp_send_then_imap_fetch_headers() {
    let user = unique_user();
    deliver(&user, "Hallo café").await;
    wait_for_messages(&user, 1).await;

    let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
    let folders = c.list_folders().await.unwrap();
    assert!(folders.iter().any(|f| f.path == "INBOX"));
    let status = c.examine("INBOX").await.unwrap();
    assert!(status.uid_validity > 0);
    let uids = c.all_uids().await.unwrap();
    let headers = c.fetch_headers(&uids).await.unwrap();
    assert_eq!(headers.len(), 1);
    assert_eq!(headers[0].subject, "Hallo café");
    assert_eq!(headers[0].from.as_ref().unwrap().email, "sender@localhost");
    assert!(!headers[0].flags.seen);
    c.logout().await;
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn wrong_password_is_auth_error() {
    let err = ImapConnection::connect(&imap(), "alice", &Credentials::Password("wrong".into()))
        .await
        .err()
        .expect("login should fail");
    assert!(err.is_auth(), "{err}");
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn full_engine_sync_over_real_imap() {
    let user = unique_user();
    for i in 0..3 {
        deliver(&user, &format!("Message {i}")).await;
    }
    wait_for_messages(&user, 3).await;

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: user.clone(),
            provider: Provider::Custom,
            username: user.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &user).unwrap();
    let creds = StoredCredentials::new(secrets, OAuthClients::default());
    let account: Account = store.get_account(id).unwrap();

    let r = sync_account(&store, &ImapBackend, &creds, &account, &SyncOptions::default()).await.unwrap();
    assert_eq!(r.new_messages, 3);
    assert_eq!(r.folder_errors.len(), 0, "every folder synced");

    deliver(&user, "Message 3").await;
    wait_for_messages(&user, 4).await;
    let r = sync_account(&store, &ImapBackend, &creds, &account, &SyncOptions::default()).await.unwrap();
    assert_eq!(r.new_messages, 1);

    let inbox = store.list_folders(id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    assert_eq!(inbox.total, 4);
    assert_eq!(inbox.unread, 4);
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn open_message_and_mark_read_over_real_imap() {
    let user = unique_user();
    deliver(&user, "Read me").await;
    wait_for_messages(&user, 1).await;

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: user.clone(),
            provider: Provider::Custom,
            username: user.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &user).unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let account = store.get_account(id).unwrap();
    sync_account(&store, &ImapBackend, creds.as_ref(), &account, &SyncOptions::default()).await.unwrap();

    let inbox = store.list_folders(id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let msg = store.list_messages(inbox.id, 10, 0).unwrap().remove(0);
    let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(ImapBackend), creds.clone());

    pool.fetch_body(msg.id).await.unwrap();
    let raw = store.get_body(msg.id).unwrap().unwrap();
    let body = rustle_protocol::mime::parse_body(&raw);
    assert!(body.text.contains("body text"), "{:?}", body.text);

    pool.set_flags(
        msg.id,
        rustle_engine::FlagChange { seen: Some(true), flagged: Some(true), answered: None, tag: None },
    )
    .await
    .unwrap();
    pool.close_all().await;

    // Fetching the body must not have marked it read on its own (PEEK), but STORE did.
    let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
    c.examine("INBOX").await.unwrap();
    let flags = c.fetch_flags(&[msg.uid]).await.unwrap();
    assert!(flags[0].1.seen && flags[0].1.flagged, "{flags:?}");
    c.logout().await;

    // A fresh sync keeps the server's view.
    sync_account(&store, &ImapBackend, creds.as_ref(), &account, &SyncOptions::default()).await.unwrap();
    let inbox = store.list_folders(id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    assert_eq!(inbox.unread, 0);
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn add_account_checks_login_with_real_server() {
    use rustle_accounts::FakeAuthorizer;
    use rustle_domain::Secret;
    use rustle_engine::setup::AccountSetup;

    let user = unique_user();
    deliver(&user, "Hello").await;
    wait_for_messages(&user, 1).await;

    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let creds = StoredCredentials::new(secrets.clone(), OAuthClients::default());
    let auth = FakeAuthorizer { refuse: false };
    let setup = AccountSetup {
        store: &store,
        backend: &ImapBackend,
        secrets: secrets.as_ref(),
        authorizer: &auth,
        credentials: &creds,
    };
    let cfg = AccountConfig {
        display_name: "Test".into(),
        email: user.clone(),
        provider: Provider::Custom,
        username: user.clone(),
        auth: AuthKind::Password,
        imap: imap(),
        smtp: smtp_server(),
    };

    let err = setup.add(cfg.clone(), Some(Secret::new("wrong"))).await.unwrap_err();
    assert!(err.is_auth(), "{err}");
    assert!(store.list_accounts().unwrap().is_empty());

    let id = setup.add(cfg, Some(Secret::new(user.clone()))).await.unwrap();
    let account = store.get_account(id).unwrap();
    let r = sync_account(&store, &ImapBackend, &creds, &account, &SyncOptions::default()).await.unwrap();
    assert_eq!(r.new_messages, 1);
}

/// Review: "Meeting invites". The answer to an invitation reaches the organizer
/// through a real server with its calendar part intact.
#[tokio::test]
#[ignore = "needs GreenMail"]
async fn an_invitation_answer_arrives_with_its_calendar_part() {
    use rustle_domain::{CalendarPart, OutgoingDraft};

    let me = unique_user();
    let organizer = unique_user();
    // The test server makes a mailbox (and its login) when the first mail arrives.
    deliver(&me, "Invitation: Budget").await;
    deliver(&organizer, "Hello organizer").await;
    wait_for_messages(&me, 1).await;
    wait_for_messages(&organizer, 1).await;

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Me".into(),
            email: me.clone(),
            provider: Provider::Custom,
            username: me.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &me).unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));

    let ics = format!(
        "BEGIN:VCALENDAR\r\nPRODID:-//Rustle//Rustle//EN\r\nVERSION:2.0\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\n\
         UID:meet-1@example.org\r\nDTSTAMP:20261213T080000Z\r\nSEQUENCE:1\r\nDTSTART:20261214T090000Z\r\n\
         DTEND:20261214T100000Z\r\nSUMMARY:Budget café\r\nORGANIZER:mailto:{organizer}\r\n\
         ATTENDEE;PARTSTAT=ACCEPTED;CN=\"Me\":mailto:{me}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    );
    let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(ImapBackend), creds.clone());
    let draft = OutgoingDraft {
        to: vec![organizer.clone()],
        subject: "Accepted: Budget café".into(),
        body: "Me accepted this invitation.".into(),
        calendar: Some(CalendarPart { method: "REPLY".into(), ics }),
        ..Default::default()
    };
    pool.send(id, draft).await.unwrap();
    pool.close_all().await;

    wait_for_messages(&organizer, 2).await;
    let mut c = ImapConnection::connect(&imap(), &organizer, &Credentials::Password(organizer.clone())).await.unwrap();
    c.examine("INBOX").await.unwrap();
    let all = c.all_uids().await.unwrap();
    let headers = c.fetch_headers(&all).await.unwrap();
    let answer = headers.iter().find(|h| h.subject == "Accepted: Budget café").expect("the answer arrived");
    let raw = c.fetch_raw(answer.uid).await.unwrap().unwrap();
    c.logout().await;
    let body = rustle_protocol::mime::parse_body(&raw);
    assert!(body.text.contains("Me accepted this invitation."));
    let invite = rustle_calendar::read_invite(body.invite.as_deref().expect("calendar part found")).unwrap();
    assert_eq!(invite.method, rustle_calendar::Method::Reply);
    assert_eq!(invite.event.uid, "meet-1@example.org");
    assert_eq!(invite.event.summary, "Budget café");
    assert_eq!(invite.event.attendees.len(), 1);
    assert_eq!(invite.event.attendees[0].status, rustle_calendar::PartStat::Accepted);
    assert!(invite.event.attendees[0].who.email == me.to_ascii_lowercase(), "the guest who answered is named");
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn send_reply_over_real_smtp() {
    use rustle_domain::OutgoingDraft;

    let me = unique_user();
    let friend = unique_user();
    deliver(&me, "Question for you").await;
    deliver(&friend, "Hello friend").await;
    wait_for_messages(&me, 1).await;
    wait_for_messages(&friend, 1).await;

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Me".into(),
            email: me.clone(),
            provider: Provider::Custom,
            username: me.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &me).unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let account = store.get_account(id).unwrap();
    sync_account(&store, &ImapBackend, creds.as_ref(), &account, &SyncOptions::default()).await.unwrap();
    let inbox = store.list_folders(id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let original = store.list_messages(inbox.id, 10, 0).unwrap().remove(0);

    let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(ImapBackend), creds.clone());
    let draft = OutgoingDraft {
        to: vec![friend.clone()],
        subject: "Re: Question for you".into(),
        body: "Here is my answer.".into(),
        html: Some("<html><body><div>Here is my <b>answer</b>.</div></body></html>".into()),
        in_reply_to: original.message_id_header.clone(),
        replying_to: Some(original.id),
        ..Default::default()
    };
    pool.send(id, draft).await.unwrap();
    pool.close_all().await;

    wait_for_messages(&friend, 2).await;
    let mut c = ImapConnection::connect(&imap(), &friend, &Credentials::Password(friend.clone())).await.unwrap();
    c.examine("INBOX").await.unwrap();
    let uids = c.all_uids().await.unwrap();
    let headers = c.fetch_headers(&uids).await.unwrap();
    let reply = headers.iter().find(|h| h.subject == "Re: Question for you").expect("reply arrived");
    let raw = c.fetch_raw(reply.uid).await.unwrap().unwrap();
    let body = rustle_protocol::mime::parse_body(&raw);
    assert!(body.text.contains("Here is my answer."));
    // The formatting came through a real server: the reader shows the bold word.
    assert!(body.from_html);
    assert!(body.lines.iter().flat_map(|l| &l.spans).any(|s| s.bold && s.text == "answer"), "{:?}", body.lines);
    c.logout().await;

    // The original is now marked answered on the server.
    let mut c = ImapConnection::connect(&imap(), &me, &Credentials::Password(me.clone())).await.unwrap();
    c.examine("INBOX").await.unwrap();
    let flags = c.fetch_flags(&[original.uid]).await.unwrap();
    assert!(flags[0].1.answered, "{flags:?}");
    c.logout().await;
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn delete_and_move_over_real_imap() {
    let user = unique_user();
    deliver(&user, "Delete me").await;
    deliver(&user, "Archive me").await;
    wait_for_messages(&user, 2).await;
    let login = Credentials::Password(user.clone());
    let mut c = ImapConnection::connect(&imap(), &user, &login).await.unwrap();
    c.create_folder("Trash").await.unwrap();
    c.create_folder("Archive").await.unwrap();
    c.logout().await;

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: user.clone(),
            provider: Provider::Custom,
            username: user.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &user).unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let account = store.get_account(id).unwrap();
    let opts = SyncOptions::default();
    let sync = || sync_account(&store, &ImapBackend, creds.as_ref(), &account, &opts);
    sync().await.unwrap();
    let folder = |path: &str| store.list_folders(id).unwrap().into_iter().find(|f| f.path == path).unwrap();
    let count_on_server = |path: &'static str| {
        let user = user.clone();
        async move {
            let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
            c.examine(path).await.unwrap();
            let n = c.all_uids().await.unwrap().len();
            c.logout().await;
            n
        }
    };

    let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(ImapBackend), creds.clone());
    let inbox = store.list_messages(folder("INBOX").id, 10, 0).unwrap();
    let victim = inbox.iter().find(|m| m.subject == "Delete me").unwrap().id;
    let keeper = inbox.iter().find(|m| m.subject == "Archive me").unwrap().id;

    pool.delete_messages(&[victim]).await.unwrap();
    pool.move_messages(&[keeper], folder("Archive").id).await.unwrap();
    assert_eq!(count_on_server("INBOX").await, 0);
    assert_eq!(count_on_server("Trash").await, 1);
    assert_eq!(count_on_server("Archive").await, 1);

    sync().await.unwrap();
    let in_trash = store.list_messages(folder("Trash").id, 10, 0).unwrap();
    assert_eq!(in_trash.len(), 1);
    pool.delete_confirmed(&[in_trash[0].id], true).await.unwrap();
    pool.close_all().await;
    assert_eq!(count_on_server("Trash").await, 0, "delete inside Trash is for good");
    sync().await.unwrap();
    assert_eq!(folder("Archive").total, 1);
    assert_eq!(folder("INBOX").total, 0);
}

/// The inbox watch rests on IMAP IDLE. This checks it against a real server:
/// the wait ends when mail arrives, a quiet wait ends by itself, and the
/// connection works afterwards both times.
#[tokio::test]
#[ignore = "needs GreenMail"]
async fn waiting_for_news_ends_when_mail_arrives() {
    use rustle_protocol::IdleEnd;
    let user = unique_user();
    deliver(&user, "First").await;
    wait_for_messages(&user, 1).await;

    let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
    assert!(c.can_idle().await.unwrap(), "the test server is expected to have IDLE");
    c.examine("INBOX").await.unwrap();

    let to = user.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        deliver(&to, "Second").await;
    });
    let (mut c, end) = tokio::time::timeout(Duration::from_secs(30), c.idle(Duration::from_secs(20)))
        .await
        .expect("the wait did not end when mail arrived")
        .unwrap();
    assert_eq!(end, IdleEnd::Changed);
    c.examine("INBOX").await.unwrap();
    assert_eq!(c.all_uids().await.unwrap().len(), 2);

    let (mut c, end) = c.idle(Duration::from_secs(1)).await.unwrap();
    assert_eq!(end, IdleEnd::Quiet);
    c.examine("INBOX").await.unwrap();
    assert_eq!(c.all_uids().await.unwrap().len(), 2);
    c.logout().await;
}

/// The whole chain on a real server: the engine syncs, then watches the inbox,
/// and mail that arrives later is stored and announced without another sync.
#[test]
#[ignore = "needs GreenMail"]
fn the_engine_announces_new_mail_by_itself() {
    use rustle_engine::{Command, Engine, EngineConfig, Event, WatchOptions};
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let user = unique_user();
    rt.block_on(async {
        deliver(&user, "Already there").await;
        wait_for_messages(&user, 1).await;
    });

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: user.clone(),
            provider: Provider::Custom,
            username: user.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &user).unwrap();
    let handle = Engine::start(EngineConfig {
        store: store.clone(),
        backend: Arc::new(ImapBackend),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), OAuthClients::default())),
        secrets,
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: Some(WatchOptions { idle_for: Duration::from_secs(2), ..Default::default() }),
    });
    let next = |what: &str| {
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(30), handle.events.recv()).await })
            .unwrap_or_else(|_| panic!("no event while waiting for {what}"))
            .unwrap()
    };

    handle.send(Command::SyncAccount(id));
    loop {
        match next("the first sync") {
            Event::SyncFinished { report, .. } => {
                assert_eq!(report.new_messages, 1);
                break;
            }
            Event::SyncFailed { error, .. } => panic!("sync failed: {error}"),
            _ => {}
        }
    }

    // Long enough for the watch to connect and for a quiet wait to end and start again.
    std::thread::sleep(Duration::from_secs(3));
    rt.block_on(deliver(&user, "Just in"));
    loop {
        match next("the new mail") {
            Event::NewMail { account, mail } => {
                assert_eq!(account, id);
                assert_eq!(mail.len(), 1);
                assert_eq!(mail[0].subject, "Just in");
                assert_eq!(mail[0].from, "sender@localhost");
                break;
            }
            Event::SyncFinished { .. } | Event::SyncFailed { .. } => panic!("no sync was asked for"),
            _ => {}
        }
    }
    let inbox = store.list_folders(id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    assert_eq!(inbox.total, 2);
    handle.shutdown();
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn headers_from_a_real_server_say_which_mail_has_a_file() {
    let user = unique_user();
    deliver(&user, "Plain").await;
    wait_for_messages(&user, 1).await;

    let with_file = b"From: billing@localhost\r\nTo: me@localhost\r\nSubject: Invoice\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nSee attached\r\n--b\r\nContent-Type: application/pdf; name=\"inv.pdf\"\r\nContent-Disposition: attachment; filename=\"inv.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";
    let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
    c.append("INBOX", with_file, &[]).await.unwrap();
    c.examine("INBOX").await.unwrap();
    let uids = c.all_uids().await.unwrap();
    let headers = c.fetch_headers(&uids).await.unwrap();
    c.logout().await;
    let clips: Vec<(&str, bool)> = headers.iter().map(|h| (h.subject.as_str(), h.has_attachments)).collect();
    assert_eq!(clips, [("Plain", false), ("Invoice", true)]);
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn headers_from_a_real_server_say_which_mail_a_reply_answers() {
    let user = unique_user();
    // The test server makes the mailbox when its first mail arrives.
    deliver(&user, "Hello").await;
    wait_for_messages(&user, 1).await;
    let plan = b"From: anna@localhost\r\nTo: me@localhost\r\nSubject: Plan\r\nMessage-ID: <plan@x.example>\r\n\r\nShall we?\r\n";
    // A long References header is folded over two lines, as mail programs do.
    let reply = b"From: bert@localhost\r\nTo: me@localhost\r\nSubject: Re: Plan\r\nMessage-ID: <reply@y.example>\r\nIn-Reply-To: <between@y.example>\r\nReferences: <plan@x.example>\r\n <between@y.example>\r\n\r\nYes.\r\n";
    let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
    c.append("INBOX", plan, &[]).await.unwrap();
    c.append("INBOX", reply, &[]).await.unwrap();
    c.examine("INBOX").await.unwrap();
    let uids = c.all_uids().await.unwrap();
    let headers = c.fetch_headers(&uids).await.unwrap();
    c.logout().await;
    assert_eq!(headers[1].message_id_header.as_deref(), Some("<plan@x.example>"));
    assert!(headers[1].references.is_empty());
    assert_eq!(headers[2].references, ["<plan@x.example>", "<between@y.example>"]);

    // Stored, the two are one conversation.
    let store = Store::open_in_memory().unwrap();
    let account = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: user.clone(),
            provider: Provider::Custom,
            username: user.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(rustle_domain::FolderRole::Inbox)).unwrap();
    store.upsert_messages(inbox, &headers).unwrap();
    let mut stored = store.list_messages(inbox, 10, 0).unwrap();
    stored.sort_by_key(|m| m.uid);
    assert_eq!(stored[1].thread, stored[2].thread, "Plan and its answer");
    assert_ne!(stored[0].thread, stored[1].thread, "Hello is on its own");
}

#[tokio::test]
#[ignore = "needs GreenMail"]
async fn folders_are_made_renamed_and_deleted_on_a_real_server() {
    use rustle_engine::FolderEdit;

    let user = unique_user();
    deliver(&user, "File me").await;
    wait_for_messages(&user, 1).await;
    let login = Credentials::Password(user.clone());
    let mut c = ImapConnection::connect(&imap(), &user, &login).await.unwrap();
    c.create_folder("Trash").await.unwrap();
    c.logout().await;

    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: user.clone(),
            provider: Provider::Custom,
            username: user.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &user).unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let account = store.get_account(id).unwrap();
    let opts = SyncOptions::default();
    let sync = || sync_account(&store, &ImapBackend, creds.as_ref(), &account, &opts);
    sync().await.unwrap();
    let server_folders = || {
        let user = user.clone();
        async move {
            let mut c = ImapConnection::connect(&imap(), &user, &Credentials::Password(user.clone())).await.unwrap();
            let mut paths: Vec<String> = c.list_folders().await.unwrap().into_iter().map(|f| f.path).collect();
            c.logout().await;
            paths.sort();
            paths
        }
    };
    let folder = |path: &str| store.list_folders(id).unwrap().into_iter().find(|f| f.path == path).unwrap();

    let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(ImapBackend), creds.clone());
    // A name with an accent goes over the wire in IMAP's own spelling.
    let made = pool.create_folder(id, None, "Privé").await.unwrap();
    let FolderEdit::Created { folder: private, .. } = made else { panic!("{made:?}") };
    assert_eq!(server_folders().await, ["INBOX", "Priv&AOk-", "Trash"]);
    assert_eq!(store.folder(private).unwrap().display_name(), "Privé");

    let message = store.list_messages(folder("INBOX").id, 10, 0).unwrap().remove(0);
    pool.move_messages(&[message.id], private).await.unwrap();
    pool.rename_folder(private, "Werk").await.unwrap();
    assert_eq!(server_folders().await, ["INBOX", "Trash", "Werk"]);
    sync().await.unwrap();
    assert_eq!(folder("Werk").id, private, "the sync sees the same folder under its new name");
    assert_eq!(folder("Werk").total, 1);

    let (_, edit, landed) = pool.delete_folder(private).await.unwrap();
    pool.close_all().await;
    assert_eq!(edit, FolderEdit::Deleted { name: "Werk".into(), messages: 1, to_trash: true });
    assert_eq!(landed, Some(folder("Trash").id));
    assert_eq!(server_folders().await, ["INBOX", "Trash"]);
    sync().await.unwrap();
    let in_trash = store.list_messages(folder("Trash").id, 10, 0).unwrap();
    assert_eq!(in_trash.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(), ["File me"]);
}

/// The whole way out with a real server: Send puts the mail in the outbox, the
/// worker sends it over SMTP, and the outbox is empty afterwards.
#[test]
#[ignore = "needs GreenMail"]
fn mail_sent_through_the_outbox_arrives_on_a_real_server() {
    use rustle_engine::{Command, Engine, EngineConfig, Event};
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (me, friend) = (unique_user(), unique_user());
    rt.block_on(async {
        deliver(&me, "Hello").await;
        wait_for_messages(&me, 1).await;
    });
    let store = Store::open_in_memory().unwrap();
    let id = store
        .insert_account(&AccountConfig {
            display_name: "Test".into(),
            email: me.clone(),
            provider: Provider::Custom,
            username: me.clone(),
            auth: AuthKind::Password,
            imap: imap(),
            smtp: smtp_server(),
        })
        .unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, &me).unwrap();
    let handle = Engine::start(EngineConfig {
        store: store.clone(),
        backend: Arc::new(ImapBackend),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), OAuthClients::default())),
        secrets,
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    let draft = rustle_domain::OutgoingDraft {
        to: vec![friend.clone()],
        subject: "Through the outbox".into(),
        body: "Plain words".into(),
        html: Some("<html><body><div>Plain <i>words</i></div></body></html>".into()),
        ..Default::default()
    };
    handle.send(Command::Send { account: id, draft, source: None });
    let mut seen = Vec::new();
    loop {
        let ev = rt
            .block_on(async { tokio::time::timeout(Duration::from_secs(30), handle.events.recv()).await })
            .expect("no answer from the engine")
            .unwrap();
        match &ev {
            Event::MessageSent { .. } => break,
            Event::SendFailed { error, .. } => panic!("not sent: {error}"),
            _ => seen.push(ev),
        }
    }
    assert!(matches!(seen[0], Event::SendQueued { .. }), "{seen:?}");
    assert!(store.outbox_list().unwrap().is_empty());
    rt.block_on(async {
        wait_for_messages(&friend, 1).await;
        let mut c = ImapConnection::connect(&imap(), &friend, &Credentials::Password(friend.clone())).await.unwrap();
        c.examine("INBOX").await.unwrap();
        let uids = c.all_uids().await.unwrap();
        let headers = c.fetch_headers(&uids).await.unwrap();
        assert_eq!(headers[0].subject, "Through the outbox");
        c.logout().await;
    });
    handle.shutdown();
}
