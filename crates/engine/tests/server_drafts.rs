//! Feature list: "Drafts saved to the server Drafts folder". A draft kept on this
//! computer also goes to the server's Drafts folder; a newer version replaces the
//! old copy, and sending or discarding removes it.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::sync::Arc;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{FolderRole, OutgoingDraft, Provider};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{SessionPool, SyncOptions, sync_account};
use rustle_storage::Store;

struct Setup {
    store: Store,
    server: FakeBackend,
    pool: SessionPool,
    account: rustle_domain::Account,
    creds: Arc<StoredCredentials>,
}

async fn setup(with_drafts: bool) -> Setup {
    let _ = tracing_subscriber::fmt().with_test_writer().with_env_filter("debug").try_init();
    let store = Store::open_in_memory().unwrap();
    let id = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(id, SecretKind::Password, "pw").unwrap();
    let server = FakeBackend::new();
    server.add_folder("INBOX", Some(FolderRole::Inbox));
    if with_drafts {
        server.add_folder("Drafts", Some(FolderRole::Drafts));
    }
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let account = store.get_account(id).unwrap();
    sync_account(&store, &server, creds.as_ref(), &account, &SyncOptions::default()).await.unwrap();
    let pool = SessionPool::new(store.clone(), Arc::new(server.clone()), creds.clone());
    Setup { store, server, pool, account, creds }
}

fn draft(subject: &str) -> OutgoingDraft {
    OutgoingDraft { subject: subject.into(), body: "Half written".into(), ..Default::default() }
}

fn subjects(s: &Setup) -> Vec<String> {
    s.server
        .uids("Drafts")
        .into_iter()
        .map(|u| {
            let raw = s.server.raw("Drafts", u).unwrap();
            rustle_protocol::headers::parse(&raw).subject
        })
        .collect()
}

#[tokio::test]
async fn a_draft_goes_to_the_drafts_folder_and_a_newer_version_replaces_it() {
    let s = setup(true).await;
    let id = s.account.id;
    s.pool.save_draft_on_server(id, draft("Plans"), "tok12345".into()).await.unwrap();
    assert_eq!(subjects(&s), ["Plans"], "no recipients yet is fine for a draft");
    let uid = s.server.uids("Drafts")[0];
    let flags = s.server.flags("Drafts", uid).unwrap();
    assert!(flags.draft && flags.seen, "{flags:?}");

    s.pool.save_draft_on_server(id, draft("Plans for Friday"), "tok12345".into()).await.unwrap();
    assert_eq!(subjects(&s), ["Plans for Friday"], "the old copy is gone");

    // Another draft has a mark of its own and stays.
    let other = OutgoingDraft { to: vec!["anna@example.be".into()], ..draft("Other") };
    s.pool.save_draft_on_server(id, other, "other999".into()).await.unwrap();
    assert_eq!(subjects(&s), ["Plans for Friday", "Other"]);

    // Sent or thrown away: its copy goes.
    s.pool.delete_draft_on_server(id, "tok12345".into()).await.unwrap();
    assert_eq!(subjects(&s), ["Other"]);
    s.pool.delete_draft_on_server(id, "tok12345".into()).await.unwrap();

    // A sync shows the copy in the Drafts folder here too.
    sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await.unwrap();
    let drafts = s.store.list_folders(id).unwrap().into_iter().find(|f| f.path == "Drafts").unwrap();
    let here = s.store.list_messages(drafts.id, 10, 0).unwrap();
    assert_eq!(here.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(), ["Other"]);
}

#[tokio::test]
async fn without_a_drafts_folder_or_with_a_strange_mark_nothing_goes_out() {
    let s = setup(false).await;
    s.pool.save_draft_on_server(s.account.id, draft("Plans"), "tok12345".into()).await.unwrap();
    assert!(!s.server.has_folder("Drafts"));

    let s = setup(true).await;
    let sneaky = "x\" OR ALL".to_string();
    assert!(s.pool.save_draft_on_server(s.account.id, draft("Plans"), sneaky.clone()).await.is_err());
    assert!(s.pool.delete_draft_on_server(s.account.id, sneaky).await.is_err());
    assert!(s.server.uids("Drafts").is_empty());
}

