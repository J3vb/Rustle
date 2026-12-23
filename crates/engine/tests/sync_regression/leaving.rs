//! Regression tests for mail on its way out: a sync must not add back what a move or delete took out.

use super::*;
use rustle_accounts::CredentialSource;
use rustle_engine::{FlagChange, MailBackend};

/// Inbox, Trash, two mails, synced; a pool that shares its leaving mail with `opts`.
async fn two_mails() -> (Setup, Arc<rustle_engine::SessionPool>, SyncOptions) {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.deliver("INBOX", "Keep", "x@y.be", 1);
    // The newer one: mail below the oldest one kept here counts as older mail, left on the server.
    s.server.deliver("INBOX", "Delete me", "x@y.be", 2);
    s.sync().await;
    let opts = SyncOptions::default();
    let pool = Arc::new(s.pool().with_leaving(opts.leaving.clone()));
    (s, pool, opts)
}

fn subjects(s: &Setup) -> Vec<String> {
    s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| m.subject).collect()
}

fn victim(s: &Setup) -> rustle_domain::MessageSummary {
    s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.subject == "Delete me").unwrap()
}

/// Start deleting `victim` in the background; returns once its row left the store
/// and the delete waits for the server (held by the test's gate).
async fn delete_in_background(
    s: &Setup,
    pool: &Arc<rustle_engine::SessionPool>,
) -> tokio::task::JoinHandle<Result<rustle_domain::AccountId, rustle_engine::EngineError>> {
    let id = victim(s).id;
    let pool = pool.clone();
    let task = tokio::spawn(async move { pool.delete_messages(&[id]).await });
    let inbox = s.inbox().id;
    tokio::time::timeout(Duration::from_secs(5), async {
        while s.store.count_messages(inbox).unwrap() != 1 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the delete takes the row out first");
    task
}

/// Jeroen's report (15 Dec): clicking Delete fast, a deleted mail came back in the list.
/// The delete took the row out, then waited for a connection; a sync in that wait still
/// saw the mail on the server and added it again.
#[tokio::test]
async fn a_sync_while_a_delete_waits_for_the_server_does_not_bring_the_mail_back() {
    let (s, pool, opts) = two_mails().await;
    let gate = s.server.hold_moves();
    let delete = delete_in_background(&s, &pool).await;

    s.server.deliver("INBOX", "New", "x@y.be", 3);
    let r = s.sync_with(&opts).await;
    assert_eq!(r.new_messages, 1, "only the new mail is added");
    assert_eq!(subjects(&s), ["New", "Keep"]);
    assert!(r.new_mail.iter().all(|n| n.subject == "New"), "and no notice for the deleted one");
    s.sync_with(&opts).await;
    assert_eq!(subjects(&s), ["New", "Keep"], "a second sync during the wait leaves it out too");

    gate.add_permits(1);
    delete.await.unwrap().unwrap();
    assert_eq!(s.server.uids("Trash").len(), 1);
    s.sync_with(&opts).await;
    assert_eq!(subjects(&s), ["New", "Keep"]);
    assert_eq!(s.server.uids("INBOX").len(), 2);
}

/// Review: a delete that starts after the server listed the folder's mail, and is even
/// done before the sync compares lists, is left out too. The sync's own connection may
/// not have heard of the delete yet, so the server can still hand out that mail.
#[tokio::test]
async fn a_delete_during_the_servers_list_is_left_out_also_when_it_is_already_done() {
    let (s, _pool, opts) = two_mails().await;
    s.server.deliver("INBOX", "New", "x@y.be", 3);
    let uid = s.store.message_location(victim(&s).id).unwrap().uid;
    let (leaving, store, inbox) = (opts.leaving.clone(), s.store.clone(), s.inbox().id);
    s.server.after_next_uid_list(move || {
        // A whole delete, start to end, while the server's list was on its way. The fake
        // server still has the mail, as a connection that has not seen the delete would.
        let marked = leaving.start(inbox, &[uid]);
        store.delete_uids(inbox, &[uid]).unwrap();
        drop(marked);
    });
    s.sync_with(&opts).await;
    assert_eq!(subjects(&s), ["New", "Keep"]);

    s.server.expunge("INBOX", uid);
    s.sync_with(&opts).await;
    assert_eq!(subjects(&s), ["New", "Keep"], "and the next sync agrees with the server");
}

/// Review: deleting the oldest mail kept here made a sync during the wait count it as
/// older mail on the server, and "Load older" brought it back.
#[tokio::test]
async fn the_oldest_mail_on_its_way_out_is_not_offered_as_older_mail() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.deliver("INBOX", "Delete me", "x@y.be", 1);
    s.server.deliver("INBOX", "Keep", "x@y.be", 2);
    s.sync().await;
    let opts = SyncOptions::default();
    let pool = Arc::new(s.pool().with_leaving(opts.leaving.clone()));
    let gate = s.server.hold_moves();
    let delete = delete_in_background(&s, &pool).await;
    s.sync_with(&opts).await;
    let inbox = s.inbox().id;
    assert_eq!(s.store.older_on_server(inbox).unwrap(), 0, "no older mail to offer");
    let r = rustle_engine::load_older(&s.store, &s.server, s.creds.as_ref(), &s.account, inbox, &opts).await.unwrap();
    assert_eq!((r.loaded, r.remaining), (0, 0));
    assert_eq!(subjects(&s), ["Keep"]);
    gate.add_permits(1);
    delete.await.unwrap().unwrap();
}

/// The other way round: a delete the server refuses must still come back, also when a
/// sync during the wait left it out (that sync may not mark the folder as up to date).
#[tokio::test]
async fn a_failed_delete_comes_back_after_a_sync_left_it_out() {
    let (s, pool, opts) = two_mails().await;
    let gate = s.server.hold_moves();
    let delete = delete_in_background(&s, &pool).await;
    s.sync_with(&opts).await;
    assert_eq!(subjects(&s), ["Keep"]);

    s.server.fail_actions(true);
    gate.add_permits(1);
    assert!(delete.await.unwrap().is_err());
    s.server.fail_actions(false);
    s.sync_with(&opts).await;
    assert_eq!(subjects(&s), ["Delete me", "Keep"], "back in the list after the next sync");
}

/// Emptying Trash takes its mail out first as well.
#[tokio::test]
async fn a_sync_while_trash_is_emptied_does_not_fill_it_again() {
    let (s, pool, opts) = two_mails().await;
    pool.delete_messages(&[victim(&s).id]).await.unwrap();
    s.sync_with(&opts).await;
    let trash = folder_id(&s, "Trash");
    assert_eq!(s.store.count_messages(trash).unwrap(), 1);

    let gate = s.server.hold_moves();
    let empty = tokio::spawn({
        let pool = pool.clone();
        async move { pool.empty_folder(trash).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while s.store.count_messages(trash).unwrap() != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    s.sync_with(&opts).await;
    assert_eq!(s.store.count_messages(trash).unwrap(), 0, "still empty while the server works");
    gate.add_permits(1);
    empty.await.unwrap().unwrap();
    s.sync_with(&opts).await;
    assert_eq!(s.store.count_messages(trash).unwrap(), 0);
}

/// The same through the engine: its syncs and its deletes share what is leaving.
#[test]
fn the_engine_does_not_bring_back_mail_whose_delete_waits() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (s, _pool, _opts) = rt.block_on(two_mails());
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
    let gate = s.server.hold_moves();
    handle.send(Command::Delete(vec![victim(&s).id]));
    let next = |wanted: fn(&Event) -> bool| {
        rt.block_on(async {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap();
                if wanted(&event) {
                    return event;
                }
            }
        })
    };
    let inbox = s.inbox().id;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while s.store.count_messages(inbox).unwrap() != 1 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the delete takes the row out first")
    });

    handle.send(Command::SyncAccount(s.account.id));
    next(|e| matches!(e, Event::SyncFinished { .. }));
    assert_eq!(subjects(&s), ["Keep"], "the sync during the wait left the deleted mail out");

    gate.add_permits(1);
    next(|e| matches!(e, Event::Relocated { .. }));
    assert_eq!(s.server.uids("Trash").len(), 1);
    handle.shutdown();
}

