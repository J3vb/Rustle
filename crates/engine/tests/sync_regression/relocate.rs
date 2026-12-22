//! Regression tests for moving and deleting messages.

use super::*;

fn with_trash() -> Setup {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s
}

fn folder(s: &Setup, path: &str) -> rustle_domain::Folder {
    s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == path).unwrap()
}

#[tokio::test]
async fn delete_moves_to_trash() {
    let s = with_trash();
    s.server.deliver("INBOX", "Spam-ish", "x@y.be", 1);
    s.server.deliver("INBOX", "Keep", "x@y.be", 2);
    s.sync().await;
    let victim =
        s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.subject == "Spam-ish").unwrap();
    s.pool().delete_messages(&[victim.id]).await.unwrap();
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1, "gone from the list right away");
    assert_eq!(s.server.uids("INBOX").len(), 1);
    assert_eq!(s.server.uids("Trash").len(), 1);
    s.sync().await;
    assert_eq!(folder(&s, "Trash").total, 1);
}

#[tokio::test]
async fn delete_in_trash_is_for_good() {
    let s = with_trash();
    s.server.deliver("Trash", "Old", "x@y.be", 1);
    s.sync().await;
    let m = s.store.list_messages(folder(&s, "Trash").id, 10, 0).unwrap().remove(0);
    s.pool().delete_confirmed(&[m.id], true).await.unwrap();
    assert!(s.server.uids("Trash").is_empty());
    s.sync().await;
    assert_eq!(folder(&s, "Trash").total, 0);
}

#[tokio::test]
async fn no_trash_folder_means_delete_for_good() {
    let s = setup();
    s.server.deliver("INBOX", "Bye", "x@y.be", 1);
    s.sync().await;
    let m = s.first_inbox_message();
    s.pool().delete_confirmed(&[m.id], true).await.unwrap();
    assert!(s.server.uids("INBOX").is_empty());
}

#[tokio::test]
async fn move_to_another_folder() {
    let s = with_trash();
    s.server.deliver("INBOX", "Invoice", "x@y.be", 1);
    s.server.deliver("INBOX", "Receipt", "x@y.be", 2);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    s.pool().move_messages(&ids, folder(&s, "Archive").id).await.unwrap();
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 0);
    assert_eq!(s.server.uids("Archive").len(), 2);
    s.sync().await;
    let archived = s.store.list_messages(folder(&s, "Archive").id, 10, 0).unwrap();
    assert_eq!(archived.len(), 2);
    // The cached body is not lost on the server: it can be opened again.
    s.pool().fetch_body(archived[0].id).await.unwrap();
}

#[tokio::test]
async fn moving_into_the_same_folder_does_nothing() {
    let s = with_trash();
    s.server.deliver("INBOX", "Stay", "x@y.be", 1);
    s.sync().await;
    let m = s.first_inbox_message();
    s.pool().move_messages(&[m.id], s.inbox().id).await.unwrap();
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1);
    assert_eq!(s.server.uids("INBOX").len(), 1);
}

#[tokio::test]
async fn failed_move_comes_back_after_sync() {
    let s = with_trash();
    s.server.deliver("INBOX", "Important", "x@y.be", 1);
    s.sync().await;
    let m = s.first_inbox_message();
    s.server.fail_actions(true);
    assert!(s.pool().move_messages(&[m.id], folder(&s, "Archive").id).await.is_err());
    s.server.fail_actions(false);
    s.sync().await;
    let back = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].subject, "Important");
}

#[tokio::test]
async fn moving_between_accounts_is_refused() {
    let s = with_trash();
    s.server.deliver("INBOX", "Mine", "x@y.be", 1);
    s.sync().await;
    let other = s.store.insert_account(&preset(Provider::Telenet, "other@telenet.be", "Other")).unwrap();
    let elsewhere = s.store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let m = s.first_inbox_message();
    let err = s.pool().move_messages(&[m.id], elsewhere).await.unwrap_err();
    assert!(err.to_string().contains("one account"), "{err}");
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1, "nothing removed locally");
}