/// Review finding: without UIDPLUS an expunge empties every message marked deleted in
/// the folder, also ones another mail program marked. There the old copy is only marked.
#[tokio::test]
async fn without_uidplus_the_old_copy_is_only_marked_deleted() {
    let s = setup(true).await;
    let id = s.account.id;
    s.server.without_uidplus(true);
    s.pool.save_draft_on_server(id, draft("Theirs"), "theirs99".into()).await.unwrap();
    let theirs = s.server.uids("Drafts")[0];
    let mut marked = s.server.flags("Drafts", theirs).unwrap();
    marked.deleted = true;
    s.server.set_flags("Drafts", theirs, marked);

    s.pool.save_draft_on_server(id, draft("Plans"), "tok12345".into()).await.unwrap();
    s.pool.save_draft_on_server(id, draft("Plans for Friday"), "tok12345".into()).await.unwrap();
    let uids = s.server.uids("Drafts");
    assert_eq!(uids.len(), 3, "nothing was expunged: {:?}", subjects(&s));
    assert!(s.server.flags("Drafts", theirs).unwrap().deleted, "their mail is untouched");
    let still: Vec<String> = uids
        .iter()
        .filter(|u| !s.server.flags("Drafts", **u).unwrap().deleted)
        .map(|u| rustle_protocol::headers::parse(&s.server.raw("Drafts", *u).unwrap()).subject)
        .collect();
    assert_eq!(still, ["Plans for Friday"], "the old copy is marked deleted");

    sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await.unwrap();
    let drafts = s.store.list_folders(id).unwrap().into_iter().find(|f| f.path == "Drafts").unwrap();
    assert_eq!(drafts.total, 1);
    let shown = s.store.list_messages(drafts.id, 10, 0).unwrap();
    assert_eq!(shown.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(), ["Plans for Friday"]);
    assert_eq!(s.store.search("Plans", 10).unwrap().len(), 1);
    assert_eq!(s.server.uids("Drafts"), uids, "no folder-wide expunge");
}

#[tokio::test]
async fn offline_draft_upload_and_delete_retry_without_reviving_a_discarded_copy() {
    use rustle_domain::DraftContent;

    let s = setup(true).await;
    let account = s.account.id;
    let token = "offline123";
    let content = DraftContent {
        subject: "Plans".into(),
        server_account: Some(account),
        server_token: Some(token.into()),
        ..Default::default()
    };
    let local = s.store.save_draft(None, account, &content).unwrap();
    let raw = rustle_protocol::smtp::compose_draft("Me", "me@telenet.be", &draft("Plans"), &[], token).unwrap();
    let upload = s.store.queue_server_draft(account, token, Some(&raw)).unwrap().unwrap();
    s.server.fail_actions(true);
    assert!(s.pool.apply_draft_job(account, upload).await.is_err());
    assert_eq!(s.store.server_draft_jobs(account).unwrap(), [upload]);
    s.server.fail_actions(false);
    assert!(s.pool.apply_draft_job(account, upload).await.unwrap());
    assert_eq!(subjects(&s), ["Plans"]);
    assert!(s.store.server_draft_jobs(account).unwrap().is_empty());

    s.server.fail_actions(true);
    let stale = s.store.queue_server_draft(account, token, Some(&raw)).unwrap().unwrap();
    s.store.delete_draft(local).unwrap();
    let delete = s.store.server_draft_jobs(account).unwrap()[0];
    assert_ne!(delete, stale);
    assert!(s.store.queue_server_draft(account, token, Some(&raw)).unwrap().is_none());
    assert!(!s.pool.apply_draft_job(account, stale).await.unwrap());
    s.store.finish_server_draft_job(account, stale).unwrap();
    assert!(s.pool.apply_draft_job(account, delete).await.is_err());
    assert_eq!(s.store.server_draft_jobs(account).unwrap(), [delete]);
    s.server.fail_actions(false);
    assert!(s.pool.apply_draft_job(account, delete).await.unwrap());
    assert!(s.store.server_draft_jobs(account).unwrap().is_empty());
    assert!(subjects(&s).is_empty());
}

