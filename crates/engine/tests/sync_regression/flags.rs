//! Regression tests for flag changes: their order, and taking them back.

use super::*;

/// Review: over two connections "read" and then "unread" could reach the server the
/// other way round, and the mail ended up read.
#[tokio::test]
async fn flag_changes_reach_the_server_in_the_order_they_were_asked_for() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let m = msgs.iter().find(|m| m.subject == "A").unwrap();
    let pool = s.pool();
    // Two connections in the pool.
    s.server.slow_open(Some(Duration::from_millis(15)));
    let (a, b) = tokio::join!(pool.fetch_body(msgs[0].id), pool.fetch_body(msgs[1].id));
    a.unwrap();
    b.unwrap();
    // "Read" is slow on its connection, "unread" right after it would be fast on the other.
    s.server.slow_open(Some(Duration::from_millis(40)));
    let read = pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() });
    let unread = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.server.slow_open(None);
        pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(false), ..Default::default() }).await
    };
    let (read, unread) = tokio::join!(read, unread);
    read.unwrap();
    unread.unwrap();
    let uid = s.store.message_location(m.id).unwrap().uid;
    assert!(!s.server.flags("INBOX", uid).unwrap().seen, "the last click was unread");
    assert!(!s.store.message_flags(m.id).unwrap().seen);
}

/// Review: "mark all read" over two folders gave its turn back between the folders, so
/// a later click on one of the mails went to the server first and was overruled.
#[tokio::test]
async fn a_click_after_a_bulk_flag_change_over_two_folders_has_the_last_word() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("Archive", "X", "a@example.com", 200);
    s.sync().await;
    let a = s.first_inbox_message().id;
    let x = s.store.list_messages(folder_id(&s, "Archive"), 10, 0).unwrap()[0].id;
    let pool = s.pool();
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    s.server.slow_open(Some(Duration::from_millis(20)));
    let ids = [a, x];
    let unread = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        pool.set_flags(x, rustle_engine::FlagChange { seen: Some(false), ..Default::default() }).await
    };
    let (bulk, unread) = tokio::join!(pool.set_flags_many(&ids, read), unread);
    assert_eq!(bulk.changed, 2);
    unread.unwrap();
    let uid = s.store.message_location(x).unwrap().uid;
    assert!(!s.server.flags("Archive", uid).unwrap().seen, "the last click was unread");
    assert!(!s.store.message_flags(x).unwrap().seen);
}

/// Review: read, then unread, and the server refuses both. The second one went back to
/// its own "before", which was the first one's change: the mail showed as read.
#[tokio::test]
async fn two_flag_changes_that_both_fail_leave_the_mail_as_the_server_has_it() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    s.server.fail_actions(true);
    let read = pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() });
    let unread = async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(false), ..Default::default() }).await
    };
    let (read, unread) = tokio::join!(read, unread);
    assert!(read.is_err() && unread.is_err());
    assert!(!s.store.message_flags(m.id).unwrap().seen, "unread, as on the server");
    assert_eq!(pool.flag_changes_on_their_way(m.id), 0);
}

/// Review: the short "which flags changed" sync wrote its mark although a change was made
/// here while the server was asked. The next sync then took the folder for checked.
#[tokio::test]
async fn a_change_made_here_during_the_short_flags_question_keeps_the_folder_unchecked() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    assert!(s.store.sync_mark(s.inbox().id).unwrap().is_some());
    let b = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.subject == "B").unwrap();
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    s.server.slow_changed_since(Some(Duration::from_millis(40)));
    let change_here = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.store.set_message_flags(b.id, Flags { flagged: true, ..Default::default() }).unwrap();
    };
    let (report, ()) = tokio::join!(s.sync(), change_here);
    assert_eq!(s.server.take_changed_since_asks(), 1, "the short question was the one asked");
    assert_eq!(report.flag_changes, 1);
    assert_eq!(s.store.sync_mark(s.inbox().id).unwrap(), None, "the next sync looks at the folder again");
}

/// Review: a session that went stale on the server while it sat in the pool (it answers
/// "are you there", and BAD to the rest) made the first two clicks fail.
#[tokio::test(start_paused = true)]
async fn a_session_gone_stale_while_it_waited_is_replaced_at_the_first_click() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    tokio::time::advance(Duration::from_secs(120)).await;
    s.server.sessions_go_stale();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before + 1, "one new login did the work");
}

/// Review: a change for many mails counted the mails it had nothing to do for (already
/// read) as "on their way" until the whole change was done.
#[tokio::test]
async fn a_bulk_flag_change_does_not_hold_on_to_mail_it_skips() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    let pool = s.pool();
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    pool.set_flags(ids[0], read).await.unwrap();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let meanwhile = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        (pool.flag_changes_on_their_way(ids[0]), pool.flag_changes_on_their_way(ids[1]))
    };
    let (report, on_their_way) = tokio::join!(pool.set_flags_many(&ids, read), meanwhile);
    assert_eq!(report.changed, 1);
    assert_eq!(on_their_way, (0, 1), "only the mail that changes is on its way");
    assert_eq!(pool.flag_changes_on_their_way(ids[1]), 0, "and none when it is done");
}

/// Review: a mail marked read flipped back to unread when a sync wrote the server's old
/// flags while the change still waited for a connection.
#[tokio::test]
async fn a_flag_change_that_had_to_wait_is_written_again_when_the_server_has_it() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let change = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let old_flags_arrive = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.store.set_message_flags(m.id, Flags::default()).unwrap();
    };
    let (after, ()) = tokio::join!(pool.set_flags(m.id, change), old_flags_arrive);
    assert!(after.unwrap().seen);
    assert!(s.store.message_flags(m.id).unwrap().seen, "read here too, not only on the server");
}