#[tokio::test]
async fn delete_removes_messages_across_multiple_accounts() {
    let s = with_trash();
    s.server.deliver("INBOX", "First", "x@y.be", 1);
    s.sync().await;
    s.server.add_folder("OtherBox", None);
    s.server.add_folder("OtherTrash", Some(FolderRole::Trash));
    let uid2 = s.server.deliver("OtherBox", "Second", "x@y.be", 2);
    let m1 = s.first_inbox_message().id;

    let other = s.store.insert_account(&preset(Provider::Telenet, "other@telenet.be", "Other")).unwrap();
    let other_inbox = s.store.upsert_folder(other, "OtherBox", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let _other_trash = s.store.upsert_folder(other, "OtherTrash", Some("/"), Some(FolderRole::Trash)).unwrap();
    let m2 = s
        .store
        .upsert_messages(
            other_inbox,
            &[rustle_domain::MessageHeaders {
                uid: uid2,
                subject: "Second".into(),
                from: None,
                to: Vec::new(),
                cc: Vec::new(),
                date: 2,
                flags: Flags::default(),
                size: 10,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            }],
        )
        .unwrap()[0]
        .1;

    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(s.account.id, SecretKind::Password, "pw").unwrap();
    secrets.set(other, SecretKind::Password, "pw").unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let pool = rustle_engine::SessionPool::new(s.store.clone(), Arc::new(s.server.clone()), creds);
    pool.delete_messages(&[m1, m2]).await.unwrap();
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 0);
    assert_eq!(s.store.count_messages(other_inbox).unwrap(), 0);
    assert_eq!(s.server.uids("Trash").len(), 1);
    assert_eq!(s.server.uids("OtherTrash").len(), 1);
}

/// Review: the look at a folder after a move must not announce "new mail". What is
/// new there is the mail the user moved himself.
#[test]
fn mail_moved_into_the_inbox_is_not_announced_as_new() {
    let s = with_trash();
    s.server.deliver("INBOX", "Stays", "x@y.be", 1);
    s.server.deliver("Trash", "Comes back", "x@y.be", 2);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let back = s.store.list_messages(folder(&s, "Trash").id, 10, 0).unwrap()[0].id;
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
    handle.send(Command::Move { messages: vec![back], to: s.inbox().id });
    let mut events = Vec::new();
    rt.block_on(async {
        while !matches!(events.last(), Some(Event::FoldersRefreshed { .. })) {
            events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
        }
        // Nothing may follow the refresh.
        let more = tokio::time::timeout(Duration::from_millis(150), handle.events.recv()).await;
        assert!(more.is_err(), "{more:?}");
    });
    assert!(!events.iter().any(|e| matches!(e, Event::NewMail { .. })), "{events:?}");
    assert_eq!(s.inbox().total, 2, "the mail is in the inbox");
    handle.shutdown();
}

/// Review of undo delete: a delete right before the program closes was cut off. It was
/// gone here, never reached the mail server, and came back at the next start.
#[test]
fn closing_waits_for_a_delete_that_is_on_its_way() {
    let s = with_trash();
    let uid = s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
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
    // The mail server is slow: the delete is still running when the program closes.
    s.server.slow_open(Some(Duration::from_millis(300)));
    handle.send(Command::Delete(vec![m.id]));
    handle.shutdown();
    assert!(!s.server.uids("INBOX").contains(&uid), "the delete reached the mail server");
    assert_eq!(s.server.uids("Trash").len(), 1);
}

#[test]
/// Test report: every action started a full sync of all folders.
fn engine_delete_reports_and_refreshes_only_trash() {
    let s = with_trash();
    s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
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
    handle.send(Command::Delete(vec![m.id]));
    let mut events = Vec::new();
    rt.block_on(async {
        while !matches!(events.last(), Some(Event::FoldersRefreshed { .. })) {
            events.push(tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap());
        }
    });
    assert_eq!(
        events,
        [Event::Relocated { account: s.account.id, count: 1 }, Event::FoldersRefreshed { account: s.account.id }]
    );
    assert_eq!(folder(&s, "Trash").total, 1, "Trash shows the mail right away");
    // INBOX is opened for the move itself; Sent is never looked at.
    assert_eq!(s.server.take_examined(), ["INBOX", "Trash"]);
    handle.shutdown();
}

