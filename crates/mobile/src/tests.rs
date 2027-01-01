//! The bridge against the engine's fake mail server, with a Keystore in memory.

use std::collections::HashMap;
use std::io::{Read, Write};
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
struct Screen {
    /// The sign-in pages the app was asked to show.
    pages: std::sync::Mutex<Vec<String>>,
    /// The subjects of the mail told as new.
    told: std::sync::Mutex<Vec<String>>,
}

impl CoreListener for Screen {
    fn changed(&self) {}
    fn sync(&self, _: SyncStatus) {}
    fn new_mail(&self, mail: Vec<NewMailInfo>) {
        self.told.lock().unwrap().extend(mail.into_iter().map(|m| m.subject));
    }
    fn failed(&self, _: String) {}
    fn open_browser(&self, url: String) -> bool {
        self.pages.lock().unwrap().push(url);
        true
    }
}

fn open(dir: &std::path::Path, phone: Arc<Phone>) -> Arc<Mailbox> {
    let paths = AppPaths::in_dir(dir.to_path_buf());
    Mailbox::open_with(&paths, phone, Arc::<Screen>::default(), Arc::new(FakeBackend::with_demo_data()), 500).unwrap()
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
async fn older_mail_comes_when_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path().to_path_buf());
    let backend = Arc::new(FakeBackend::with_demo_data());
    let mailbox = Mailbox::open_with(&paths, Arc::<Phone>::default(), Arc::<Screen>::default(), backend, 2).unwrap();
    mailbox.add_account(new_account()).await.unwrap();
    let all = || mailbox.mails(None, Filter::All, 500).unwrap();
    eventually("first sync", || !all().rows.is_empty() && !mailbox.status().running);
    let first = all();
    assert_eq!(first.rows.len(), 2);
    assert!(first.has_more, "the server has older mail, also for all inboxes together");

    mailbox.load_older(None).unwrap();
    eventually("the older mail", || all().rows.len() > 2);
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
async fn a_check_tells_about_new_mail_before_it_returns() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path().to_path_buf());
    let server = Arc::new(FakeBackend::with_demo_data());
    let screen = Arc::<Screen>::default();
    let mailbox = Mailbox::open_with(&paths, Arc::<Phone>::default(), screen.clone(), server.clone(), 500).unwrap();
    mailbox.check_mail().await.unwrap();

    with_mail(&mailbox).await;
    mailbox.check_mail().await.unwrap();
    assert!(screen.told.lock().unwrap().is_empty(), "the first sync announces nothing");

    server.deliver("INBOX", "Just in", "ann@example.org", 1_900_000_000);
    mailbox.check_mail().await.unwrap();
    assert_eq!(*screen.told.lock().unwrap(), ["Just in"]);

    mailbox.shutdown();
    assert!(mailbox.check_mail().await.is_err(), "a closed mailbox says so");
}

/// An account sent without its sign-in is nothing the phone failed to save.
#[test]
fn a_missing_sign_in_is_not_reported_to_the_computer_as_a_failure() {
    use rustle_transfer::{Bundle, MovedAccount, MovedClient};
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    mailbox.save_sign_in_ids(SignInProvider::Google, "phone-g".into(), None).unwrap();
    let config = |email: &str| rustle_domain::AccountConfig {
        display_name: "Demo".into(),
        email: email.into(),
        provider: rustle_domain::Provider::Gmail,
        imap: rustle_domain::ServerConfig {
            host: "imap.invalid".into(),
            port: 993,
            security: rustle_domain::Security::Tls,
        },
        smtp: rustle_domain::ServerConfig {
            host: "smtp.invalid".into(),
            port: 465,
            security: rustle_domain::Security::Tls,
        },
        auth: rustle_domain::AuthKind::OAuth2,
        username: email.into(),
    };
    mailbox.store.insert_account(&config("here@gmail.com")).unwrap();
    let account = MovedAccount {
        config: config("new@gmail.com"),
        signature: String::new(),
        aliases: Vec::new(),
        colour: None,
        secret: None,
    };
    let google = Some(MovedClient { client_id: "computer-g".into(), client_secret: None });
    let bundle = Bundle { accounts: vec![account], google, ..Default::default() };

    let (moved, failed) = mailbox.keep_moved(&bundle).unwrap();
    assert_eq!((moved.added, moved.missed.len()), (0, 1));
    assert!(!failed);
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

fn anna() -> Person {
    Person { name: Some("Anna".into()), address: "anna@example.org".into(), is_me: false }
}

#[tokio::test]
async fn a_draft_keeps_its_text_and_takes_in_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;

    let picked = dir.path().join("picked.txt");
    std::fs::write(&picked, "hello").unwrap();
    let mut draft = mailbox.new_draft(None).unwrap();
    draft.to = vec![anna()];
    draft.subject = "Plans".into();
    draft.text = "See you.\n".into();
    let path = Some(picked.to_string_lossy().into_owned());
    draft.files = vec![DraftFile { name: "picked.txt".into(), mime: String::new(), size: 5, path }];
    let id = mailbox.save_draft(draft.clone()).unwrap();
    std::fs::remove_file(&picked).unwrap();

    // Saved again the way the screen holds it after that: the file is with the core now.
    draft.id = Some(id);
    draft.files[0].path = None;
    assert_eq!(mailbox.save_draft(draft).unwrap(), id);
    let stored = mailbox.store.get_draft(rustle_domain::DraftId(id)).unwrap().unwrap().content;
    assert_eq!(stored.to, "Anna <anna@example.org>");
    assert_eq!(stored.body, "See you.\n");
    let parts = mailbox.store.draft_attachments(&stored.saved_attachments).unwrap();
    assert_eq!(parts[0].data, b"hello");

    mailbox.delete_draft(id).unwrap();
    assert!(mailbox.store.list_drafts().unwrap().is_empty());
}