/// Review: a delete that failed while a sync was running only asked for a sync, which was
/// skipped ("already running"); that running sync had left the mail out, so it stayed
/// gone until the next timed sync. Now one more sync follows.
#[test]
fn a_delete_that_fails_during_a_sync_comes_back_without_waiting_for_the_timer() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let (s, _pool, _opts) = rt.block_on(two_mails());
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
    let next = |wanted: fn(&Event) -> bool| {
        rt.block_on(async {
            loop {
                let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap();
                if wanted(&event) {
                    return event;
                }
            }
        })
    };
    let gate = s.server.hold_moves();
    handle.send(Command::Delete(vec![victim(&s).id]));
    let inbox = s.inbox().id;
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while s.store.count_messages(inbox).unwrap() != 1 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the delete takes the row out first")
    });

    // A slow sync starts while the delete waits; then the server refuses the delete.
    s.server.slow_open(Some(Duration::from_millis(100)));
    handle.send(Command::SyncAccount(s.account.id));
    next(|e| matches!(e, Event::SyncStarted { .. }));
    s.server.fail_actions(true);
    gate.add_permits(1);
    next(|e| matches!(e, Event::RelocateFailed { .. }));
    s.server.fail_actions(false);
    next(|e| matches!(e, Event::SyncFinished { .. }));
    s.server.slow_open(None);
    next(|e| matches!(e, Event::SyncFinished { .. }));
    assert_eq!(subjects(&s), ["Delete me", "Keep"], "back after the sync that followed");
    handle.shutdown();
}