/// Review: several deletes can count on one look at Trash. When that look loses its
/// connection for good, it is tried once more a little later.
#[test]
fn a_look_at_trash_that_lost_its_connection_is_tried_once_more() {
    let s = with_trash();
    s.server.deliver("INBOX", "Gone", "x@y.be", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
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
    // Both tries of the first look lose their connection; the look after it gets through.
    s.server.lose_connection_on("Trash", 2);
    handle.send(Command::Delete(vec![m.id]));
    let events: Vec<Event> = rt.block_on(async {
        let mut events = Vec::new();
        while events.len() < 3 {
            events.push(tokio::time::timeout(Duration::from_secs(8), handle.events.recv()).await.unwrap().unwrap());
        }
        events
    });
    let looked = Event::FoldersRefreshed { account: s.account.id };
    assert_eq!(events, [Event::Relocated { account: s.account.id, count: 1 }, looked.clone(), looked]);
    assert_eq!(folder(&s, "Trash").total, 1, "Trash shows the mail after all");
    handle.shutdown();
}

/// Review: every delete queued its own look at Trash on the connections that clicks
/// use too. A folder that already waits for its look is not queued again.
#[test]
fn many_quick_deletes_are_a_few_looks_at_trash_not_one_each() {
    let s = with_trash();
    for date in 1..=8 {
        s.server.deliver("INBOX", &format!("mail {date}"), "x@y.be", date);
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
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
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.take_examined();
    for id in &ids {
        handle.send(Command::Delete(vec![*id]));
    }
    rt.block_on(async {
        let mut deleted = 0;
        while deleted < ids.len() {
            let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap();
            deleted += usize::from(matches!(event, Event::Relocated { .. }));
        }
        // The last look at Trash ends with this event; then it stays quiet.
        while tokio::time::timeout(Duration::from_millis(400), handle.events.recv()).await.is_ok() {}
    });
    let looks = s.server.take_examined().iter().filter(|path| *path == "Trash").count();
    assert!((1..=4).contains(&looks), "{looks} looks at Trash for {} deletes", ids.len());
    assert_eq!(folder(&s, "Trash").total, 8, "and Trash still shows every mail");
    handle.shutdown();
}

#[tokio::test]
async fn a_normal_delete_never_becomes_a_permanent_delete() {
    let s = with_trash();
    s.server.deliver("INBOX", "keep", "x@example.com", 1);
    s.sync().await;
    let mail = s.first_inbox_message();
    s.store.set_folder_selectable(s.account.id, "Trash", false).unwrap();
    assert!(s.pool().delete_messages(&[mail.id]).await.is_err());
    s.store.remove_folder(folder_id(&s, "Trash")).unwrap();
    assert!(s.pool().delete_messages(&[mail.id]).await.is_err());
    assert_eq!(s.server.uids("INBOX"), [mail.uid]);
    assert_eq!(s.first_inbox_message().id, mail.id);
}

#[tokio::test]
async fn a_refused_move_preserves_the_oldest_cached_message_and_its_identity() {
    let s = with_trash();
    s.server.deliver("INBOX", "keep", "x@example.com", 1);
    s.server.deliver("INBOX", "new", "x@example.com", 2);
    s.sync().await;
    let oldest = s.store.list_messages(s.inbox().id, 10, 0).unwrap().pop().unwrap();
    s.server.fail_actions(true);
    assert!(s.pool().move_messages(&[oldest.id], folder_id(&s, "Archive")).await.is_err());
    s.server.fail_actions(false);
    s.sync().await;
    assert_eq!(s.store.message_location(oldest.id).unwrap().uid, 1);
    assert_eq!(s.store.older_on_server(s.inbox().id).unwrap(), 0);
}

#[tokio::test]
async fn a_lost_copy_answer_is_not_replayed_on_a_fresh_connection() {
    let s = with_trash();
    s.server.deliver("INBOX", "keep", "x@example.com", 1);
    s.sync().await;
    let pool = s.pool();
    let mail = s.first_inbox_message();
    pool.fetch_body(mail.id).await.unwrap();
    s.server.lose_answer_of_next_copy();
    assert!(pool.move_messages(&[mail.id], folder_id(&s, "Archive")).await.is_err());
    assert_eq!(s.server.uids("Archive"), [1]);
    assert_eq!(s.server.uids("INBOX"), [1]);
}

#[tokio::test]
async fn an_inbox_refresh_distinguishes_a_return_from_a_simultaneous_delivery() {
    let s = with_trash();
    s.server.deliver("Trash", "restored", "old@example.com", 1);
    let opts = SyncOptions::default();
    s.sync_with(&opts).await;
    let inbox = s.inbox().id;
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let pool = s.pool().with_leaving(opts.leaving.clone());
    s.server.deliver("INBOX", "new", "friend@example.com", 2);
    pool.move_messages(&[back], inbox).await.unwrap();
    let report = pool.refresh_folders(s.account.id, &[inbox], &opts).await.unwrap();
    assert_eq!(report.new_messages, 2);
    assert_eq!(report.new_mail.len(), 1);
    assert_eq!(report.new_mail[0].subject, "new");
    assert!(s.sync_with(&opts).await.new_mail.is_empty());
}

#[tokio::test]
async fn hiding_mail_for_a_move_preserves_its_body_on_failure_or_restart() {
    let s = with_trash();
    s.server.deliver("INBOX", "keep", "x@example.com", 1);
    s.sync().await;
    let mail = s.first_inbox_message();
    let inbox = s.inbox();
    s.store.save_body(mail.id, b"body").unwrap();
    let hidden = s.store.hide_for_move(inbox.id, inbox.uid_validity, &[mail.uid]).unwrap();
    assert_eq!(s.store.count_messages(inbox.id).unwrap(), 0);
    assert!(s.store.search("keep", 10).unwrap().is_empty());
    assert!(s.store.get_body(mail.id).unwrap().is_some());
    s.store.clear_pending_moves().unwrap();
    assert_eq!(s.first_inbox_message().id, mail.id);
    drop(hidden);
    assert_eq!(s.first_inbox_message().id, mail.id);
}

#[tokio::test]
async fn external_move_ends_a_snooze_even_when_source_syncs_first() {
    let s = with_trash();
    let uid = s.server.deliver("INBOX", "Quote", "a@example.org", 100);
    s.sync().await;
    let original = s.first_inbox_message();
    s.store.snooze(&[original.id], i64::MAX).unwrap();
    // Two syncs make the source-first ordering independent of the server folder order.
    s.server.expunge("INBOX", uid);
    s.sync().await;
    // The fake server generates a Message-ID from the UID and date.
    assert_eq!(s.server.deliver("Archive", "Quote", "a@example.org", 100), uid);
    s.sync().await;
    let archived = s.store.list_messages(folder(&s, "Archive").id, 10, 0).unwrap();
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0].message_id_header, original.message_id_header);
    assert!(s.store.snoozed().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_second_group_does_not_cancel_returns_already_in_the_inbox() {
    let s = with_trash();
    s.server.deliver("Trash", "restored", "old@example.com", 1);
    let raw = b"Message-ID: <another@example.com>\r\n\r\ntext";
    s.server.deliver_with_raw("Archive", "another", "old@example.com", 2, raw.to_vec());
    let opts = SyncOptions::default();
    s.sync_with(&opts).await;
    let inbox = s.inbox().id;
    let first = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let second = s.store.list_messages(folder_id(&s, "Archive"), 1, 0).unwrap()[0].id;
    let pool = s.pool().with_leaving(opts.leaving.clone());
    s.server.refuse_moves_from("Archive");
    assert!(pool.move_messages(&[first, second], inbox).await.is_err());
    assert_eq!(s.server.uids("INBOX"), [1]);
    assert_eq!(s.server.uids("Archive"), [1]);
    // A real delivery matching the refused group must still go through the rules.
    s.server.deliver_with_raw("INBOX", "another", "old@example.com", 2, raw.to_vec());
    let report = pool.refresh_folders(s.account.id, &[inbox], &opts).await.unwrap();
    assert_eq!(report.new_messages, 2);
    assert_eq!(report.new_mail.len(), 1);
    assert_eq!(report.new_mail[0].subject, "another");
}

#[tokio::test]
async fn a_partial_uid_move_without_copyuid_protects_only_the_returned_mail() {
    for with_id in [false, true] {
        let s = with_trash();
        s.server.without_uidplus(true);
        if with_id {
            s.server.deliver("Trash", "Offer", "shop@example.org", 1);
        } else {
            s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
        }
        let refused = s.server.deliver_without_id("Trash", "Offer", "other@example.org", 2);
        s.sync().await;
        move_offers_to_archive(&s);
        let rows = s.store.list_messages(folder_id(&s, "Trash"), 2, 0).unwrap();
        let pool = s.pool();
        s.server.refuse_move_after_first_uid();
        assert!(pool.move_messages(&[rows[0].id, rows[1].id], s.inbox().id).await.is_err());
        assert_eq!(s.server.uids("INBOX"), [1]);
        assert_eq!(s.server.uids("Trash"), [refused]);

        // An actual delivery matching the refused UID must still run the rule.
        let fresh = s.server.deliver_without_id("INBOX", "Offer", "other@example.org", 2);
        let report = s.sync().await;
        assert_eq!(report.new_mail.len(), 1);
        let delivery = report.new_mail[0].message;
        assert_eq!(s.store.message_location(delivery).unwrap().uid, fresh);
        let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail).await;
        assert!(notices.is_empty());
        assert_eq!(rules.moved, [delivery]);
        assert_eq!(s.server.uids("INBOX"), [1]);
        assert_eq!(s.server.uids("Trash"), [refused]);
    }
}

#[tokio::test]
async fn an_unverifiable_partial_move_keeps_the_fallback_without_replaying() {
    let s = with_trash();
    s.server.without_uidplus(true);
    s.server.deliver("Trash", "Offer", "shop@example.org", 1);
    s.server.deliver("Trash", "Second", "other@example.org", 2);
    s.sync().await;
    move_offers_to_archive(&s);
    let rows = s.store.list_messages(folder_id(&s, "Trash"), 2, 0).unwrap();
    let pool = s.pool();
    s.server.refuse_move_after_first_uid();
    s.server.refuse_next_flag_fetch();
    assert!(pool.move_messages(&[rows[0].id, rows[1].id], s.inbox().id).await.is_err());
    let report = s.sync().await;
    assert!(report.new_mail.is_empty());
    assert_eq!(s.server.uids("INBOX"), [1]);
    assert_eq!(s.server.uids("Trash"), [2]);
}

#[tokio::test]
async fn a_return_copied_before_a_store_refusal_still_skips_the_rules() {
    let s = with_trash();
    s.server.deliver("Trash", "restored", "old@example.com", 1);
    let opts = SyncOptions::default();
    s.sync_with(&opts).await;
    let inbox = s.inbox().id;
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let pool = s.pool().with_leaving(opts.leaving.clone());
    s.server.refuse_store_after_copy_as_mail_arrives("new", "friend@example.com");
    assert!(pool.move_messages(&[back], inbox).await.is_err());
    let report = pool.refresh_folders(s.account.id, &[inbox], &opts).await.unwrap();
    assert_eq!(report.new_messages, 2);
    assert_eq!(report.new_mail.len(), 1);
    assert_eq!(report.new_mail[0].subject, "new");
}

#[tokio::test]
async fn moving_mail_without_a_message_id_does_not_inflate_suggestions() {
    let s = with_trash();
    let uid = s.server.deliver_without_id("INBOX", "Quote", "a@example.org", 100);
    s.sync().await;
    s.server.expunge("INBOX", uid);
    s.sync().await;
    s.server.deliver_without_id("Archive", "Quote", "a@example.org", 100);
    s.sync().await;
    let archived = s.store.list_messages(folder(&s, "Archive").id, 10, 0).unwrap();
    assert_eq!(archived.len(), 1);
    assert!(archived[0].message_id_header.is_none());
    let people = s.store.list_people().unwrap();
    assert_eq!(people.len(), 1);
    assert_eq!(people[0].score, 1, "same mail, even when the source disappeared before the copy arrived");
}

#[test]
fn closing_during_a_return_keeps_the_exact_inbox_uid_across_restart() {
    use rustle_domain::{Rule, RuleAction, RuleField};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("returns.db");
    let key = rustle_storage::DbKey::generate().unwrap();
    let mut s = with_trash();
    s.store = Store::open(&path, &key).unwrap();
    assert_eq!(s.store.insert_account(&s.account.config).unwrap(), s.account.id);
    s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let archive = folder_id(&s, "Archive");
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::Subject,
            contains: "Offer".into(),
            action: RuleAction::Move(archive),
            enabled: true,
        })
        .unwrap();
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
    let fresh = s.server.deliver_without_id("INBOX", "Offer", "shop@example.org", 1);
    s.server.slow_open(Some(Duration::from_millis(300)));
    handle.send(Command::Move { messages: vec![back], to: s.inbox().id });
    handle.shutdown();
    s.server.slow_open(None);
    assert_eq!(s.inbox().total, 0, "the Inbox refresh did not run");
    assert_eq!(s.server.uids("INBOX"), [fresh, fresh + 1]);

    drop(s.store);
    s.store = Store::open(&path, &key).unwrap();
    s.store.clear_pending_moves().unwrap();
    let report = rt.block_on(s.sync());
    assert_eq!(report.new_mail.len(), 1);
    let delivery = report.new_mail[0].message;
    assert_eq!(s.store.message_location(delivery).unwrap().uid, fresh);
    let (_, rules) = rt.block_on(rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, report.new_mail));
    assert_eq!(rules.moved, [delivery]);
    assert_eq!(s.server.uids("INBOX"), [fresh + 1], "the restored mail stayed in the Inbox");
}