/// Review: read, then at once unread again. When the first change came back it wrote
/// "read" over the newer "unread", and the mail flipped for a moment.
#[tokio::test]
async fn an_older_flag_change_does_not_write_over_a_newer_one_that_is_on_its_way() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let unread = rustle_engine::FlagChange { seen: Some(false), ..Default::default() };
    let first = pool.set_flags(m.id, read);
    let second = async {
        tokio::time::sleep(Duration::from_millis(5)).await;
        // The second change is slower: it is still on its way when the first comes back.
        s.server.slow_open(Some(Duration::from_millis(60)));
        pool.set_flags(m.id, unread).await
    };
    let looks = async {
        tokio::time::sleep(Duration::from_millis(45)).await;
        s.store.message_flags(m.id).unwrap().seen
    };
    let (a, b, seen_in_between) = tokio::join!(first, second, looks);
    a.unwrap();
    b.unwrap();
    assert!(!seen_in_between, "no flip back to read while the newer change is on its way");
    assert!(!s.store.message_flags(m.id).unwrap().seen);
}

/// Review: two changes on their way and a sync that wrote the server's old flags over
/// both: each change puts its own flag back when the server has it.
#[tokio::test]
async fn two_flag_changes_on_their_way_each_put_their_own_flag_back() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let star = rustle_engine::FlagChange { flagged: Some(true), ..Default::default() };
    let old_flags_arrive = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        s.store.set_message_flags(m.id, Flags::default()).unwrap();
    };
    let (a, b, ()) = tokio::join!(pool.set_flags(m.id, read), pool.set_flags(m.id, star), old_flags_arrive);
    a.unwrap();
    b.unwrap();
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(flags.seen && flags.flagged, "{flags:?}");
}

/// Review: a flag change that failed put back its whole old picture of the flags and so
/// took away a star that was set in the meantime.
#[tokio::test]
async fn a_failed_flag_change_takes_back_only_its_own_flag() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    s.server.fail_actions(true);
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let star_arrives = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = s.store.message_flags(m.id).unwrap();
        s.store.set_message_flags(m.id, Flags { flagged: true, ..now }).unwrap();
    };
    let (failed, ()) = tokio::join!(pool.set_flags(m.id, read), star_arrives);
    assert!(failed.is_err());
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(!flags.seen && flags.flagged, "unread again, the star stays: {flags:?}");
}

/// Review: read and star, one right after the other. The first change to finish last
/// wrote its own picture of the flags and the star was gone on screen.
#[tokio::test]
async fn two_quick_flag_changes_on_one_mail_both_stay() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let star = rustle_engine::FlagChange { flagged: Some(true), ..Default::default() };
    let (a, b) = tokio::join!(pool.set_flags(m.id, read), pool.set_flags(m.id, star));
    a.unwrap();
    b.unwrap();
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(flags.seen && flags.flagged, "{flags:?}");
}

/// Review: an empty folder was asked "which flags changed" too. Some servers say no to
/// that, and there is nothing to ask.
#[tokio::test]
async fn an_empty_folder_is_not_asked_which_flags_changed() {
    let s = setup();
    s.server.with_account_wide_modseq(true);
    s.server.add_folder("Empty", None);
    let uid = s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    s.server.take_changed_since_asks();
    let report = s.sync().await;
    assert_eq!(report.flag_changes, 1);
    assert_eq!(s.server.take_changed_since_asks(), 1, "only the folder that holds mail is asked");
}

/// Audit H13.2: a change for more than one command's worth of mail failed on its second
/// command, and the mails the server had already taken were shown as before here too.
#[tokio::test]
async fn a_bulk_change_that_fails_halfway_keeps_what_the_server_took() {
    check_partial_bulk_change(false).await;
}

#[tokio::test]
async fn losing_the_retry_connection_does_not_undo_acknowledged_batches() {
    check_partial_bulk_change(true).await;
}

async fn check_partial_bulk_change(lose_connection: bool) {
    let s = setup();
    for n in 0..505 {
        s.server.deliver("INBOX", &format!("M{n}"), "a@example.com", 100 + n);
    }
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 1000, 0).unwrap();
    assert_eq!(msgs.len(), 505);
    let ids: Vec<_> = msgs.iter().map(|m| m.id).collect();
    let pool = s.pool();
    if lose_connection {
        pool.fetch_body(ids[0]).await.unwrap();
        s.server.lose_store_then_fail_open(1);
    } else {
        s.server.fail_stores_after(1);
    }
    let before = s.server.connect_count();
    let read = rustle_engine::FlagChange { seen: Some(true), ..Default::default() };
    let report = pool.set_flags_many(&ids, read).await;
    assert!(report.error.is_some(), "the second command failed");
    if lose_connection {
        assert_eq!(s.server.connect_count(), before + 1, "the failed connection was replaced");
    }
    assert_eq!(report.changed, 500, "the first command went through");
    let mut seen_here = 0;
    for id in &ids {
        let here = s.store.message_flags(*id).unwrap().seen;
        let uid = s.store.message_location(*id).unwrap().uid;
        assert_eq!(here, s.server.flags("INBOX", uid).unwrap().seen, "same as the server");
        seen_here += usize::from(here);
        assert_eq!(pool.flag_changes_on_their_way(*id), 0);
    }
    assert_eq!(seen_here, 500);
}
