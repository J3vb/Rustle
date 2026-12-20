//! Regression tests for flag changes that wait in line: their place in it, and giving
//! up together when the server cannot be reached.

use super::*;

fn read() -> rustle_engine::FlagChange {
    rustle_engine::FlagChange { seen: Some(true), ..Default::default() }
}

fn unread() -> rustle_engine::FlagChange {
    rustle_engine::FlagChange { seen: Some(false), ..Default::default() }
}

/// Review (PR 61, left for later): the place in line was taken inside the task that sends
/// the change. Two quick clicks start two tasks, and the second task could start first:
/// "read" then "unread" ended read.
#[tokio::test]
async fn the_place_in_line_is_the_order_of_the_clicks_not_of_the_tasks() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let first = pool.start_flags(m.id, read());
    let second = pool.start_flags(m.id, unread());
    // The task of the second click runs first.
    let (b, a) = tokio::join!(pool.send_flags(second), pool.send_flags(first));
    a.unwrap();
    b.unwrap();
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(!s.server.flags("INBOX", uid).unwrap().seen, "the last click was unread");
    assert!(!s.store.message_flags(m.id).unwrap().seen);
    assert_eq!(pool.flag_changes_on_their_way(m.id), 0);
}

#[tokio::test]
async fn a_bulk_change_keeps_its_place_in_line_too() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let first = pool.start_flags_many(&[m.id], read());
    let second = pool.start_flags(m.id, unread());
    let (b, a) = tokio::join!(pool.send_flags(second), pool.send_flags_many(first));
    assert_eq!(a.changed, 1);
    b.unwrap();
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(!s.server.flags("INBOX", uid).unwrap().seen, "the last click was unread");
}

/// Review (PR 61, left for later): with the line down, every flag click that waited in
/// line tried the server in turn and was taken back after a time-out of its own.
#[tokio::test]
async fn flag_clicks_waiting_behind_one_that_cannot_reach_the_server_are_taken_back_together() {
    let s = setup();
    for (subject, date) in [("A", 100), ("B", 200), ("C", 300)] {
        s.server.deliver("INBOX", subject, "a@example.com", date);
    }
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    s.server.unreachable(true);
    let before = s.server.connect_count();
    let started: Vec<_> = ids.iter().map(|id| pool.start_flags(*id, read())).collect();
    let sent = futures::future::join_all(started.into_iter().map(|st| pool.send_flags(st))).await;
    assert!(sent.iter().all(|r| r.as_ref().is_err_and(|e| e.connection_lost())), "{sent:?}");
    assert_eq!(s.server.connect_count() - before, 1, "only the first click tried the server");
    for id in &ids {
        assert!(!s.store.message_flags(*id).unwrap().seen, "taken back");
        assert_eq!(pool.flag_changes_on_their_way(*id), 0);
    }
    // A click made after that tries again, and the server is back.
    s.server.unreachable(false);
    let after = pool.set_flags(ids[0], read()).await.unwrap();
    assert!(after.seen);
    let uid = s.store.message_location(ids[0]).unwrap().uid;
    assert!(s.server.flags("INBOX", uid).unwrap().seen);
}

/// Review: one connection that broke took back every click waiting behind it, although
/// a new connection would have worked.
#[tokio::test]
async fn one_broken_connection_does_not_take_back_the_clicks_behind_it() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    s.server.lose_connection_on("INBOX", 1);
    let first = pool.start_flags(ids[0], read());
    let second = pool.start_flags(ids[1], read());
    let (a, b) = tokio::join!(pool.send_flags(first), pool.send_flags(second));
    assert!(a.is_err_and(|e| e.connection_lost()));
    assert!(b.unwrap().seen, "tried on a new connection");
}