#[tokio::test]
async fn without_copyuid_ambiguous_returns_keep_notices_but_skip_automatic_rules() {
    for identical_delivery in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("no-copyuid.db");
        let key = rustle_storage::DbKey::generate().unwrap();
        let mut s = with_trash();
        s.store = Store::open(&path, &key).unwrap();
        assert_eq!(s.store.insert_account(&s.account.config).unwrap(), s.account.id);
        s.server.without_uidplus(true);
        s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
        s.sync().await;
        let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
        s.pool().move_messages(&[back], s.inbox().id).await.unwrap();
        if identical_delivery {
            s.server.deliver_without_id("INBOX", "Offer", "shop@example.org", 1);
        }
        move_offers_to_archive(&s);
        drop(s.store);
        s.store = Store::open(&path, &key).unwrap();
        let report = s.sync().await;
        let pool = s.pool();
        let run = |mail| rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, mail);
        let (notices, rules) = run(report.new_mail).await;
        assert_eq!(notices.len(), if identical_delivery { 2 } else { 0 });
        assert!(rules.moved.is_empty());
        assert!(s.server.uids("Archive").is_empty());
        s.server.deliver_without_id("INBOX", "Offer", "shop@example.org", 1);
        let next = s.sync().await.new_mail;
        assert_eq!(next.len(), 1, "the fallback was consumed once");
        assert_eq!(run(next).await.1.moved.len(), 1);
    }
}