#[tokio::test(start_paused = true)]
async fn switching_imap_during_select_retires_uploads_deletes_and_offline_forwards() {
    use std::time::Duration;

    use rustle_domain::{DraftContent, MessageId, OutgoingAttachment};

    let s = setup(true).await;
    let account = s.account.id;
    let token = "offline123";
    let content = DraftContent {
        subject: "Private".into(),
        server_account: Some(account),
        server_token: Some(token.into()),
        ..Default::default()
    };
    let local = s.store.save_draft(None, account, &content).unwrap();
    let parts = [OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data: vec![42] }];
    let raw = rustle_protocol::smtp::compose_draft("Me", "me@telenet.be", &draft("Private"), &parts, token).unwrap();
    let upload = s.store.queue_server_draft(account, token, Some(&raw)).unwrap().unwrap();
    let forward = DraftContent { server_token: Some("forward123".into()), ..content.clone() };
    s.store.save_draft(None, account, &forward).unwrap();
    let message = OutgoingDraft { attachments_from: Some(MessageId(42)), ..draft("Private") };
    let waiting = s.store.queue_server_forward(account, "forward123", message, &parts).unwrap().unwrap();
    let delete = s.store.queue_server_draft(account, "discard123", None).unwrap().unwrap();

    let mut cfg = s.account.config.clone();
    cfg.imap.host.make_ascii_uppercase();
    cfg.smtp.port += 1;
    s.store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
    assert_eq!(s.store.server_draft_jobs(account).unwrap(), [upload, waiting, delete]);

    s.server.slow_open(Some(Duration::from_secs(5)));
    let apply = s.pool.apply_draft_job(account, upload);
    tokio::pin!(apply);
    tokio::select! {
        biased;
        result = &mut apply => panic!("expected SELECT to be waiting, got {result:?}"),
        _ = tokio::time::sleep(Duration::from_secs(1)) => {}
    }
    cfg.imap.host = "new.example.org".into();
    s.store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
    s.store.upsert_folder(account, "Drafts", None, Some(FolderRole::Drafts)).unwrap();
    assert!(!apply.await.unwrap());
    assert!(s.store.server_draft_jobs(account).unwrap().is_empty());
    assert!(s.store.queued_server_delete(account, "discard123").unwrap().is_none());
    s.store.finish_server_forward(account, waiting, &raw).unwrap();
    for job in [upload, waiting, delete] {
        assert!(!s.pool.apply_draft_job(account, job).await.unwrap());
    }
    assert!(subjects(&s).is_empty());

    // A close waiting for local files and an editor left open on the old
    // account both carry the retired mark. Neither can queue it again.
    assert!(s.store.queue_server_draft(account, token, Some(&raw)).unwrap().is_none());
    s.store.save_draft(Some(local), account, &content).unwrap();
    assert!(s.store.queue_server_draft(account, token, Some(&raw)).unwrap().is_none());
    let saved = s.store.get_draft(local).unwrap().unwrap();
    assert_eq!(saved.content.subject, "Private");
    assert!(saved.content.server_token.is_none());
    assert!(s.store.local_only_drafts().unwrap().contains(&local));
    s.store.delete_draft(local).unwrap();
    assert!(s.store.server_draft_jobs(account).unwrap().is_empty());
}

#[tokio::test]
async fn change_preserves_the_original_copies_for_server_drafts_and_delivery() {
    use rustle_domain::{DraftContent, MessageId, OutgoingAttachment};

    let s = setup(true).await;
    let id = s.account.id;
    let message =
        OutgoingDraft { attachments_from: Some(MessageId(42)), files: vec!["gone.pdf".into()], ..draft("Original") };
    let parts = [
        OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data: b"original".to_vec() },
        OutgoingAttachment { filename: "gone.pdf".into(), mime: "application/pdf".into(), data: b"before".to_vec() },
    ];
    let queued = s.store.outbox_add_with_attachments(id, &message, None, &parts).unwrap();
    let source =
        DraftContent { attachments_from: message.attachments_from, files: message.files.clone(), ..Default::default() };
    let local = s.store.outbox_to_draft(queued, |_| source).unwrap().unwrap();
    let content = s.store.get_draft(local).unwrap().unwrap().content;
    assert!(content.files.is_empty());
    assert!(content.attachments_from.is_none());
    let edited = OutgoingDraft {
        to: vec!["anna@example.be".into()],
        saved_attachments: content.saved_attachments,
        ..draft("Changed")
    };
    s.pool.save_draft_on_server(id, edited.clone(), "changed123".into()).await.unwrap();
    let raw = s.server.raw("Drafts", s.server.uids("Drafts")[0]).unwrap();
    assert_eq!(rustle_protocol::mime::all_attachments(&raw), parts);
    s.pool.send(id, edited.clone()).await.unwrap();
    assert_eq!(rustle_protocol::mime::all_attachments(&s.server.sent()[0]), parts);
    s.store.delete_draft(local).unwrap();
    assert!(s.pool.send(id, edited).await.is_err());
    assert_eq!(s.server.sent().len(), 1);
}