#[tokio::test]
async fn a_sent_reply_waits_and_can_be_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;

    let mut draft = mailbox.answer(list.rows[0].id, Answer::Reply).await.unwrap();
    assert!(draft.subject.starts_with("Re:"), "{}", draft.subject);
    assert!(!draft.to.is_empty());
    assert!(draft.quote.as_ref().is_some_and(|q| q.text.contains("wrote:")));
    draft.text = "Fine by me.".into();
    let quote = draft.quote.as_ref().map(|q| q.text.clone()).unwrap();

    let sent = mailbox.send_draft(draft, 10).await.unwrap();
    assert!(mailbox.store.list_drafts().unwrap().is_empty(), "no draft any more");
    assert_eq!(mailbox.store.outbox_list().unwrap().len(), 1);

    let back = mailbox.take_back(sent).unwrap().expect("still waiting");
    assert_eq!(back.text, "Fine by me.");
    assert_eq!(back.quote.map(|q| q.text), Some(quote));
    assert!(mailbox.store.outbox_list().unwrap().is_empty());
    assert!(mailbox.take_back(sent).unwrap().is_none());
}

#[tokio::test]
async fn bold_words_and_links_are_kept_and_go_out_as_html() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;

    let mut draft = mailbox.answer(list.rows[0].id, Answer::Reply).await.unwrap();
    draft.text = "Here is the route.".into();
    let part = |start, end, bold, link| StyledPart { start, end, bold, italic: false, underline: false, link };
    draft.styled = vec![part(0, 4, true, None), part(8, 17, false, Some("https://example.org/r".into()))];
    let styled = draft.styled.clone();

    // Saved without going to the server, and read again from the store.
    let id = mailbox.save_draft(draft.clone()).unwrap();
    draft.id = Some(id);
    let sent = mailbox.send_draft(draft, 10).await.unwrap();
    let mail = mailbox.store.outbox_list().unwrap().remove(0).draft;
    assert!(mail.body.starts_with("Here is the route <https://example.org/r>."), "{}", mail.body);
    let html = mail.html.expect("has an HTML version");
    assert!(html.contains("<b>Here</b> is <a href=\"https://example.org/r\">the route</a>."), "{html}");
    assert!(html.contains("<blockquote"), "the quoted mail goes along: {html}");

    let back = mailbox.take_back(sent).unwrap().expect("still waiting");
    assert_eq!((back.text.as_str(), back.styled), ("Here is the route.", styled));
}

#[tokio::test]
async fn a_forgotten_file_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    mailbox.store.set_signature(rustle_domain::AccountId(1), "Attached Ltd.").unwrap();

    let mut draft = mailbox.answer(list.rows[0].id, Answer::Reply).await.unwrap();
    draft.quote = Some(crate::Quote { from: String::new(), text: "> see the attachment".into() });
    draft.text = format!("Fine by me.{}", draft.text);
    assert!(draft.text.contains("Attached Ltd."));
    assert!(!mailbox.forgets_file(draft.clone()).unwrap(), "only the signature and the quote name one");
    draft.text = format!("Zie bijlage.\n{}", draft.text);
    assert!(mailbox.forgets_file(draft.clone()).unwrap());
    draft.files = vec![DraftFile { name: "a.txt".into(), mime: String::new(), size: 1, path: None }];
    assert!(!mailbox.forgets_file(draft).unwrap());
}