#[tokio::test]
async fn without_copyuid_a_different_recipient_still_triggers_the_delivery_rule() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = with_trash();
    s.server.without_uidplus(true);
    let old = s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
    s.server.set_recipient("Trash", old, "one@example.org");
    s.sync().await;
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let pool = s.pool();
    pool.move_messages(&[back], s.inbox().id).await.unwrap();
    let fresh = s.server.deliver_without_id("INBOX", "Offer", "shop@example.org", 1);
    s.server.set_recipient("INBOX", fresh, "two@example.org");
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::To,
            contains: "two@example.org".into(),
            action: RuleAction::Move(folder_id(&s, "Archive")),
            enabled: true,
        })
        .unwrap();

    let report = s.sync().await;
    assert_eq!(report.new_mail.len(), 1);
    let delivery = report.new_mail[0].message;
    assert_eq!(s.store.message_location(delivery).unwrap().uid, fresh);
    let (_, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail).await;
    assert_eq!(rules.moved, [delivery]);
    assert_eq!(s.server.uids("INBOX"), [1]);
    assert_eq!(s.server.uids("Archive"), [1]);
}

fn move_offers_to_archive(s: &Setup) {
    use rustle_domain::{Rule, RuleAction, RuleField};
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::Subject,
            contains: "Offer".into(),
            action: RuleAction::Move(folder_id(s, "Archive")),
            enabled: true,
        })
        .unwrap();
}