/// A refused sign-in is the same: the clicks behind it do not each try to log in, which
/// looks like an attack to a mail server. After a new sign-in they try again.
#[tokio::test]
async fn flag_clicks_behind_a_refused_sign_in_do_not_each_log_in() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    s.server.reject_login(true);
    let before = s.server.connect_count();
    let first = pool.start_flags(ids[0], read());
    let second = pool.start_flags(ids[1], read());
    let waiting = pool.start_flags(ids[1], unread());
    assert!(pool.send_flags(first).await.is_err_and(|e| e.is_auth()));
    assert!(pool.send_flags(second).await.is_err_and(|e| e.is_auth()));
    assert_eq!(s.server.connect_count() - before, 1);
    // Signed in again: what still waited tries the server.
    s.server.reject_login(false);
    pool.forget(s.account.id).await;
    pool.send_flags(waiting).await.unwrap();
}

/// The same for "mark as read" over two folders: the second folder of the account does
/// not wait for a time-out of its own either.
#[tokio::test]
async fn a_bulk_change_gives_up_on_the_other_folders_of_a_server_it_cannot_reach() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("Archive", "X", "a@example.com", 200);
    s.sync().await;
    let a = s.first_inbox_message().id;
    let x = s.store.list_messages(folder_id(&s, "Archive"), 10, 0).unwrap()[0].id;
    let pool = s.pool();
    s.server.unreachable(true);
    let before = s.server.connect_count();
    let report = pool.set_flags_many(&[a, x], read()).await;
    assert_eq!(report.changed, 0);
    assert!(report.error.as_ref().is_some_and(|e| e.connection_lost()), "{:?}", report.error);
    assert_eq!(s.server.connect_count() - before, 1);
    assert!(!s.store.message_flags(a).unwrap().seen && !s.store.message_flags(x).unwrap().seen);
}

/// Review: a bulk change is now shown in its own task. "Unread" right after a bulk
/// "read", both refused: the mail goes back to how it was before either.
#[tokio::test]
async fn a_click_right_after_a_bulk_change_both_refused_leave_the_mail_as_it_was() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let bulk = pool.start_flags_many(&[m.id], read());
    let click = pool.start_flags(m.id, unread());
    s.server.fail_actions(true);
    let (report, clicked) = tokio::join!(pool.send_flags_many(bulk), pool.send_flags(click));
    assert!(report.error.is_some());
    // The click is refused too, or (when the bulk change was already taken back) it
    // changes nothing.
    assert!(clicked.map_or(true, |f| !f.seen));
    assert!(!s.store.message_flags(m.id).unwrap().seen, "unread, as on the server");
    assert_eq!(pool.flag_changes_on_their_way(m.id), 0);
}

/// Review: "read" on a mail shown read only because an older change was still on its
/// way looked like no change and was dropped. When that older change failed, the mail
/// went back to unread although the last click said read.
#[tokio::test]
async fn a_click_like_the_change_still_on_its_way_is_kept_when_that_one_fails() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let folder = pool.start_mark_folder_read(s.inbox().id);
    let click = pool.start_flags(m.id, read());
    // Slow, so the click is shown while the folder change is still on its way.
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.fail_actions(true);
    let retry_works = async {
        // The folder change is refused; the click comes after it and gets through.
        let report = pool.send_flags_many(folder).await;
        s.server.fail_actions(false);
        report
    };
    let (report, clicked) = tokio::join!(retry_works, pool.send_flags(click));
    assert!(report.error.is_some());
    assert!(clicked.unwrap().seen);
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(s.server.flags("INBOX", uid).unwrap().seen, "the last click was read");
    assert!(s.store.message_flags(m.id).unwrap().seen);
}

/// Review: a try that began before a new sign-in and failed after it took back the
/// clicks made after the sign-in too.
#[tokio::test]
async fn a_failure_from_before_a_new_sign_in_does_not_take_back_later_clicks() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    pool.fetch_body(ids[0]).await.unwrap();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let early = pool.start_flags(ids[0], read());
    let later = pool.start_flags(ids[1], read());
    // While the early change is on its way, its connection breaks, the next login is
    // refused, and the account is signed in again (all before its try fails).
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.server.reject_login(true);
        s.server.drop_connections();
        pool.forget(s.account.id).await;
    };
    let (failed, ()) = tokio::join!(pool.send_flags(early), meanwhile);
    assert!(failed.is_err_and(|e| e.is_auth()));
    s.server.reject_login(false);
    s.server.slow_open(None);
    assert!(pool.send_flags(later).await.unwrap().seen, "tried after the new sign-in");
}