#[tokio::test]
async fn a_mail_without_a_good_address_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;

    let mut draft = mailbox.new_draft(None).unwrap();
    assert!(mailbox.send_draft(draft.clone(), 10).await.unwrap_err().to_string().contains("recipient"));
    draft.to = vec![Person { name: None, address: "anna".into(), is_me: false }];
    assert!(mailbox.send_draft(draft, 10).await.unwrap_err().to_string().contains("anna"));
    assert!(mailbox.store.list_drafts().unwrap().is_empty());
}

#[tokio::test]
async fn a_forward_takes_the_files_of_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let with_files = mailbox.mails(None, Filter::HasFiles, 50).unwrap().rows[0].id;

    let mut draft = mailbox.answer(with_files, Answer::Forward).await.unwrap();
    assert!(!draft.files.is_empty() && draft.files.iter().all(|f| f.path.is_none()));
    draft.to = vec![anna()];
    let names: Vec<_> = draft.files.iter().map(|f| f.name.clone()).collect();
    let id = mailbox.save_draft(draft).unwrap();
    let stored = mailbox.store.get_draft(rustle_domain::DraftId(id)).unwrap().unwrap().content;
    let kept: Vec<_> = stored.saved_attachments.iter().map(|a| a.filename.clone()).collect();
    assert_eq!(kept, names);
}

#[tokio::test]
async fn a_file_of_a_mail_is_written_where_the_app_asks() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let mail = mailbox.mails(None, Filter::HasFiles, 50).unwrap().rows[0].id;
    let file = mailbox.open_mail(mail).await.unwrap().files.remove(0);

    let to = dir.path().join("saved");
    let path = to.to_string_lossy().into_owned();
    mailbox.save_file(mail, file.index, path.clone()).await.unwrap();
    assert_eq!(std::fs::metadata(&to).unwrap().len(), file.size);

    assert!(mailbox.save_file(mail, 99, path).await.is_err(), "no such file");
    let nowhere = dir.path().join("missing").join("saved");
    assert!(mailbox.save_file(mail, file.index, nowhere.to_string_lossy().into_owned()).await.is_err());
    assert!(!nowhere.exists());
}

#[tokio::test]
async fn a_saved_draft_opens_again_from_the_drafts_folder() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let mut draft = mailbox.new_draft(None).unwrap();
    draft.to = vec![anna()];
    draft.subject = "Kept for later".into();
    let id = mailbox.save_draft(draft).unwrap();

    let account = mailbox.accounts().unwrap()[0].id;
    let drafts = mailbox.folders(account).unwrap().into_iter().find(|f| f.role.as_deref() == Some("drafts"));
    let drafts = drafts.unwrap().id;
    let copy = || {
        let rows = mailbox.mails(Some(drafts), Filter::All, 50).unwrap().rows;
        rows.into_iter().find(|m| m.subject == "Kept for later")
    };
    eventually("the copy on the server", || copy().is_some());

    let opened = mailbox.open_draft(copy().unwrap().id).await.unwrap();
    assert_eq!(opened.id, Some(id));
    assert_eq!(opened.to[0].address, "anna@example.org");
}

#[tokio::test]
async fn mail_that_cannot_go_out_is_a_draft_again() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let mut draft = mailbox.new_draft(None).unwrap();
    draft.to = vec![anna()];
    draft.subject = "Stuck".into();
    let sent = rustle_domain::OutboxId(mailbox.send_draft(draft, 10).await.unwrap());
    mailbox.store.outbox_failed(sent, rustle_domain::OutboxState::Stopped, "refused", 0).unwrap();

    mailbox.bring_back_stopped().unwrap();
    assert!(mailbox.store.outbox_list().unwrap().is_empty());
    let drafts = mailbox.store.list_drafts().unwrap();
    assert_eq!(drafts[0].content.subject, "Stuck");
    assert!(drafts[0].content.server_token.is_some(), "its copy goes to the Drafts folder");
}

/// Review 1 Jan 2027: after Undo the draft was on this phone only, where no screen lists it.
#[tokio::test]
async fn a_mail_taken_back_is_in_drafts_again() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let mut draft = mailbox.new_draft(None).unwrap();
    draft.to = vec![anna()];
    draft.subject = "Not yet".into();
    let sent = mailbox.send_draft(draft, 10).await.unwrap();

    mailbox.take_back(sent).unwrap().expect("still waiting");
    let drafts = drafts_folder(&mailbox);
    let there = || mailbox.mails(Some(drafts), Filter::All, 50).unwrap().rows.iter().any(|m| m.subject == "Not yet");
    eventually("the copy on the server", there);
}