#[tokio::test]
async fn cancelling_after_move_before_the_reply_protects_the_return_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("interrupted.db");
    let key = rustle_storage::DbKey::generate().unwrap();
    let mut s = with_trash();
    s.store = Store::open(&path, &key).unwrap();
    assert_eq!(s.store.insert_account(&s.account.config).unwrap(), s.account.id);
    s.server.deliver("Trash", "Offer", "shop@example.org", 1);
    s.sync().await;
    move_offers_to_archive(&s);

    {
        let pool = s.pool();
        let inbox = s.inbox().id;
        let ids = [s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id];
        let applied = s.server.stall_next_move_reply();
        tokio::select! {
            result = pool.move_messages(&ids, inbox) => panic!("unexpected reply: {result:?}"),
            ready = applied => ready.unwrap(),
        }
    }
    assert!(s.server.uids("Trash").is_empty());
    assert_eq!(s.server.uids("INBOX"), [1]);
    drop(s.store);
    s.store = Store::open(&path, &key).unwrap();
    s.store.clear_pending_moves().unwrap();
    s.server.deliver("INBOX", "News", "friend@example.org", 2);
    let report = s.sync().await;
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, report.new_mail).await;
    assert!(rules.moved.is_empty());
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].subject, "News");
    assert_eq!(s.server.uids("INBOX"), [1, 2]);
}

