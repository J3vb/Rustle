//! The log files must never hold what is in someone's mail: not the subject,
//! not the text, not who wrote it, not the names of folders the user made. Logs are plain files next to the encrypted
//! database, so anything in them would undo the encryption.
//!
//! This walks a message through sync, opening, search, and sending, with every
//! log level switched on, and then reads every log line.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;
use std::time::Duration;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{FolderRole, OutgoingDraft, Provider};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Command, Engine, EngineConfig, EngineHandle, Event, SyncOptions};
use rustle_storage::Store;
use rustle_telemetry::{BufferLayer, LogBuffer};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const SUBJECT: &str = "Quartzsubject7781";
const TEXT: &str = "Bodytextmarker5521";
const SENDER: &str = "hiddenperson@example.org";
const REPLY_SUBJECT: &str = "Replysubject3390";
const REPLY_TEXT: &str = "Replytextmarker4417";
const RECIPIENT: &str = "otherperson@example.net";
/// A folder the user made: its name can be as private as a subject.
const OWN_FOLDER: &str = "Lawyerfolder6203";
/// A picked file that is gone by the time the mail is sent.
const PICKED_FILE: &str = "Diagnosis8815.pdf";

fn wait_for(handle: &EngineHandle, what: &str, mut found: impl FnMut(&Event) -> bool) {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(10), handle.events.recv())
                .await
                .unwrap_or_else(|_| panic!("no {what} event"))
                .unwrap();
            if found(&ev) {
                return;
            }
        }
    });
}

#[test]
fn mail_content_never_reaches_the_logs() {
    let logs = LogBuffer::new(100_000);
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("trace"))
        .with(BufferLayer::new(logs.clone()))
        .init();

    let store = Store::open_in_memory().unwrap();
    let id = store.insert_account(&preset(Provider::Custom, "me@example.com", "Me")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, "pw").unwrap();
    let server = FakeBackend::new();
    server.add_folder("INBOX", Some(FolderRole::Inbox));
    server.add_folder("Sent", Some(FolderRole::Sent));
    server.add_folder(OWN_FOLDER, None);
    server.deliver(OWN_FOLDER, "Other", "x@example.com", 1_700_000_000);
    let raw = format!(
        "From: Hidden Person <{SENDER}>\r\nTo: me@example.com\r\nSubject: {SUBJECT}\r\n\
         Message-ID: <abc@example.org>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{TEXT}\r\n"
    );
    server.deliver_with_raw("INBOX", SUBJECT, SENDER, 1_700_000_000, raw.into_bytes());

    let handle = Engine::start(EngineConfig {
        store: store.clone(),
        backend: Arc::new(server.clone()),
        credentials: Arc::new(StoredCredentials::new(secrets.clone(), OAuthClients::default())),
        secrets,
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAll);
    wait_for(&handle, "sync finished", |e| matches!(e, Event::SyncFinished { .. }));

    let inbox = store.list_folders(id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let message = store.list_messages(inbox.id, 10, 0).unwrap()[0].id;
    handle.send(Command::FetchBody(message));
    wait_for(&handle, "body ready", |e| matches!(e, Event::BodyReady { .. }));
    assert_eq!(store.search(TEXT, 10).unwrap().len(), 1, "the text was indexed");

    let draft = OutgoingDraft {
        to: vec![RECIPIENT.into()],
        subject: REPLY_SUBJECT.into(),
        body: REPLY_TEXT.into(),
        in_reply_to: Some("<abc@example.org>".into()),
        replying_to: Some(message),
        ..Default::default()
    };
    // Mail moved out of a folder the user made: the log says where it came from.
    let own = store.list_folders(id).unwrap().into_iter().find(|f| f.path == OWN_FOLDER).unwrap();
    let other = store.list_messages(own.id, 10, 0).unwrap()[0].id;
    handle.send(Command::Move { messages: vec![other], to: inbox.id });
    wait_for(&handle, "mail moved", |e| matches!(e, Event::Relocated { .. }));

    let with_file = OutgoingDraft { files: vec![PICKED_FILE.into()], ..draft.clone() };
    handle.send(Command::Send { account: id, draft: with_file.clone(), source: None });
    wait_for(&handle, "the refusal", |e| matches!(e, Event::SendFailed { error, .. } if error.contains(PICKED_FILE)));
    handle.send(Command::SaveDraftOnServer { account: id, draft: Box::new(with_file), token: "copy".into() });
    wait_for(&handle, "the draft copy failing", |e| matches!(e, Event::DraftCopyFailed));

    handle.send(Command::Send { account: id, draft, source: None });
    wait_for(&handle, "message sent", |e| matches!(e, Event::MessageSent { .. }));
    assert_eq!(server.sent().len(), 1);
    handle.shutdown();

    let entries = logs.snapshot();
    assert!(entries.len() > 20, "logging was on: {} lines", entries.len());
    for entry in entries {
        let line = format!("{} {} {} {}", entry.target, entry.spans, entry.message, entry.fields);
        for (name, marker) in [
            ("subject", SUBJECT),
            ("text", TEXT),
            ("sender", SENDER),
            ("reply subject", REPLY_SUBJECT),
            ("reply text", REPLY_TEXT),
            ("recipient", RECIPIENT),
            ("own folder name", OWN_FOLDER),
            ("picked file name", PICKED_FILE),
        ] {
            assert!(!line.contains(marker), "a {} line from {} holds the mail's {name}", entry.level, entry.target);
        }
    }
}