/// Mails sent again only behind an older change for the same flag are not counted as changed.
#[tokio::test]
async fn a_bulk_change_counts_only_mails_that_change() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    let click = pool.start_flags(ids[0], read());
    let bulk = pool.start_flags_many(&ids, read());
    let (clicked, report) = tokio::join!(pool.send_flags(click), pool.send_flags_many(bulk));
    clicked.unwrap();
    assert_eq!(report.changed, 1, "only B changed");
    assert!(report.error.is_none());
}

/// Review: "mark folder read" left out a mail shown read only because a "read" click was
/// still on its way. When that click failed, the mail ended unread.
#[tokio::test]
async fn mark_folder_read_covers_a_mail_whose_read_click_is_still_on_its_way() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.fail_actions(true);
    let click = pool.start_flags(m.id, read());
    let folder = pool.start_mark_folder_read(s.inbox().id);
    let click_fails_then_server_is_back = async {
        let clicked = pool.send_flags(click).await;
        s.server.fail_actions(false);
        clicked
    };
    let (clicked, report) = tokio::join!(click_fails_then_server_is_back, pool.send_flags_many(folder));
    assert!(clicked.is_err());
    assert!(report.error.is_none(), "{:?}", report.error);
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(s.server.flags("INBOX", uid).unwrap().seen, "the folder was marked read last");
    assert!(s.store.message_flags(m.id).unwrap().seen);
}

/// A plain no from the server is about that mail: the next click still tries.
#[tokio::test]
async fn a_refused_flag_change_does_not_take_back_the_clicks_behind_it() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    s.server.fail_actions(true);
    let first = pool.start_flags(ids[0], read());
    let second = pool.start_flags(ids[1], read());
    let failed = pool.send_flags(first).await;
    assert!(failed.is_err_and(|e| !e.connection_lost()));
    s.server.fail_actions(false);
    assert!(pool.send_flags(second).await.unwrap().seen);
}

/// Review: "mark folder read" took its place in line inside its task, after a click on
/// one of its mails that came right after it. That mail ended read.
#[tokio::test]
async fn a_click_right_after_mark_folder_read_has_the_last_word() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let folder = pool.start_mark_folder_read(s.inbox().id);
    let click = pool.start_flags(m.id, unread());
    let (b, a) = tokio::join!(pool.send_flags(click), pool.send_flags_many(folder));
    assert_eq!(a.changed, 2);
    b.unwrap();
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(!s.server.flags("INBOX", uid).unwrap().seen, "the last click was unread");
    assert!(!s.store.message_flags(m.id).unwrap().seen);
}