fn drafts_folder(mailbox: &Mailbox) -> i64 {
    let account = mailbox.accounts().unwrap()[0].id;
    let folders = mailbox.folders(account).unwrap();
    folders.into_iter().find(|f| f.role.as_deref() == Some("drafts")).unwrap().id
}

/// Review 1 Jan 2027: refused while closing, the mail left the outbox and was never uploaded.
#[tokio::test]
async fn mail_refused_while_closing_comes_back_at_the_next_start() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone::default());
    let mailbox = open(dir.path(), phone.clone());
    with_mail(&mailbox).await;
    let mut draft = mailbox.new_draft(None).unwrap();
    draft.to = vec![anna()];
    draft.subject = "Stuck".into();
    let sent = rustle_domain::OutboxId(mailbox.send_draft(draft, 10).await.unwrap());
    mailbox.shutdown();
    mailbox.store.outbox_failed(sent, rustle_domain::OutboxState::Stopped, "refused", 0).unwrap();

    mailbox.bring_back_stopped().unwrap();
    assert_eq!(mailbox.store.outbox_list().unwrap().len(), 1, "left for the next start");
    drop(mailbox);

    let again = open(dir.path(), phone);
    assert!(again.store.outbox_list().unwrap().is_empty());
    assert_eq!(again.store.list_drafts().unwrap()[0].content.subject, "Stuck");
}

/// Review 1 Jan 2027: the background check closed the mailbox while mail was still going out.
#[tokio::test]
async fn a_check_waits_for_the_outbox() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let mut draft = mailbox.new_draft(None).unwrap();
    draft.to = vec![anna()];
    mailbox.send_draft(draft, 3).await.unwrap();

    tokio::time::timeout(Duration::from_secs(20), mailbox.check_mail()).await.unwrap().unwrap();
    assert!(mailbox.store.outbox_list().unwrap().is_empty());
}

/// Review 1 Jan 2027: another From kept the first account's signature and alias.
#[tokio::test]
async fn another_sender_takes_its_own_signature_and_no_alias() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let first = mailbox.accounts().unwrap()[0].id;
    let config = rustle_accounts::preset(rustle_domain::Provider::Gmail, "me@gmail.com", "Me");
    let second = mailbox.store.insert_account(&config).unwrap().0;
    mailbox.set_account_signature(first, "Work".into()).unwrap();
    mailbox.set_account_signature(second, "Home".into()).unwrap();
    let opened = mailbox.open_mail(list.rows[0].id).await.unwrap();
    let alias = rustle_domain::Address { name: None, email: opened.to[0].address.clone() };
    mailbox.store.set_aliases(rustle_domain::AccountId(first), &[alias]).unwrap();

    let mut draft = mailbox.answer(list.rows[0].id, Answer::Reply).await.unwrap();
    draft.text = format!("Hi{}", draft.text);
    draft.styled = vec![StyledPart { start: 0, end: 2, bold: true, italic: false, underline: false, link: None }];
    let stored = |id| mailbox.store.get_draft(rustle_domain::DraftId(id)).unwrap().unwrap().content;
    draft.id = Some(mailbox.save_draft(draft.clone()).unwrap());
    assert!(stored(draft.id.unwrap()).from.is_some(), "answered from the alias");

    let changed = mailbox.change_from(draft.clone(), second).unwrap();
    assert_eq!(changed.account, second);
    assert_eq!(changed.text, "Hi\n\n-- \nHome");
    assert_eq!(changed.styled, draft.styled);
    let id = mailbox.save_draft(changed.clone()).unwrap();
    assert!(stored(id).from.is_none());
    assert_eq!(stored(id).server_account, Some(rustle_domain::AccountId(second)), "the server copy moved");

    let back = mailbox.change_from(changed, first).unwrap();
    assert_eq!(back.text, "Hi\n\n-- \nWork");
    assert!(stored(mailbox.save_draft(back).unwrap()).from.is_some(), "the alias again");
}