#[tokio::test]
async fn a_delivery_before_a_move_without_copyuid_still_runs_rules() {
    let s = with_trash();
    s.server.without_uidplus(true);
    s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
    s.sync().await;
    move_offers_to_archive(&s);
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let fresh = s.server.deliver_without_id("INBOX", "Offer", "shop@example.org", 1);
    s.pool().move_messages(&[back], s.inbox().id).await.unwrap();
    let report = s.sync().await;
    assert_eq!(report.new_mail.len(), 1);
    let delivery = report.new_mail[0].message;
    assert_eq!(s.store.message_location(delivery).unwrap().uid, fresh);
    let (_, rules) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, report.new_mail).await;
    assert_eq!(rules.moved, [delivery]);
    assert_eq!(s.server.uids("INBOX"), [fresh + 1]);
}

#[tokio::test]
async fn losing_the_uidplus_reply_does_not_protect_an_earlier_delivery_from_rules() {
    let s = with_trash();
    s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
    s.sync().await;
    move_offers_to_archive(&s);
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let fresh = s.server.deliver_without_id("INBOX", "Offer", "shop@example.org", 1);
    let pool = s.pool();
    s.server.lose_answer_of_next_copy();
    assert!(pool.move_messages(&[back], s.inbox().id).await.is_err());
    let report = s.sync().await;
    assert_eq!(report.new_mail.len(), 2);
    let earlier = |m| s.store.message_location(m).unwrap().uid == fresh;
    let expected = report.new_mail.iter().find(|m| earlier(m.message)).unwrap().message;
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail).await;
    assert_eq!(rules.moved, [expected]);
    assert_eq!(notices.len(), 1);
    assert_eq!(s.server.uids("INBOX"), [fresh + 1]);
}