#[tokio::test]
async fn a_move_waits_for_a_flag_requested_before_it() {
    let s = setup();
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    let ids = [s.first_inbox_message().id];
    let flag = pool.start_flags(ids[0], rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
    let moving = pool.move_messages(&ids, folder_id(&s, "Archive"));
    let (moved, flagged) = tokio::join!(biased; moving, pool.send_flags(flag));
    flagged.unwrap();
    moved.unwrap();
    assert!(s.server.flags("Archive", 1).unwrap().flagged);
}

#[tokio::test]
async fn only_acknowledged_flags_reach_other_gmail_labels() {
    let s = setup();
    s.server.add_folder("All", Some(FolderRole::All));
    for path in ["INBOX", "All"] {
        s.server.deliver(path, "A", "a@example.com", 100);
    }
    s.sync().await;
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.fail_stores_after(1);
    let pool = s.pool();
    let id = s.first_inbox_message().id;
    let first = pool.start_flags(id, read());
    let second = pool.start_flags(id, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
    let (seen, rejected) = tokio::join!(pool.send_flags(first), pool.send_flags(second));
    seen.unwrap();
    assert!(rejected.is_err());
    let copy = s.store.list_messages(folder_id(&s, "All"), 1, 0).unwrap();
    assert!(copy[0].flags.seen && !copy[0].flags.flagged);
    assert_eq!(copy[0].flags, s.store.message_flags(id).unwrap());
}

#[tokio::test]
async fn mark_folder_read_includes_older_mail_and_leaves_snoozes_and_new_deliveries_alone() {
    let s = setup();
    for date in 1..=5 {
        s.server.deliver("INBOX", "A", "a@example.com", date);
    }
    s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }).await;
    let inbox = s.inbox().id;
    let snoozed = s.first_inbox_message();
    s.store.snooze(&[snoozed.id], i64::MAX).unwrap();
    let later = s.server.deliver("INBOX", "After the sync", "a@example.com", 6);
    let report = s.pool().mark_folder_read(inbox).await;
    assert!(report.error.is_none());
    assert_eq!(report.changed, 4);
    assert_eq!(s.store.list_uids(inbox).unwrap(), [4, 5]);
    for uid in 1..=5 {
        assert_eq!(s.server.flags("INBOX", uid).unwrap().seen, uid != snoozed.uid);
    }
    assert!(!s.server.flags("INBOX", later).unwrap().seen);
    s.server.set_flags("INBOX", 1, Flags::default());
    assert_eq!(s.inbox().unread, 0);
    assert_eq!(s.pool().mark_folder_read(inbox).await.changed, 1, "no local unread mail");
    assert!(s.server.flags("INBOX", 1).unwrap().seen);
}

#[test]
fn an_offline_wake_returns_unread_once_and_retries_after_restarting() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let s = setup();
    let uid = s.server.deliver("INBOX", "A", "a@example.com", 100);
    let read = Flags { seen: true, ..Default::default() };
    s.server.set_flags("INBOX", uid, read);
    rt.block_on(s.sync());
    let id = s.first_inbox_message().id;
    s.store.snooze(&[id], 100).unwrap();
    s.server.unreachable(true);
    let due = s.store.take_due_snoozes(100).unwrap();
    assert_eq!(due, [id]);
    assert!(s.store.take_due_snoozes(101).unwrap().is_empty());
    assert!(rt.block_on(s.pool().set_flags_many(&due, unread())).error.is_some());
    assert!(s.store.has_pending_wake(id).unwrap());
    assert!(!s.store.message_flags(id).unwrap().seen);
    s.store.update_flags(s.inbox().id, &[(uid, read)], i64::MAX).unwrap();
    assert!(!s.store.message_flags(id).unwrap().seen, "a stale server answer must not undo the wake");

    s.server.unreachable(false);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    wait_until("the server confirmed the wake", || !s.store.has_pending_wake(id).unwrap());
    assert!(!s.server.flags("INBOX", uid).unwrap().seen);
    handle.shutdown();
}

#[tokio::test]
async fn explicit_mark_read_supersedes_a_pending_wake() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let id = s.first_inbox_message().id;
    s.store.snooze(&[id], 100).unwrap();
    s.store.unsnooze(&[id]).unwrap();
    assert!(s.store.has_pending_wake(id).unwrap());
    s.pool().set_flags(id, read()).await.unwrap();
    assert!(s.server.flags("INBOX", uid).unwrap().seen);
    assert!(!s.store.has_pending_wake(id).unwrap());
}