#[tokio::test]
async fn closing_with_a_missing_file_invalidates_the_old_upload_but_preserves_a_delete() {
    use rustle_domain::DraftContent;

    let s = setup(true).await;
    let account = s.account.id;
    let token = "offline123";
    let mut content = DraftContent {
        subject: "Old".into(),
        server_account: Some(account),
        server_token: Some(token.into()),
        ..Default::default()
    };
    let local = s.store.save_draft(None, account, &content).unwrap();
    let raw = rustle_protocol::smtp::compose_draft("Me", "me@telenet.be", &draft("Old"), &[], token).unwrap();
    let stale = s.store.queue_server_draft(account, token, Some(&raw)).unwrap().unwrap();
    s.store.save_draft(Some(local), account, &content).unwrap();
    assert_eq!(s.store.server_draft_jobs(account).unwrap(), [stale]);
    content.subject = "Changed".into();
    content.files.push("unavailable.pdf".into());
    s.store.save_draft(Some(local), account, &content).unwrap();
    assert!(!s.pool.apply_draft_job(account, stale).await.unwrap());
    assert!(subjects(&s).is_empty());

    s.store.delete_draft(local).unwrap();
    let delete = s.store.server_draft_jobs(account).unwrap()[0];
    s.store.cancel_server_upload(account, token).unwrap();
    assert_eq!(s.store.server_draft_jobs(account).unwrap(), [delete]);
    assert!(s.pool.apply_draft_job(account, delete).await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn replacing_a_draft_job_during_select_prevents_a_stale_append_or_delete() {
    use std::time::Duration;

    use rustle_domain::DraftContent;

    for deleting in [false, true] {
        let s = setup(true).await;
        let account = s.account.id;
        let token = "offline123";
        let content = DraftContent {
            subject: "Old".into(),
            server_account: Some(account),
            server_token: Some(token.into()),
            ..Default::default()
        };
        s.store.save_draft(None, account, &content).unwrap();
        s.pool.save_draft_on_server(account, draft("Original"), token.into()).await.unwrap();
        let compose =
            |subject| rustle_protocol::smtp::compose_draft("Me", "me@telenet.be", &draft(subject), &[], token).unwrap();
        let old = compose("Old");
        let raw = if deleting { None } else { Some(old.as_slice()) };
        let stale = s.store.queue_server_draft(account, token, raw).unwrap().unwrap();

        // The worker has read the old job but is still waiting for SELECT.
        s.server.slow_open(Some(Duration::from_secs(5)));
        let apply = s.pool.apply_draft_job(account, stale);
        tokio::pin!(apply);
        tokio::select! {
            biased;
            result = &mut apply => panic!("expected SELECT to be waiting, got {result:?}"),
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
        let latest = s.store.queue_server_draft(account, token, Some(&compose("Latest"))).unwrap().unwrap();
        assert!(!apply.await.unwrap());
        assert_eq!(subjects(&s), ["Original"]);
        assert_eq!(s.store.server_draft_jobs(account).unwrap(), [latest]);
        s.server.slow_open(None);
        assert!(s.pool.apply_draft_job(account, latest).await.unwrap());
        assert_eq!(subjects(&s), ["Latest"]);
        assert!(s.store.server_draft_jobs(account).unwrap().is_empty());
    }
}