/// Review 1 Jan 2027: a draft started elsewhere lost its alias and its conversation.
#[tokio::test]
async fn a_draft_from_elsewhere_keeps_its_alias_and_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let account = rustle_domain::AccountId(mailbox.accounts().unwrap()[0].id);
    let mail = list.rows[0].id;
    let summary = mailbox.store.message_summary(rustle_domain::MessageId(mail)).unwrap().unwrap();
    let alias = summary.from.unwrap();
    mailbox.store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
    let raw = b"Message-ID: <d@x.test>\r\nIn-Reply-To: <b@x.test>\r\n\
        References: <a@x.test> <b@x.test>\r\nSubject: Re: plans\r\n\r\nYes.\r\n";
    mailbox.store.save_body(rustle_domain::MessageId(mail), raw).unwrap();

    let mut draft = mailbox.open_draft(mail).await.unwrap();
    draft.to = vec![anna()];
    let id = mailbox.save_draft(draft).unwrap();
    let content = mailbox.store.get_draft(rustle_domain::DraftId(id)).unwrap().unwrap().content;
    assert_eq!(content.from.map(|a| a.email), Some(alias.email));
    assert_eq!(content.in_reply_to.as_deref(), Some("<b@x.test>"));
    assert_eq!(content.references, ["<a@x.test>", "<b@x.test>"]);
}

/// Review 1 Jan 2027: Throw away left an unchanged draft from elsewhere in Drafts.
#[tokio::test]
async fn throwing_away_a_draft_from_elsewhere_moves_it_to_trash() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let mail = list.rows[0].id;
    let draft = mailbox.open_draft(mail).await.unwrap();

    mailbox.throw_away_original(draft).unwrap();
    eventually("gone", || !mailbox.mails(None, Filter::All, 50).unwrap().rows.iter().any(|r| r.id == mail));
}

#[tokio::test]
async fn an_account_gets_another_name_colour_and_servers() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone::default());
    let mailbox = open(dir.path(), phone.clone());
    let id = mailbox.add_account(new_account()).await.unwrap();
    let now = || mailbox.accounts().unwrap().remove(0);
    assert!(now().password && now().servers.is_some_and(|s| s.imap.host == "demo.invalid"));

    mailbox.set_account_name(id, "Alex".into()).unwrap();
    mailbox.set_account_colour(id, "Teal".into()).unwrap();
    assert_eq!((now().name.as_str(), now().colour.as_deref()), ("Alex", Some("Teal")));

    assert!(mailbox.sign_in(id, String::new(), None).await.is_err(), "no password, no sign-in");
    let new = Server { host: "new.invalid".into(), port: 993, security: ServerSecurity::Tls };
    let servers = Servers { imap: new.clone(), smtp: new };
    // Made while the test runs, so nothing that looks like a password is in the code.
    let password = Instant::now().elapsed().as_nanos().to_string() + &std::process::id().to_string();
    mailbox.sign_in(id, password.clone(), Some(servers)).await.unwrap();
    assert_eq!(now().servers.unwrap().imap.host, "new.invalid");
    assert!(phone.kept.lock().unwrap().values().any(|v| v.contains(&password)));
}

#[tokio::test]
async fn the_servers_of_a_known_provider_stay() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let account = NewAccount { email: "demo@telenet.be".into(), imap: None, smtp: None, ..new_account() };
    mailbox.add_account(account).await.unwrap();
    let account = mailbox.accounts().unwrap().remove(0);
    assert!(account.password && account.servers.is_none());
}

#[tokio::test]
async fn a_removed_account_leaves_nothing_behind() {
    let dir = tempfile::tempdir().unwrap();
    let phone = Arc::new(Phone::default());
    let mailbox = open(dir.path(), phone.clone());
    with_mail(&mailbox).await;
    let id = mailbox.accounts().unwrap()[0].id;
    let secrets = || phone.kept.lock().unwrap().keys().filter(|k| k.starts_with("account-")).count();
    assert_eq!(secrets(), 1);

    mailbox.remove_account(id).await.unwrap();
    assert!(mailbox.accounts().unwrap().is_empty());
    assert!(mailbox.mails(None, Filter::All, 50).unwrap().rows.is_empty());
    assert!(!mailbox.status().running);
    assert_eq!(secrets(), 0);
    assert!(mailbox.remove_account(id).await.is_err(), "it is gone already");
}

mod from_the_computer {
    use std::net::Ipv4Addr;

    use rustle_domain::{Provider, Secret};
    use rustle_transfer::{Bundle, Limits, LocalNet, MovedAccount, MovedSecret, Offer};

    use super::*;

    const HERE: LocalNet = LocalNet { address: Ipv4Addr::LOCALHOST, netmask: Ipv4Addr::new(255, 0, 0, 0) };