#[tokio::test(start_paused = true)]
async fn retry_wakes_does_not_hold_up_local_clicks_on_another_account() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.org", 100);
    s.sync().await;
    let a = s.first_inbox_message().id;
    s.store.snooze(&[a], 100).unwrap();
    s.store.unsnooze(&[a]).unwrap();

    let other = s.store.insert_account(&preset(Provider::Telenet, "other@telenet.be", "Other")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    for id in [s.account.id, other] {
        secrets.set(id, SecretKind::Password, "pw").unwrap();
    }
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let b =
        Setup { store: s.store.clone(), account: s.store.get_account(other).unwrap(), server: s.server.clone(), creds };
    b.sync().await;
    let mail = b.first_inbox_message().id;
    let pool = b.pool();
    s.server.slow_open(Some(Duration::from_secs(10)));
    let slow = pool.set_flags(a, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
    let retry = pool.retry_wakes(s.account.id);
    let click = pool.set_flags(mail, read());
    tokio::pin!(slow, retry, click);
    assert!(futures::poll!(&mut slow).is_pending());
    assert!(futures::poll!(&mut retry).is_pending());
    assert!(futures::poll!(&mut click).is_pending());
    assert!(s.store.message_flags(mail).unwrap().seen, "B must be updated before A finishes");
    let (slow, retry, click) = tokio::join!(slow, retry, click);
    slow.unwrap();
    retry.unwrap();
    click.unwrap();
    assert!(!s.store.has_pending_wake(a).unwrap());
}

#[tokio::test(start_paused = true)]
async fn retry_wakes_yields_to_a_read_click_while_waiting_for_store() {
    for refuse in [false, true] {
        let s = setup();
        let uid = s.server.deliver("INBOX", "A", "a@example.org", 100);
        s.sync().await;
        let id = s.first_inbox_message().id;
        s.store.snooze(&[id], 100).unwrap();
        s.store.unsnooze(&[id]).unwrap();
        let pool = s.pool();
        s.server.slow_open(Some(Duration::from_secs(10)));
        let slow = pool.set_flags(id, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
        let retry = pool.retry_wakes(s.account.id);
        let click = pool.set_flags(id, read());
        tokio::pin!(slow, retry, click);
        assert!(futures::poll!(&mut slow).is_pending());
        assert!(futures::poll!(&mut retry).is_pending());
        assert!(futures::poll!(&mut click).is_pending());
        assert!(s.store.message_flags(id).unwrap().seen);
        slow.await.unwrap();
        if refuse {
            s.server.fail_actions(true);
        }
        let (retry, click) = tokio::join!(retry, click);
        retry.unwrap();
        assert_eq!(click.is_err(), refuse);
        assert_eq!(s.store.message_flags(id).unwrap().seen, !refuse);
        assert_eq!(s.server.flags("INBOX", uid).unwrap().seen, !refuse);
        assert_eq!(s.store.has_pending_wake(id).unwrap(), refuse);
        if refuse {
            s.server.fail_actions(false);
            pool.retry_wakes(s.account.id).await.unwrap();
            assert!(!s.store.has_pending_wake(id).unwrap());
        }
    }
}

#[tokio::test]
async fn reading_another_label_settles_an_offline_wake_and_allows_later_server_changes() {
    for bulk in [false, true] {
        let s = setup();
        s.server.add_folder("All", Some(FolderRole::All));
        let uid = s.server.deliver("INBOX", "A", "a@example.com", 100);
        s.server.deliver("All", "A", "a@example.com", 100);
        s.sync().await;
        let inbox = s.first_inbox_message().id;
        let all = s.store.list_messages(folder_id(&s, "All"), 1, 0).unwrap()[0].id;
        s.store.snooze(&[inbox], 100).unwrap();
        s.server.unreachable(true);
        let due = s.store.take_due_snoozes(100).unwrap();
        assert!(s.pool().set_flags_many(&due, unread()).await.error.is_some());
        s.server.unreachable(false);

        let pool = s.pool();
        let flag = rustle_engine::FlagChange { flagged: Some(true), ..Default::default() };
        pool.set_flags(all, flag).await.unwrap();
        assert!(s.store.has_pending_wake(inbox).unwrap());
        if bulk {
            assert!(pool.set_flags_many(&[all], read()).await.error.is_none());
        } else {
            pool.set_flags(all, read()).await.unwrap();
        }
        assert!(s.store.message_flags(inbox).unwrap().seen);
        assert!(!s.store.has_pending_wake(inbox).unwrap());
        s.store.apply_unseen_and_flagged(s.inbox().id, &[uid], &[uid], i64::MAX).unwrap();
        assert!(!s.store.message_flags(inbox).unwrap().seen);
    }
}

/// The first change is opening the folder. Both other changes already know
/// their UIDs, but will get a connection only after the account has moved.
#[tokio::test(start_paused = true)]
async fn pending_flags_do_not_follow_identical_uids_to_a_new_server() {
    let mut s = setup();
    let uid = s.server.deliver("INBOX", "Original", "a@example.com", 100);
    s.sync().await;
    let old = s.inbox();
    let id = s.first_inbox_message().id;
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_secs(10)));
    let first = pool.set_flags(id, rustle_engine::FlagChange { answered: Some(true), ..Default::default() });
    let click = pool.set_flags(id, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
    let ids = [id];
    let bulk = pool.set_flags_many(&ids, read());
    tokio::pin!(first, click, bulk);
    assert!(futures::poll!(&mut first).is_pending());
    assert!(futures::poll!(&mut click).is_pending());
    assert!(futures::poll!(&mut bulk).is_pending());
    assert_eq!(pool.flag_changes_on_their_way(id), 3);

    let mut config = s.account.config.clone();
    config.imap.host = "other.example.org".into();
    s.store.set_servers(s.account.id, &config.imap, &config.smtp).unwrap();
    pool.forget(s.account.id).await;
    s.account = s.store.get_account(s.account.id).unwrap();
    s.server.slow_open(None);
    s.server.remove_folder("INBOX");
    s.server.add_folder("INBOX", Some(FolderRole::Inbox));
    assert_eq!(s.server.deliver("INBOX", "Unrelated", "b@example.com", 200), uid);
    s.sync().await;
    assert_eq!(s.inbox().uid_validity, old.uid_validity);
    assert_ne!(s.inbox().id, old.id);

    assert!(first.await.is_err());
    assert!(click.await.is_err());
    let report = bulk.await;
    assert!(report.error.is_some());
    assert_eq!(report.changed, 0);
    assert_eq!(pool.flag_changes_on_their_way(id), 0);
    let new = s.first_inbox_message();
    assert_eq!(s.server.flags("INBOX", uid), Some(Flags::default()));
    assert_eq!(new.flags, Flags::default());
    assert_eq!(pool.set_flags_many(&[new.id], read()).await.changed, 1);
    assert!(s.server.flags("INBOX", uid).unwrap().seen);
}

/// A lost connection makes the pool retry. The old name can already
/// identify another mailbox by the time the replacement connects.
#[tokio::test(start_paused = true)]
async fn a_retry_after_rename_leaves_the_old_path_alone() {
    let s = setup();
    s.server.add_folder("Work", None);
    let uid = s.server.deliver("Work", "Original", "a@example.com", 100);
    s.sync().await;
    let id = s.store.list_messages(folder_id(&s, "Work"), 1, 0).unwrap()[0].id;
    let pool = s.pool();
    pool.fetch_body(id).await.unwrap();
    let before = s.server.connect_count();
    s.server.slow_open(Some(Duration::from_secs(10)));
    s.server.lose_connection_on("Work", 1);
    let change = pool.set_flags(id, read());
    tokio::pin!(change);
    assert!(futures::poll!(&mut change).is_pending());

    s.store.rename_folder(s.account.id, "Work", "Renamed", "/").unwrap();
    s.server.add_folder("Renamed", None);
    assert_eq!(s.server.deliver("Renamed", "Original", "a@example.com", 100), uid);
    s.server.slow_open(None);
    assert!(change.await.is_err());
    assert_eq!(s.server.connect_count(), before + 1);
    assert!(!s.server.flags("Work", uid).unwrap().seen);
    assert!(!s.store.message_flags(id).unwrap().seen);
    assert!(pool.set_flags(id, read()).await.unwrap().seen);
    assert!(s.server.flags("Renamed", uid).unwrap().seen);
}

#[tokio::test]
async fn an_interrupted_rename_blocks_only_its_own_part_of_a_bulk_change() {
    let s = setup();
    s.server.add_folder("Work", None);
    let work_uid = s.server.deliver("Work", "Original", "a@example.com", 100);
    let inbox_uid = s.server.deliver("INBOX", "Other", "b@example.com", 200);
    s.sync().await;
    let work = s.store.folder(folder_id(&s, "Work")).unwrap();
    let id = s.store.list_messages(work.id, 1, 0).unwrap()[0].id;
    let pool = s.pool();
    s.store.begin_folder_rename(&work, "temporary").unwrap();
    let report = pool.set_flags_many(&[id, s.first_inbox_message().id], read()).await;
    assert!(report.error.is_some());
    assert_eq!(report.changed, 1);
    assert!(!s.store.message_flags(id).unwrap().seen);
    assert!(!s.server.flags("Work", work_uid).unwrap().seen);
    assert!(s.server.flags("INBOX", inbox_uid).unwrap().seen);
    s.store.finish_folder_rename(work.id, "temporary", false).unwrap();
    assert!(pool.set_flags(id, read()).await.unwrap().seen);
    assert!(s.server.flags("Work", work_uid).unwrap().seen);
}

#[tokio::test]
async fn same_folder_message_id_collision_cannot_acknowledge_another_wake() {
    for bulk in [false, true] {
        let s = setup();
        s.server.add_folder("All", Some(FolderRole::All));
        let deliver = |recipient: &str| {
            let raw = b"Message-ID: <collision@example.org>\r\nSubject: Notice\r\n\r\nHello";
            let uid = s.server.deliver_with_raw("INBOX", "Notice", "a@example.org", 100, raw.to_vec());
            s.server.set_recipient("INBOX", uid, recipient);
            s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
            uid
        };
        let a = deliver("first@example.org");
        let b = deliver("second@example.org");
        s.sync().await;
        let mail = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
        let find = |uid| mail.iter().find(|m| m.uid == uid).unwrap();
        assert_eq!(find(a).message_id_header.as_deref(), Some("<collision@example.org>"));
        assert_eq!(find(a).message_id_header, find(b).message_id_header);
        let (first, second) = (find(a).id, find(b).id);
        s.store.snooze(&[first], 100).unwrap();
        s.server.unreachable(true);
        let due = s.store.take_due_snoozes(100).unwrap();
        assert!(s.pool().set_flags_many(&due, unread()).await.error.is_some());
        s.server.unreachable(false);
        let pool = s.pool();
        if bulk {
            assert!(pool.set_flags_many(&[second], unread()).await.error.is_none());
        } else {
            pool.set_flags(second, unread()).await.unwrap();
        }
        assert!(s.store.has_pending_wake(first).unwrap());
        assert!(s.server.flags("INBOX", a).unwrap().seen);
        assert!(pool.set_flags_many(&[first], unread()).await.error.is_none());
        assert!(!s.store.has_pending_wake(first).unwrap());
        assert!(!s.server.flags("INBOX", a).unwrap().seen);
    }
}

#[tokio::test(start_paused = true)]
async fn a_queued_wake_follows_the_uid_returned_after_a_refused_delete() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    for path in ["INBOX", "Work"] {
        let uid = s.server.deliver(path, path, "a@example.org", 100);
        s.server.set_flags(path, uid, Flags { seen: true, ..Default::default() });
    }
    s.sync().await;
    let work = folder_id(&s, "Work");
    let first = s.first_inbox_message().id;
    let second = s.store.list_messages(work, 1, 0).unwrap()[0].id;
    s.store.snooze(&[first, second], 100).unwrap();
    let due = s.store.take_due_snoozes(100).unwrap();
    assert_eq!(due, [first, second]);

    // The batch already knows both UIDs but is still opening the first mailbox.
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_secs(10)));
    let wakes = pool.set_flags_many(&due, unread());
    tokio::pin!(wakes);
    assert!(futures::poll!(&mut wakes).is_pending());
    s.server.slow_open(None);
    s.server.refuse_folder_delete();
    assert!(s.pool().delete_folder(work).await.is_err());
    let returned = s.store.message_location(second).unwrap().uid;
    assert_eq!(returned, 2);
    assert_eq!(s.server.uids("Work"), [returned]);

    assert!(wakes.await.error.is_none());
    assert!(!s.server.flags("Work", returned).unwrap().seen);
    assert!(s.store.pending_wakes(s.account.id).unwrap().is_empty());
}