#[tokio::test]
async fn a_lost_copy_reply_without_a_message_id_preserves_the_notice_and_blocks_automatic_rules() {
    let s = with_trash();
    s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 1);
    s.sync().await;
    move_offers_to_archive(&s);
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let pool = s.pool();
    s.server.lose_answer_of_next_copy();
    assert!(pool.move_messages(&[back], s.inbox().id).await.is_err());
    let report = s.sync().await;
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail).await;
    assert_eq!(notices.len(), 1);
    assert!(rules.moved.is_empty());
    assert_eq!(s.server.uids("INBOX"), [1]);
}

/// Review 22 Dec 2026 (C7): Empty Trash stopped with a raw database error, and emptied
/// nothing, when one of its mails was already being deleted (the undo timer of a
/// "delete for good" ran out at that moment).
#[tokio::test]
async fn empty_trash_works_while_one_of_its_mails_is_already_being_deleted() {
    let s = with_trash();
    s.server.deliver("Trash", "one", "x@example.com", 1);
    s.server.deliver("Trash", "two", "x@example.com", 2);
    s.sync().await;
    let trash = folder(&s, "Trash");
    let uids = s.server.uids("Trash");
    // The other delete holds its mail while its command is on the way.
    let held = s.store.hide_for_move(trash.id, trash.uid_validity, &uids[..1]).unwrap();
    assert_eq!(held.1, uids[..1]);
    let (_, count) = s.pool().empty_folder(trash.id).await.unwrap();
    assert_eq!(count, 2);
    assert!(s.server.uids("Trash").is_empty());
    drop(held);
    assert_eq!(s.store.count_messages(trash.id).unwrap(), 0);
}

/// The same for a selection that holds a mail another move already has in hand (a
/// second click on Delete, or a rule that is moving it). That mail is left to the first
/// move: a second command could leave two copies on a server without MOVE.
#[tokio::test]
async fn a_delete_leaves_mail_another_move_already_holds_to_that_move() {
    let s = with_trash();
    let first = s.server.deliver("INBOX", "first", "x@example.com", 1);
    s.server.deliver("INBOX", "second", "x@example.com", 2);
    s.sync().await;
    let inbox = s.inbox();
    let mail = s.store.list_messages(inbox.id, 10, 0).unwrap();
    let both: Vec<_> = mail.iter().map(|m| m.id).collect();
    let first_id = mail.iter().find(|m| m.uid == first).unwrap().id;
    let held = s.store.hide_for_move(inbox.id, inbox.uid_validity, &[first]).unwrap();
    // A second hold gets nothing: not the held mail, and not a mail that is gone.
    let again = s.store.hide_for_move(inbox.id, inbox.uid_validity, &[first, 999]).unwrap();
    assert!(again.1.is_empty());
    drop(again);
    assert_eq!(s.store.count_messages(inbox.id).unwrap(), 1, "the second hold released nothing of the first");

    s.pool().delete_messages(&both).await.unwrap();
    assert_eq!(s.server.uids("INBOX"), [first], "no second command for the held mail");
    assert_eq!(s.server.uids("Trash").len(), 1);
    assert_eq!(s.store.count_messages(inbox.id).unwrap(), 0, "still hidden by the first move");
    // A delete of only the held mail has nothing to do. That is not an error.
    s.pool().delete_messages(&[first_id]).await.unwrap();
    assert_eq!(s.server.uids("INBOX"), [first]);
    // The first move ends without having moved its mail: it is shown again.
    drop(held);
    assert_eq!(s.first_inbox_message().subject, "first");
}