    fn bundle() -> Bundle {
        let account = |email: &str, secret: Option<&str>| MovedAccount {
            config: rustle_accounts::preset(Provider::Telenet, email, "Demo"),
            signature: "Groeten".into(),
            aliases: vec![],
            colour: Some("Teal".into()),
            secret: secret.map(|s| MovedSecret::Password(Secret::new(s))),
        };
        Bundle {
            accounts: vec![account("moved@telenet.be", Some("not-a-real-password")), account("bare@telenet.be", None)],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn accounts_come_over_with_password_signature_and_colour() {
        let dir = tempfile::tempdir().unwrap();
        let phone = Arc::new(Phone::default());
        let mailbox = open(dir.path(), phone.clone());

        let offer = Offer::open_on(&[HERE], Limits::default()).await.unwrap();
        let qr = offer.qr().expose().to_string();
        let computer = async {
            let phone = offer.phone().await.unwrap();
            let shown = phone.code().spaced();
            phone.send(&bundle()).await.unwrap();
            shown
        };
        let app = async {
            let link = mailbox.clone().scan_computer(qr).await.unwrap();
            (link.code(), link.receive().await.unwrap())
        };
        let (on_computer, (on_phone, moved)) = tokio::join!(computer, app);

        assert_eq!(on_computer, on_phone);
        assert_eq!(moved.added, 1);
        assert!(moved.missed[0].starts_with("bare@telenet.be"), "{:?}", moved.missed);
        let accounts = mailbox.accounts().unwrap();
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].colour.as_deref(), Some("Teal"));
        let id = rustle_domain::AccountId(accounts[0].id);
        assert_eq!(mailbox.store.signature(id).unwrap(), "Groeten");
        let kept = phone.kept.lock().unwrap();
        assert!(kept.values().any(|v| v == "not-a-real-password"), "the password is in the Keystore");
    }

    #[tokio::test]
    async fn hanging_up_stops_a_phone_that_waits() {
        let dir = tempfile::tempdir().unwrap();
        let mailbox = open(dir.path(), Arc::default());
        let offer = Offer::open_on(&[HERE], Limits::default()).await.unwrap();
        let qr = offer.qr().expose().to_string();
        let (computer, link) = tokio::join!(offer.phone(), mailbox.clone().scan_computer(qr));
        let (_computer, link) = (computer.unwrap(), link.unwrap());

        let waiting = link.receive();
        link.cancel();
        assert!(waiting.await.is_err());
        assert!(mailbox.accounts().unwrap().is_empty());
    }
}

#[tokio::test]
async fn signing_in_opens_the_phones_browser_and_hears_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let screen = Arc::<Screen>::default();
    let paths = AppPaths::in_dir(dir.path().to_path_buf());
    let server = Arc::new(FakeBackend::with_demo_data());
    let mailbox = Mailbox::open_with(&paths, Arc::<Phone>::default(), screen.clone(), server, 500).unwrap();
    let sign_in = || mailbox.add_signed_in(SignInProvider::Google, "me@gmail.com".into(), "Me".into());

    assert!(!mailbox.has_sign_in_ids(SignInProvider::Google).unwrap());
    assert!(sign_in().await.unwrap_err().to_string().contains("app registration"));
    assert!(mailbox.save_sign_in_ids(SignInProvider::Google, "  ".into(), None).is_err());
    mailbox.save_sign_in_ids(SignInProvider::Google, "made-up-id".into(), Some(String::new())).unwrap();
    assert!(mailbox.has_sign_in_ids(SignInProvider::Google).unwrap());
    assert!(!mailbox.has_sign_in_ids(SignInProvider::Microsoft).unwrap());

    // The "browser": refuse on the provider's page, which comes back to the app.
    let pages = screen.clone();
    let browser = std::thread::spawn(move || {
        eventually("the sign-in page", || !pages.pages.lock().unwrap().is_empty());
        let page = url::Url::parse(&pages.pages.lock().unwrap()[0]).unwrap();
        let value = |key: &str| page.query_pairs().find(|(k, _)| k == key).unwrap().1.into_owned();
        assert_eq!(value("client_id"), "made-up-id");
        let back = url::Url::parse(&value("redirect_uri")).unwrap();
        let mut line = std::net::TcpStream::connect(("127.0.0.1", back.port().unwrap())).unwrap();
        write!(line, "GET /?error=access_denied&state={} HTTP/1.1\r\n\r\n", value("state")).unwrap();
        let mut answer = String::new();
        let _ = line.read_to_string(&mut answer);
    });
    let error = sign_in().await.unwrap_err().to_string();
    assert!(error.contains("access_denied"), "{error}");
    browser.join().unwrap();
    assert!(mailbox.accounts().unwrap().is_empty());
}