#[tokio::test]
async fn a_different_recipient_in_another_folder_cannot_confirm_a_wake() {
    for bulk in [false, true] {
        let s = setup();
        s.server.add_folder("All", Some(FolderRole::All));
        s.server.add_folder("Work", None);
        for (path, recipient) in [("INBOX", "one@example.org"), ("Work", "two@example.org")] {
            let raw = b"Message-ID: <collision@example.org>\r\n\r\nHello";
            let uid = s.server.deliver_with_raw(path, "Notice", "a@example.org", 100, raw.to_vec());
            s.server.set_recipient(path, uid, recipient);
            s.server.set_flags(path, uid, Flags { seen: true, ..Default::default() });
        }
        s.sync().await;
        let first = s.first_inbox_message();
        let other = &s.store.list_messages(folder_id(&s, "Work"), 1, 0).unwrap()[0];
        assert_eq!(first.message_id_header.as_deref(), Some("<collision@example.org>"));
        assert_eq!(first.message_id_header, other.message_id_header);
        s.store.snooze(&[first.id], 100).unwrap();
        s.server.unreachable(true);
        let due = s.store.take_due_snoozes(100).unwrap();
        assert!(s.pool().set_flags_many(&due, unread()).await.error.is_some());
        s.server.unreachable(false);

        let pool = s.pool();
        if bulk {
            assert!(pool.set_flags_many(&[other.id], unread()).await.error.is_none());
        } else {
            pool.set_flags(other.id, unread()).await.unwrap();
        }
        assert!(!s.server.flags("Work", other.uid).unwrap().seen);
        assert!(s.server.flags("INBOX", first.uid).unwrap().seen);
        assert_eq!(s.store.pending_wakes(s.account.id).unwrap(), [first.id]);
        assert!(pool.set_flags_many(&due, unread()).await.error.is_none());
        assert!(!s.server.flags("INBOX", first.uid).unwrap().seen);
    }
}