#[tokio::test(start_paused = true)]
async fn a_move_from_the_old_generation_does_not_hide_a_reused_uid() {
    let s = setup();
    s.server.add_folder("Work", None);
    let uid = s.server.deliver("INBOX", "Old", "a@example.org", 1);
    s.sync().await;
    let opts = SyncOptions::default();
    let pool = s.pool().with_leaving(opts.leaving.clone());
    let ids = [s.first_inbox_message().id];
    s.server.slow_open(Some(Duration::from_secs(10)));
    let moving = pool.move_messages(&ids, folder_id(&s, "Work"));
    tokio::pin!(moving);
    assert!(futures::poll!(&mut moving).is_pending());
    assert!(subjects(&s).is_empty());

    s.server.slow_open(None);
    s.server.expunge("INBOX", uid);
    s.server.reset_uid_validity("INBOX");
    assert_eq!(s.server.deliver("INBOX", "Replacement", "b@example.org", 2), uid);
    s.server.deliver("INBOX", "Next", "c@example.org", 3);
    s.sync_with(&opts).await;
    assert!(moving.await.is_err());
    s.sync_with(&opts).await;
    assert!(s.server.uids("Work").is_empty());
    assert_eq!(subjects(&s), ["Next", "Replacement"]);
    assert_eq!(s.store.older_on_server(s.inbox().id).unwrap(), 0);
}

// Review 23 Dec 2026 (ES-1): "Empty" Trash or Junk, and deleting a folder for good, also
// destroyed mail that a move was taking out but had not yet sent to the server.

/// One mail in `from`, synced; a pool that shares its leaving mail with `opts`.
async fn one_mail_in(from: &str) -> (Setup, Arc<rustle_engine::SessionPool>, SyncOptions, rustle_domain::MessageId) {
    let s = setup();
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    s.server.add_folder("Junk", Some(FolderRole::Junk));
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver(from, "Keep me", "shop@example.org", 100);
    let opts = SyncOptions::default();
    s.sync_with(&opts).await;
    let pool = Arc::new(s.pool().with_leaving(opts.leaving.clone()));
    let id = s.store.visible_mail_ids(folder_id(&s, from)).unwrap()[0].1;
    (s, pool, opts, id)
}

async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(20)).await;
}

/// Opening a mail marks it read, and the move right after it waits for that to be sent.
/// `after_move` runs in that wait.
async fn move_behind_a_read_mark<T>(
    s: &Setup,
    pool: &Arc<rustle_engine::SessionPool>,
    id: rustle_domain::MessageId,
    to: &str,
    after_move: impl Future<Output = T>,
) -> (Result<rustle_domain::AccountId, rustle_engine::EngineError>, T) {
    s.server.slow_open(Some(Duration::from_millis(300)));
    let read = pool.start_flags(id, FlagChange { seen: Some(true), ..Default::default() });
    let read = tokio::spawn({
        let pool = pool.clone();
        async move { pool.send_flags(read).await }
    });
    a_moment().await;
    let (pool, to) = (pool.clone(), folder_id(s, to));
    let moving = tokio::spawn(async move { pool.move_messages(&[id], to).await });
    a_moment().await;
    let other = after_move.await;
    let moved = moving.await.unwrap();
    read.await.unwrap().unwrap();
    (moved, other)
}