#[tokio::test]
async fn mail_is_there_before_it_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    eventually("every small mail downloaded", || {
        mailbox.store.messages_without_body(crate::mailbox::FETCH_AHEAD).unwrap().is_empty()
    });
    let newest = mailbox.mails(None, Filter::All, 1).unwrap().rows[0].id;
    assert!(mailbox.store.has_body(rustle_domain::MessageId(newest)).unwrap());
}

#[tokio::test]
async fn giving_up_the_browser_sign_in_lets_the_next_one_start_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let screen = Arc::<Screen>::default();
    let paths = AppPaths::in_dir(dir.path().to_path_buf());
    let server = Arc::new(FakeBackend::with_demo_data());
    let mailbox = Mailbox::open_with(&paths, Arc::<Phone>::default(), screen.clone(), server, 500).unwrap();
    mailbox.save_sign_in_ids(SignInProvider::Microsoft, "made-up-id".into(), None).unwrap();
    let port = |nth: usize| {
        let page = url::Url::parse(&screen.pages.lock().unwrap()[nth]).unwrap();
        let back = page.query_pairs().find(|(k, _)| k == "redirect_uri").unwrap().1.into_owned();
        url::Url::parse(&back).unwrap().port().unwrap()
    };

    for nth in 0..2 {
        let attempt = mailbox.add_signed_in(SignInProvider::Microsoft, "me@outlook.com".into(), String::new());
        let mut attempt = std::pin::pin!(attempt);
        while screen.pages.lock().unwrap().len() <= nth {
            let waited = tokio::time::timeout(std::time::Duration::from_millis(20), attempt.as_mut()).await;
            assert!(waited.is_err(), "still waiting for the browser");
        }
        // Leaving the block drops the call, as a cancelled coroutine does.
    }
    for nth in 0..2 {
        let gone = port(nth);
        eventually("the old listener closed", || std::net::TcpStream::connect(("127.0.0.1", gone)).is_err());
    }
}

#[tokio::test]
async fn without_an_undo_time_the_mail_leaves_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let mut draft = mailbox.answer(list.rows[0].id, Answer::Reply).await.unwrap();
    draft.text = "Now.".into();

    let sent = mailbox.send_draft(draft, 0).await.unwrap();
    eventually("sent", || mailbox.store.outbox_list().unwrap().is_empty());
    assert!(mailbox.take_back(sent).unwrap().is_none());
}

#[tokio::test]
async fn a_signature_can_be_set_and_goes_under_new_mail() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let account = mailbox.accounts().unwrap()[0].id;

    mailbox.set_account_signature(account, "Groeten,\nJeroen\n".into()).unwrap();
    assert_eq!(mailbox.accounts().unwrap()[0].signature, "Groeten,\nJeroen");
    assert!(mailbox.new_draft(Some(account)).unwrap().text.contains("Groeten,\nJeroen"));

    mailbox.set_account_signature(account, String::new()).unwrap();
    assert_eq!(mailbox.accounts().unwrap()[0].signature, "");
}

#[tokio::test]
async fn the_list_shows_the_start_of_a_mail_that_is_on_the_phone() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    let list = with_mail(&mailbox).await;
    let id = list.rows[0].id;
    mailbox.open_mail(id).await.unwrap();

    eventually("the text is indexed", || {
        mailbox.mails(None, Filter::All, 50).unwrap().rows.iter().any(|r| r.id == id && !r.preview.is_empty())
    });
}

#[test]
fn a_preview_is_one_line_without_quotes_and_file_names() {
    use crate::mailbox::preview_of;
    assert_eq!(preview_of("Hi  there,\n\n> old text\nsee you\u{1e}\nplan.pdf"), "Hi there, see you");
    assert_eq!(preview_of(&"é".repeat(500)).chars().count(), 200);
    assert_eq!(preview_of(&"ab ".repeat(500)).chars().count(), 200);
    assert_eq!(preview_of(""), "");
}