#[tokio::test]
async fn a_refused_flag_click_keeps_the_flag_set_by_an_earlier_rule() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "Invoice", "a@example.org", 1);
    s.sync().await;
    s.store
        .save_rule(&rustle_domain::Rule {
            id: None,
            account: s.account.id,
            field: rustle_domain::RuleField::Subject,
            contains: "Invoice".into(),
            action: rustle_domain::RuleAction::Flag,
            enabled: true,
        })
        .unwrap();
    let mail = s.first_inbox_message().id;
    let inbox = s.inbox().id;
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.fail_stores_after(1);
    let rule = rustle_engine::rules::on_folder(&s.store, &pool, inbox);
    tokio::pin!(rule);
    assert!(futures::poll!(&mut rule).is_pending());
    assert_eq!(pool.flag_changes_on_their_way(mail), 1);
    assert!(!s.store.message_flags(mail).unwrap().flagged);
    assert!(!s.server.flags("INBOX", uid).unwrap().flagged);

    let click = pool.set_flags(mail, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
    tokio::pin!(click);
    assert!(futures::poll!(&mut click).is_pending());
    assert_eq!(pool.flag_changes_on_their_way(mail), 2);
    assert!(s.store.message_flags(mail).unwrap().flagged);

    let (report, click) = tokio::join!(rule, click);
    let report = report.unwrap();
    assert_eq!(report.error, None);
    assert_eq!(report.acted, 1);
    assert!(click.is_err());
    assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    assert!(s.store.message_flags(mail).unwrap().flagged);
    assert_eq!(pool.flag_changes_on_their_way(mail), 0);
}