/// "Not junk", then "Empty" Junk while a timed sync of the Inbox is running: the move to
/// the Inbox waits for that sync, and Empty came first.
#[tokio::test(start_paused = true)]
async fn emptying_junk_keeps_the_mail_marked_not_junk_that_waits_for_an_inbox_sync() {
    let (s, pool, opts, id) = one_mail_in("Junk").await;
    let (inbox, junk) = (s.inbox().id, folder_id(&s, "Junk"));
    let creds = s.creds.credentials(&s.account).await.unwrap();
    let mut watch = s.server.connect(&s.account, &creds).await.unwrap();
    s.server.slow_open(Some(Duration::from_millis(1000)));
    let sync = tokio::spawn({
        let (store, opts) = (s.store.clone(), opts.clone());
        async move { rustle_engine::sync::sync_folders_on(&store, watch.as_mut(), &[inbox], &opts).await }
    });
    a_moment().await;
    s.server.slow_open(Some(Duration::from_millis(100)));
    a_moment().await;
    let moving = tokio::spawn({
        let pool = pool.clone();
        async move { pool.move_messages(&[id], inbox).await }
    });
    a_moment().await;
    let (_, deleted) = pool.empty_folder(junk).await.unwrap();
    moving.await.unwrap().unwrap();
    sync.await.unwrap().unwrap();
    assert_eq!(deleted, 0, "the mail being moved is not counted as deleted");
    assert_eq!(s.server.uids("INBOX").len(), 1, "the mail marked Not junk is kept");
    assert!(s.server.uids("Junk").is_empty());
}

#[tokio::test(start_paused = true)]
async fn emptying_trash_keeps_the_mail_of_a_move_that_waits_for_a_read_mark() {
    let (s, pool, _opts, id) = one_mail_in("Trash").await;
    s.server.deliver("Trash", "Junk mail", "spam@example.org", 200);
    let trash = folder_id(&s, "Trash");
    let (moved, emptied) = move_behind_a_read_mark(&s, &pool, id, "Archive", pool.empty_folder(trash)).await;
    moved.unwrap();
    assert_eq!(emptied.unwrap().1, 1, "only the mail that stays in Trash");
    assert_eq!(s.server.uids("Archive").len(), 1, "the moved mail is kept");
    assert!(s.server.uids("Trash").is_empty());
}

/// The move Empty left alone can still fail. The mail then stays in Trash, also in the list.
#[tokio::test(start_paused = true)]
async fn mail_of_a_move_that_failed_during_empty_trash_stays_in_trash() {
    let (s, pool, _opts, id) = one_mail_in("Trash").await;
    let trash = folder_id(&s, "Trash");
    s.server.refuse_moves_from("Trash");
    let (moved, emptied) = move_behind_a_read_mark(&s, &pool, id, "Archive", pool.empty_folder(trash)).await;
    moved.unwrap_err();
    emptied.unwrap();
    assert_eq!(s.server.uids("Trash").len(), 1);
    assert_eq!(s.store.visible_mail_ids(trash).unwrap().len(), 1, "still in the list");
}

/// Without a Trash folder, deleting a folder deletes its mail for good. A move out of it
/// that still waits goes first.
#[tokio::test(start_paused = true)]
async fn deleting_a_folder_for_good_keeps_the_mail_being_moved_out_of_it() {
    let s = setup();
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "Keep me", "shop@example.org", 100);
    s.sync().await;
    let pool = Arc::new(s.pool());
    let work = folder_id(&s, "Work");
    let id = s.store.visible_mail_ids(work).unwrap()[0].1;
    let delete = pool.delete_folder_confirmed(work, true);
    let (moved, deleted) = move_behind_a_read_mark(&s, &pool, id, "Archive", delete).await;
    moved.unwrap();
    assert_eq!(s.server.uids("Archive").len(), 1, "the moved mail is kept");
    deleted.unwrap();
    assert!(!s.server.has_folder("Work"));
}

/// A move asked for while the folder delete waits for a connection: the folder is kept,
/// rather than deleting that mail with it.
#[tokio::test(start_paused = true)]
async fn a_folder_is_not_deleted_while_a_move_out_of_it_waits_behind_the_delete() {
    let s = setup();
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "Keep me", "shop@example.org", 100);
    s.server.deliver("INBOX", "Other", "shop@example.org", 100);
    s.sync().await;
    let pool = Arc::new(s.pool());
    let (work, archive) = (folder_id(&s, "Work"), folder_id(&s, "Archive"));
    let id = s.store.visible_mail_ids(work).unwrap()[0].1;
    let other = s.first_inbox_message().id;
    s.server.slow_open(Some(Duration::from_millis(300)));
    // A download keeps one connection busy, so the delete (which needs both) waits.
    let busy = tokio::spawn({
        let pool = pool.clone();
        async move { pool.fetch_body(other).await }
    });
    a_moment().await;
    let deleting = tokio::spawn({
        let pool = pool.clone();
        async move { pool.delete_folder_confirmed(work, true).await }
    });
    a_moment().await;
    let moved = pool.move_messages(&[id], archive).await;
    busy.await.unwrap().unwrap();
    deleting.await.unwrap().unwrap_err();
    moved.unwrap();
    assert_eq!(s.server.uids("Archive").len(), 1);
}