#[tokio::test]
async fn a_scam_mail_says_why_and_its_lying_link_is_held_back() {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path().to_path_buf());
    let server = Arc::new(FakeBackend::with_demo_data());
    let mailbox =
        Mailbox::open_with(&paths, Arc::<Phone>::default(), Arc::<Screen>::default(), server.clone(), 500).unwrap();
    with_mail(&mailbox).await;
    let raw = concat!(
        "From: Parcel <delivery@parcel-help.example>\r\n",
        "To: demo@example.org\r\n",
        "Subject: Your parcel\r\n",
        "MIME-Version: 1.0\r\n",
        "Content-Type: text/html; charset=utf-8\r\n\r\n",
        "<a href=\"https://pay-now.example/x\">www.bank.example</a> <a href=\"https://fine.example/\">our site</a>\r\n",
    );
    server.deliver_with_raw("INBOX", "Your parcel", "delivery@parcel-help.example", now(), raw.as_bytes().to_vec());
    mailbox.sync_now().unwrap();
    let find = || mailbox.mails(None, Filter::All, 50).unwrap().rows.into_iter().find(|r| r.subject == "Your parcel");
    eventually("the scam mail", || find().is_some());
    let id = find().unwrap().id;

    let mail = mailbox.open_mail(id).await.unwrap();
    assert!(mail.scam.iter().any(|why| why.contains("pay-now.example")), "{:?}", mail.scam);

    let lying = mailbox.check_link(id, "https://pay-now.example/x".into()).await.unwrap();
    assert_eq!(lying.site, "pay-now.example");
    assert_eq!(lying.address.as_deref(), Some("https://pay-now.example/x"));
    assert!(!lying.reasons.is_empty());

    let fine = mailbox.check_link(id, "https://fine.example/".into()).await.unwrap();
    assert!(fine.reasons.is_empty(), "{:?}", fine.reasons);

    // Also after another mail was opened, as when the reader swipes on.
    let other = mailbox.mails(None, Filter::All, 50).unwrap().rows.into_iter().find(|r| r.id != id).unwrap().id;
    mailbox.open_mail(other).await.unwrap();
    assert!(!mailbox.check_link(id, "https://pay-now.example/x".into()).await.unwrap().reasons.is_empty());

    let mail_to = mailbox.check_link(id, "mailto:anna@example.org".into()).await.unwrap();
    assert_eq!(mail_to.address.as_deref(), Some("mailto:anna@example.org"));
}

#[tokio::test]
async fn signing_in_again_is_for_browser_accounts_only() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let account = &mailbox.accounts().unwrap()[0];
    assert!(!account.needs_sign_in);
    let error = mailbox.sign_in_again(account.id).await.unwrap_err().to_string();
    assert!(error.contains("password"), "{error}");
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

#[tokio::test]
async fn a_refused_login_is_marked_on_its_account() {
    let dir = tempfile::tempdir().unwrap();
    let mailbox = open(dir.path(), Arc::default());
    with_mail(&mailbox).await;
    let account = rustle_domain::AccountId(mailbox.accounts().unwrap()[0].id);

    mailbox.events.handle(rustle_engine::Event::SyncFailed { account, error: "refused".into(), needs_sign_in: true });
    assert!(mailbox.accounts().unwrap()[0].needs_sign_in);
    mailbox.events.handle(rustle_engine::Event::SyncFinished { account, report: Default::default() });
    assert!(!mailbox.accounts().unwrap()[0].needs_sign_in);
}

#[tokio::test]
async fn signing_in_again_that_is_refused_keeps_the_account_and_its_mail() {
    let dir = tempfile::tempdir().unwrap();
    let screen = Arc::<Screen>::default();
    let paths = AppPaths::in_dir(dir.path().to_path_buf());
    let server = Arc::new(FakeBackend::with_demo_data());
    let mailbox = Mailbox::open_with(&paths, Arc::<Phone>::default(), screen.clone(), server, 500).unwrap();
    mailbox.save_sign_in_ids(SignInProvider::Google, "made-up-id".into(), None).unwrap();
    let mut config = rustle_accounts::preset(rustle_domain::Provider::Gmail, "me@gmail.com", "Me");
    config.auth = rustle_domain::AuthKind::OAuth2;
    let id = mailbox.store.insert_account(&config).unwrap().0;

    let pages = screen.clone();
    let browser = std::thread::spawn(move || {
        eventually("the sign-in page", || !pages.pages.lock().unwrap().is_empty());
        let page = url::Url::parse(&pages.pages.lock().unwrap()[0]).unwrap();
        let value = |key: &str| page.query_pairs().find(|(k, _)| k == key).unwrap().1.into_owned();
        let back = url::Url::parse(&value("redirect_uri")).unwrap();
        let mut line = std::net::TcpStream::connect(("127.0.0.1", back.port().unwrap())).unwrap();
        write!(line, "GET /?error=access_denied&state={} HTTP/1.1\r\n\r\n", value("state")).unwrap();
        let mut answer = String::new();
        let _ = line.read_to_string(&mut answer);
    });
    let error = mailbox.sign_in_again(id).await.unwrap_err().to_string();
    assert!(error.contains("access_denied"), "{error}");
    browser.join().unwrap();
    assert_eq!(mailbox.accounts().unwrap().len(), 1);
}
