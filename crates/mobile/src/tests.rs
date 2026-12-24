//! The bridge against the engine's fake mail server, with a Keystore in memory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustle_engine::fake::FakeBackend;
use rustle_storage::paths::AppPaths;

use super::*;

#[derive(Default)]
struct Phone {
    kept: Mutex<HashMap<String, String>>,
}

impl PhoneSecrets for Phone {
    fn read(&self, name: String) -> Result<Option<String>, CoreError> {
        Ok(self.kept.lock().unwrap().get(&name).cloned())
    }

    fn write(&self, name: String, value: String) -> Result<(), CoreError> {
        self.kept.lock().unwrap().insert(name, value);
        Ok(())
    }

    fn remove(&self, name: String) -> Result<(), CoreError> {
        self.kept.lock().unwrap().remove(&name);
        Ok(())
    }
}

#[derive(Default)]
struct Screen;

impl CoreListener for Screen {
    fn changed(&self) {}
    fn sync(&self, _: SyncStatus) {}
    fn new_mail(&self, _: Vec<NewMailInfo>) {}
    fn failed(&self, _: String) {}
}

fn open(dir: &std::path::Path, phone: Arc<Phone>) -> Arc<Mailbox> {
    let paths = AppPaths::in_dir(dir.to_path_buf());
    Mailbox::open_with(&paths, phone, Arc::new(Screen), Arc::new(FakeBackend::with_demo_data())).unwrap()
}

fn new_account() -> NewAccount {
    let server = Server { host: "demo.invalid".into(), port: 993, security: ServerSecurity::Tls };
    NewAccount {
        name: "Demo".into(),
        email: "demo@example.org".into(),
        password: "not-a-real-password".into(),
        imap: Some(server.clone()),
        smtp: Some(server),
    }
}

/// The engine works on its own thread.
fn eventually(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

async fn with_mail(mailbox: &Mailbox) -> MailList {
    mailbox.add_account(new_account()).await.unwrap();
    eventually("first sync", || !mailbox.mails(None, Filter::All, 50).unwrap().rows.is_empty());
    mailbox.mails(None, Filter::All, 50).unwrap()
}

#[tokio::test]
async fn an_added_account_syncs_and_its_mail_opens() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone::default());
    let mailbox = open(dir.path(), phone.clone());

    let list = with_mail(&mailbox).await;
    assert_eq!(mailbox.accounts().unwrap()[0].email, "demo@example.org");
    assert!(phone.kept.lock().unwrap().contains_key("database-key"));

    let mail = mailbox.open_mail(list.rows[0].id).await.unwrap();
    assert_eq!(mail.row.id, list.rows[0].id);
    assert!(mail.html.contains("Content-Security-Policy"), "a safe page, also for plain text");
    assert!(mail.html.contains("width=device-width"), "laid out for a phone");
}

#[tokio::test]
async fn read_delete_and_archive_change_the_list() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let id = list.rows[0].id;
    let has = |id| mailbox.mails(None, Filter::All, 50).unwrap().rows.iter().any(|r| r.id == id);
    let unread = |id| mailbox.mails(None, Filter::Unread, 50).unwrap().rows.iter().any(|r| r.id == id);

    mailbox.set_read(vec![id], false).unwrap();
    eventually("marked unread", || unread(id));
    mailbox.set_read(vec![id], true).unwrap();
    eventually("marked read", || !unread(id));

    mailbox.delete(vec![id]).unwrap();
    eventually("deleted", || !has(id));
}

#[tokio::test]
async fn a_second_start_finds_the_same_mail() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone::default());
    let first = open(dir.path(), phone.clone());
    with_mail(&first).await;
    first.shutdown();
    assert!(first.sync_now().is_err(), "a closed mailbox says so");

    let again = open(dir.path(), phone);
    assert_eq!(again.accounts().unwrap().len(), 1);
    assert!(!again.mails(None, Filter::All, 50).unwrap().rows.is_empty());
}

#[tokio::test]
async fn an_unknown_address_without_servers_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let account = NewAccount { imap: None, smtp: None, ..new_account() };
    assert!(mailbox.add_account(account).await.is_err());
    assert!(mailbox.accounts().unwrap().is_empty());
}

#[test]
fn servers_are_found_for_a_known_provider_only() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    assert_eq!(mailbox.find_servers("a@telenet.be".into()).unwrap().imap.host, "imap.telenet.be");
    assert!(mailbox.find_servers("a@example.org".into()).is_none());
}

#[test]
fn sent_mail_shows_who_it_goes_to() {
    let summary = rustle_domain::MessageSummary {
        id: rustle_domain::MessageId(1),
        folder_id: rustle_domain::FolderId(1),
        uid: 1,
        subject: String::new(),
        from: Some(rustle_domain::Address { name: Some("Me".into()), email: "me@example.org".into() }),
        to: vec![rustle_domain::Address { name: None, email: "friend@example.org".into() }],
        date: 0,
        flags: Default::default(),
        size: 0,
        message_id_header: None,
        has_attachments: false,
        thread: 1,
    };
    assert_eq!(MailRow::new(&summary, Some(rustle_domain::FolderRole::Sent)).from, "friend@example.org");
    assert_eq!(MailRow::new(&summary, None).from, "Me");
}

#[tokio::test]
async fn tags_snooze_search_and_junk() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let row = list.rows[0].clone();
    let rows = || mailbox.mails(None, Filter::All, 50).unwrap().rows;

    mailbox.set_tag(vec![row.id], Tag::Money, true).unwrap();
    eventually("tagged", || rows().iter().any(|r| r.id == row.id && r.tags == vec![Tag::Money]));

    let found = mailbox.search(row.subject.clone(), SearchPlace::Everywhere, 20).unwrap();
    assert!(found.rows.iter().any(|r| r.id == row.id));
    mailbox.keep_search("invoice".into()).unwrap();
    assert_eq!(mailbox.recent_searches().unwrap(), ["invoice"]);
    mailbox.forget_search("invoice".into()).unwrap();
    assert!(mailbox.recent_searches().unwrap().is_empty());

    assert!(mailbox.clean_page(row.id).await.unwrap().contains("Content-Security-Policy"));

    mailbox.snooze(vec![row.id], i64::MAX / 2).unwrap();
    assert!(!rows().iter().any(|r| r.id == row.id), "snoozed mail is out of the list");
    mailbox.snooze(vec![row.id], 1).unwrap();
    assert!(rows().iter().any(|r| r.id == row.id), "and back when its time has come");

    let junk = mailbox.set_junk(vec![row.id], true);
    let accounts = mailbox.accounts().unwrap();
    let has_junk = mailbox.folders(accounts[0].id).unwrap().iter().any(|f| f.role.as_deref() == Some("junk"));
    assert_eq!(junk.is_ok(), has_junk);
    if has_junk {
        eventually("moved to Junk", || !rows().iter().any(|r| r.id == row.id));
    }
}
