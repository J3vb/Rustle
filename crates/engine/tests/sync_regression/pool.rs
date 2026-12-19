//! Regression tests for the pooled connections: reuse, lost connections, folder edits, short syncs.

use super::*;

/// First real test: Gmail counts changes for the whole account, so one mail read in the
/// Inbox made the next sync read every folder in full (15 folders, about 8 seconds).
#[tokio::test]
async fn a_change_counter_for_the_whole_account_does_not_make_every_folder_be_read_in_full() {
    let s = setup();
    s.server.with_account_wide_modseq(true);
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.server.deliver("Sent", "Sent one", "me@example.com", 50);
    s.sync().await;
    s.server.take_sync_work();
    assert_eq!(s.sync().await.unchanged_folders, 2);
    assert_eq!(s.server.take_changed_since_asks(), 0, "nothing moved: nothing is asked");

    s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.flag_changes, r.unchanged_folders), (1, 1), "the read mail is seen, Sent had nothing");
    assert_eq!(s.inbox().unread, 0);
    assert_eq!(s.server.take_sync_work(), (0, 0, 0), "no UID list, no fetch of all flags, no searches");
    assert_eq!(s.server.take_changed_since_asks(), 2, "one short question for each folder");
    assert_eq!(s.sync().await.unchanged_folders, 2, "and the next sync skips both again");

    // New mail is still a full look at that folder, and only a short question for the other.
    s.server.deliver("INBOX", "New", "a@example.com", 500);
    let r = s.sync().await;
    assert_eq!((r.new_messages, r.unchanged_folders), (1, 1));
    assert_eq!(s.server.take_sync_work(), (1, 1, 0));
    assert_eq!(s.server.take_changed_since_asks(), 1);
}

#[tokio::test]
async fn a_server_that_cannot_say_what_changed_gets_the_full_look_as_before() {
    let s = setup();
    s.server.without_changed_since(true);
    let uid = s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    s.sync().await;
    s.server.take_sync_work();
    s.server.set_flags("INBOX", uid, Flags { flagged: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!(r.flag_changes, 1);
    assert_eq!(s.server.take_sync_work(), (1, 1, 0), "UID list and flags of INBOX, as before");
    assert!(s.first_inbox_message().flags.flagged);
}

/// First real test: Outlook has no change counter. 25 folders took 5.5 seconds with nothing
/// changed: three questions a folder, also for the ten empty ones.
#[tokio::test]
async fn without_a_change_counter_a_big_folder_gets_three_searches_and_an_empty_one_nothing() {
    let s = setup();
    s.server.without_modseq(true);
    for i in 0..501 {
        s.server.deliver("INBOX", "Bulk", "a@example.com", 100 + i);
    }
    s.sync().await;
    s.server.take_sync_work();
    let first = s.server.uids("INBOX")[0];
    s.server.set_flags("INBOX", first, Flags { seen: true, ..Default::default() });
    let r = s.sync().await;
    assert_eq!((r.unchanged_folders, r.flag_changes), (2, 1));
    assert_eq!(s.server.take_sync_work(), (0, 0, 3), "above 500 mails: unread, flagged and tag searches only");
}

/// First real test: 12 deletes made 12 extra logins, because the look at Trash after each
/// delete opened a connection of its own.
#[tokio::test]
async fn a_run_of_deletes_and_the_look_at_trash_after_each_use_one_connection() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    for (date, subject) in ["one", "two", "three"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "x@y.be", date as i64 + 1);
    }
    s.sync().await;
    let pool = s.pool();
    let trash = folder_id(&s, "Trash");
    let before = s.server.connect_count();
    let opts = SyncOptions::default();
    for m in s.store.list_messages(s.inbox().id, 10, 0).unwrap() {
        pool.delete_messages(&[m.id]).await.unwrap();
        let report = pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
        assert_eq!(report.new_messages, 1, "the deleted mail shows up in Trash");
    }
    assert_eq!(s.server.connect_count(), before + 1, "one login for all of it");
    assert_eq!(s.store.list_messages(trash, 10, 0).unwrap().len(), 3);
}

/// Review of the fix above: quick deletes overlap. The look at Trash still had the
/// connection when the next delete came, and that delete logged in again. Now there are
/// two connections for an account at most, and who comes third waits.
#[tokio::test]
async fn deletes_that_overlap_wait_for_the_connection_and_do_not_log_in_again() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    for (date, subject) in ["one", "two", "three", "four"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "x@y.be", date as i64 + 1);
    }
    s.sync().await;
    let pool = s.pool();
    let trash = folder_id(&s, "Trash");
    let opts = SyncOptions::default();
    s.server.slow_open(Some(Duration::from_millis(15)));
    let before = s.server.connect_count();
    let all = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| {
        let (pool, opts) = (&pool, &opts);
        let account = s.account.id;
        async move {
            let (ids, folders) = ([m.id], [trash]);
            let delete = pool.delete_messages(&ids);
            let look = pool.refresh_folders(account, &folders, opts);
            let (deleted, looked) = tokio::join!(delete, look);
            deleted.unwrap();
            looked.unwrap();
        }
    });
    futures::future::join_all(all).await;
    assert_eq!(s.server.connect_count(), before + 2, "two logins at most, however much overlaps");
    pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    assert_eq!(s.store.list_messages(trash, 10, 0).unwrap().len(), 4);
}

/// Review: a change counter that went down (a mailbox that was restored) made "what
/// changed since" answer nothing, and wrong flags stayed for good.
#[tokio::test]
async fn a_change_counter_that_went_down_gets_a_full_look() {
    let s = setup();
    let uid = s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    for seen in [true, false, true] {
        s.server.set_flags("INBOX", uid, Flags { seen, ..Default::default() });
        s.sync().await;
    }
    s.server.reset_change_counter();
    s.server.set_flags("INBOX", uid, Flags { flagged: true, ..Default::default() });
    s.server.take_changed_since_asks();
    let report = s.sync().await;
    assert_eq!(s.server.take_changed_since_asks(), 0, "the old number means nothing now");
    assert_eq!(report.flag_changes, 1);
    let m = s.first_inbox_message();
    assert!(m.flags.flagged && !m.flags.seen);
}

/// Review: with two connections in the pool, both closed by the server after a quiet
/// spell, the second try took the other dead one and the action failed.
#[tokio::test]
async fn when_every_pooled_connection_is_dead_one_new_login_does_the_job() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.server.deliver("INBOX", "C", "a@example.com", 300);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(15)));
    let (a, b) = tokio::join!(pool.fetch_body(msgs[0].id), pool.fetch_body(msgs[1].id));
    a.unwrap();
    b.unwrap();
    s.server.slow_open(None);
    let before = s.server.connect_count();
    s.server.drop_connections();
    pool.fetch_body(msgs[2].id).await.unwrap();
    assert!(s.store.get_body(msgs[2].id).unwrap().is_some());
    assert_eq!(s.server.connect_count(), before + 1);
}

/// Review: a line that broke without saying so (the error looks like a plain no). The
/// connection is asked whether it is still there, and a new one does the work.
#[tokio::test]
async fn a_connection_that_died_without_saying_so_is_found_out_and_replaced() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    let pool = s.pool();
    let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
    let opts = SyncOptions::default();
    pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    let before = s.server.connect_count();
    s.server.drop_connections_quietly();
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (2, 0));
    assert_eq!(s.server.connect_count(), before + 1);
}

/// Review: a server "no" on a pooled connection threw the good connection away and
/// logged in again, only to hear the same no.
#[tokio::test]
async fn a_no_from_the_server_keeps_the_connection_and_costs_no_login() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    assert!(pool.fetch_body(msgs[1].id).await.is_err());
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before, "the same connection all along");
}

/// Review: a session can stay half alive on the server: it answers "are you there" but
/// does not understand any real command (BAD). After two of those in a row it is replaced.
#[tokio::test]
async fn a_connection_that_keeps_failing_is_replaced_after_two_in_a_row() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    s.server.fail_as_not_understood(true);
    assert!(pool.fetch_body(msgs[1].id).await.is_err());
    assert!(pool.fetch_body(msgs[1].id).await.is_err());
    assert_eq!(s.server.connect_count(), before, "no login while it fails");
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before + 1, "the connection that failed twice was not kept");
}

/// Review: a plain "no" is about the request (a mail that is gone, a full mailbox), not
/// about the connection. However often the server says it, the connection is kept. And
/// one "not understood" costs no login either: it used to be taken for a lost connection.
#[tokio::test]
async fn a_no_said_many_times_and_one_not_understood_keep_the_connection() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    for _ in 0..4 {
        assert!(pool.fetch_body(msgs[1].id).await.is_err());
    }
    s.server.fail_as_not_understood(true);
    let error = pool.fetch_body(msgs[1].id).await.unwrap_err();
    assert!(matches!(error, rustle_engine::EngineError::NotUnderstood(_)), "{error:?}");
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before, "the same connection all along");
}

/// Review: a look at a folder that the server answered with "not understood" gave the
/// connection a clean record again, so a half-alive one was never replaced.
#[tokio::test]
async fn a_folder_look_that_is_not_understood_counts_against_the_connection() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let m = s.first_inbox_message();
    let pool = s.pool();
    let trash = folder_id(&s, "Trash");
    pool.fetch_body(m.id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_as_not_understood(true);
    s.server.fail_actions(true);
    s.server.fail_folder(Some("Trash"));
    assert!(pool.set_flags(m.id, rustle_engine::FlagChange { seen: Some(true), ..Default::default() }).await.is_err());
    assert!(pool.refresh_folders(s.account.id, &[trash], &SyncOptions::default()).await.is_err());
    assert_eq!(s.server.connect_count(), before, "no login while it fails");
    s.server.fail_actions(false);
    s.server.fail_folder(None);
    let report = pool.refresh_folders(s.account.id, &[trash], &SyncOptions::default()).await.unwrap();
    assert_eq!(report.folders, 1);
    assert_eq!(s.server.connect_count(), before + 1, "the connection that failed twice was not kept");
}

/// Review: "two in a row" counted a "not understood" from long ago. A no that made sense
/// in between shows the connection is in step.
#[tokio::test]
async fn two_not_understood_with_a_plain_no_in_between_keep_the_connection() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    let before = s.server.connect_count();
    s.server.fail_actions(true);
    for not_understood in [true, false, true] {
        s.server.fail_as_not_understood(not_understood);
        assert!(pool.fetch_body(msgs[1].id).await.is_err());
    }
    s.server.fail_actions(false);
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before, "the same connection all along");
}

/// Review: a folder delete whose first try never reached the server (dead connection)
/// took "the folder is not there" for its own work. It was renamed in another program.
#[tokio::test]
async fn a_folder_delete_that_was_never_sent_does_not_count_as_done() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    let old = folder_id(&s, "Old");
    s.server.remove_folder("Old");
    s.server.add_folder("Old2", None);
    s.server.drop_connections();
    assert!(pool.delete_folder(old).await.is_err());
    assert!(s.store.folder(old).is_ok(), "still here");
}

/// Review: a sync went on with a connection whose answer could not be read, because it
/// still said "yes, I am here". The rest of that answer may still be on the line.
#[tokio::test]
async fn a_sync_does_not_go_on_with_a_connection_that_is_out_of_step() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "W", "a@example.com", 100);
    s.sync().await;
    s.server.deliver("Work", "W2", "a@example.com", 200);
    let before = s.server.connect_count();
    s.server.half_read_answer_on("Archive");
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(s.server.connect_count(), before + 2, "the sync's own login and one more for the rest");
    assert_eq!(s.store.count_messages(folder_id(&s, "Work")).unwrap(), 2, "the other folders were still read");
}

/// Review: two folders next to each other that each lose their connection (an answer
/// that cannot be read, every time) ended the sync, and the folders after them were
/// never read again.
#[tokio::test]
async fn two_folders_in_a_row_that_break_their_connection_do_not_stop_the_rest() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.add_folder("Brief", None);
    s.sync().await;
    s.server.deliver("INBOX", "New", "a@example.com", 100);
    s.server.lose_connection_on("Archive", 1);
    s.server.lose_connection_on("Brief", 1);
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 2);
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1, "the inbox comes after them and was read");
}

/// And when a sync does give up (new connections keep getting lost), the folders it did
/// not get to are in the report.
#[tokio::test]
async fn folders_a_sync_did_not_get_to_are_in_its_report() {
    let s = setup();
    for path in ["A", "B", "C", "D"] {
        s.server.add_folder(path, None);
    }
    s.sync().await;
    for path in ["A", "B", "C", "D"] {
        s.server.lose_connection_on(path, 1);
    }
    let before = s.server.connect_count();
    let report = s.sync().await;
    assert_eq!(s.server.connect_count(), before + 4, "its own login and three more, then it stops");
    let not_read: Vec<_> = report.folder_errors.iter().filter(|(_, e)| e.starts_with("not read")).collect();
    assert_eq!(report.folder_errors.len() - not_read.len(), 4);
    assert!(not_read.iter().any(|(path, _)| path == "INBOX"), "{not_read:?}");
}

/// Review: a sync logged in again after the last folder lost its connection, for nothing.
#[tokio::test]
async fn the_last_folder_losing_its_connection_costs_no_new_login() {
    let s = setup();
    s.server.add_folder("Zed", None);
    s.sync().await;
    s.server.lose_connection_on("Zed", 1);
    let before = s.server.connect_count();
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(s.server.connect_count(), before + 1, "only the sync's own login");
}

/// Review: a rename whose first try never reached the server (dead connection) took a
/// folder with the new name, made elsewhere, for its own work.
#[tokio::test]
async fn a_rename_that_was_never_sent_does_not_count_as_done() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    let work = folder_id(&s, "Work");
    // Another program removed Work and made Projects; this one has not seen that yet.
    s.server.remove_folder("Work");
    s.server.add_folder("Projects", None);
    s.server.drop_connections();
    assert!(pool.rename_folder(work, "Projects").await.is_err());
    assert_eq!(s.store.folder(work).unwrap().path, "Work", "nothing renamed here");
}

/// Review: without a Trash folder the mail of a deleted folder is removed for good. When
/// the answer to the folder delete got lost, the second try said "0 messages".
#[tokio::test]
async fn a_folder_delete_without_trash_counts_its_mail_on_the_second_try_too() {
    let s = setup();
    s.server.add_folder("Old", None);
    for date in 1..=3 {
        s.server.deliver("Old", &format!("mail {date}"), "a@example.com", date);
    }
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    s.server.lose_answer_of_next_folder_delete();
    let (_, edit, _) = pool.delete_folder_confirmed(folder_id(&s, "Old"), true).await.unwrap();
    assert!(matches!(edit, rustle_engine::FolderEdit::Deleted { messages: 3, .. }), "{edit:?}");
}

/// Review: a look at two folders where one loses its connection was "fine", so that one
/// was not tried again.
#[tokio::test]
async fn a_look_at_some_folders_says_which_ones_lost_their_connection() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s.sync().await;
    let pool = s.pool();
    let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
    s.server.lose_connection_on("Trash", 1);
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &SyncOptions::default()).await.unwrap();
    assert_eq!(report.folders, 1, "Archive was read");
    assert_eq!(report.lost_folders, vec![trash], "Trash is worth another try");
}

/// Review: renaming a folder that is gone on the server onto a name that exists there
/// said "renamed" without asking the server.
#[tokio::test]
async fn a_rename_asks_the_server_on_the_first_try() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let work = folder_id(&s, "Work");
    s.server.remove_folder("Work");
    s.server.add_folder("Projects", None);
    assert!(s.pool().rename_folder(work, "Projects").await.is_err());
}

/// Review: a folder was removed on the server but the answer got lost. The second try
/// said "no such folder" although the work was done.
#[tokio::test]
async fn a_folder_delete_whose_answer_got_lost_still_counts_as_done() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    s.server.lose_answer_of_next_folder_delete();
    let old = folder_id(&s, "Old");
    pool.delete_folder_confirmed(old, true).await.unwrap();
    assert!(s.store.folder(old).is_err(), "gone here too");
}

/// Review: a connection lost halfway through a sync threw away the whole round, and new
/// mail that was already stored was never announced. One folder whose answer cannot be
/// read must not stop the others either.
#[tokio::test]
async fn a_sync_that_loses_its_connection_keeps_what_it_read_and_goes_on() {
    let s = setup();
    s.server.add_folder("Archive", None);
    s.server.add_folder("Zebra", None);
    s.sync().await;
    s.server.deliver("INBOX", "new", "a@example.com", 100);
    s.server.deliver("Zebra", "also new", "a@example.com", 200);

    // Once: the other folders are read over a new connection.
    let before = s.server.connect_count();
    s.server.lose_connection_on("Archive", 1);
    let report = s.sync().await;
    assert_eq!((report.new_messages, report.folder_errors.len()), (2, 1));
    assert_eq!(s.server.connect_count(), before + 2, "the sync's own login and one more");

    // Again and again: the round ends, with the new mail it had read.
    s.server.deliver("INBOX", "newer", "a@example.com", 300);
    s.server.lose_connection_on("Archive", 5);
    s.server.lose_connection_on("Zebra", 5);
    let report = s.sync().await;
    assert_eq!(report.new_messages, 1, "the inbox mail is in the report");
    assert_eq!(report.new_mail.len(), 1, "and is announced");
}

/// Review: a folder delete that lost its connection halfway and was done again on a new
/// one said "0 messages", because the mail had been moved on the first try.
#[tokio::test]
async fn a_folder_delete_that_needs_a_second_connection_still_counts_its_mail() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Old", None);
    for date in 1..=3 {
        s.server.deliver("Old", &format!("mail {date}"), "a@example.com", date);
    }
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    pool.fetch_body(s.first_inbox_message().id).await.unwrap();
    s.server.lose_connection_on("INBOX", 1);
    let (_, edit, trash) = pool.delete_folder(folder_id(&s, "Old")).await.unwrap();
    assert!(matches!(edit, rustle_engine::FolderEdit::Deleted { messages: 3, .. }), "{edit:?}");
    assert_eq!(trash, Some(folder_id(&s, "Trash")), "Trash is looked at afterwards");
}

/// Review: after the computer slept, a dead pooled connection held up a click until it
/// timed out. One that sat unused for a while is asked "are you there" first.
#[tokio::test(start_paused = true)]
async fn a_connection_that_sat_unused_is_asked_whether_it_is_still_there() {
    let s = setup();
    for (date, subject) in ["A", "B", "C", "D"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "a@example.com", date as i64);
    }
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    pool.fetch_body(msgs[0].id).await.unwrap();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.take_alive_asks(), 0, "used a moment ago: not asked");

    tokio::time::advance(Duration::from_secs(120)).await;
    let before = s.server.connect_count();
    pool.fetch_body(msgs[2].id).await.unwrap();
    assert_eq!((s.server.take_alive_asks(), s.server.connect_count()), (1, before), "asked, and still there");

    tokio::time::advance(Duration::from_secs(120)).await;
    s.server.drop_connections();
    pool.fetch_body(msgs[3].id).await.unwrap();
    assert_eq!((s.server.take_alive_asks(), s.server.connect_count()), (1, before + 1), "gone: one new login");
}

/// Review: the connection that renames a folder could itself still have it open (a mail
/// in it was read a moment ago). It opens the inbox first.
#[tokio::test]
async fn a_folder_that_was_just_read_can_be_renamed() {
    let s = setup();
    s.server.add_folder("Projects", None);
    s.server.deliver("Projects", "A", "a@example.com", 100);
    s.sync().await;
    let projects = folder_id(&s, "Projects");
    let mail = s.store.list_messages(projects, 10, 0).unwrap().remove(0);
    let pool = s.pool();
    pool.fetch_body(mail.id).await.unwrap();
    pool.rename_folder(projects, "Work").await.unwrap();
    assert!(s.store.list_folders(s.account.id).unwrap().iter().any(|f| f.path == "Work"));
}

/// Review: with two connections, the other one could still have a folder open while
/// it was removed. Removing or renaming a folder closes the other connection first.
#[tokio::test]
async fn a_folder_is_removed_with_no_other_connection_open() {
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(15)));
    let (a, b) = tokio::join!(pool.fetch_body(msgs[0].id), pool.fetch_body(msgs[1].id));
    a.unwrap();
    b.unwrap();
    s.server.slow_open(None);
    assert_eq!(s.server.open_connections(), 2);
    pool.delete_folder_confirmed(folder_id(&s, "Old"), true).await.unwrap();
    assert_eq!(s.server.open_connections(), 1);
}

/// Review: a connection that was in use while the account signed in again went back
/// into the pool with its old sign-in.
#[tokio::test]
async fn a_connection_in_use_during_a_new_sign_in_is_not_kept() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    let forget = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        pool.forget(s.account.id).await;
    };
    let (fetched, ()) = tokio::join!(pool.fetch_body(msgs[0].id), forget);
    fetched.unwrap();
    s.server.slow_open(None);
    let before = s.server.connect_count();
    pool.fetch_body(msgs[1].id).await.unwrap();
    assert_eq!(s.server.connect_count(), before + 1, "the old connection was not used again");
}

/// Review of the fix above: a Trash folder that is gone on the server made every delete
/// log in once more, and two folders on a dead connection were not tried again.
#[tokio::test]
async fn a_folder_the_server_refuses_costs_no_login_and_a_dead_connection_gets_a_new_one() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    s.server.deliver("INBOX", "one", "x@y.be", 1);
    s.sync().await;
    let pool = s.pool();
    let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
    let opts = SyncOptions::default();
    pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    let before = s.server.connect_count();

    // The server says no to Trash: that is in the report, on the same connection.
    s.server.fail_folder(Some("Trash"));
    let report = pool.refresh_folders(s.account.id, &[trash], &opts).await.unwrap();
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(report.folder_errors[0].0, "Trash");
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (1, 1), "the other folder is still read");
    // A folder that was removed here in the meantime is skipped, the rest is read.
    let gone = rustle_domain::FolderId(9_999);
    let report = pool.refresh_folders(s.account.id, &[gone, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (1, 1));
    assert_eq!(s.server.connect_count(), before, "no new login for a folder that fails");

    // The server closed the connection: both folders are read over a new one.
    s.server.fail_folder(None);
    s.server.drop_connections();
    s.server.take_examined();
    let report = pool.refresh_folders(s.account.id, &[trash, archive], &opts).await.unwrap();
    assert_eq!((report.folders, report.folder_errors.len()), (2, 0));
    assert_eq!(s.server.connect_count(), before + 1, "one new login");
}

/// Wait for the next `SyncFinished`, then for the rest of that round (calendars,
/// contacts) to end, so the next sync is not skipped as "already running".
fn finish_round(handle: &rustle_engine::EngineHandle) -> SyncReport {
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(async {
        let report = loop {
            match tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap() {
                Event::SyncFinished { report, .. } => break report,
                Event::SyncFailed { error, .. } => panic!("sync failed: {error}"),
                _ => {}
            }
        };
        while let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(300), handle.events.recv()).await {}
        report
    })
}

/// Speed: every timed sync logged in again (overview, speed round 2).
#[test]
fn timed_sync_reuses_its_connection_and_logs_in_again_when_it_is_gone() {
    let s = setup();
    s.server.deliver("INBOX", "Hello", "a@example.com", 100);
    let secrets = Arc::new(MemorySecrets::default());
    secrets.set(s.account.id, SecretKind::Password, "pw").unwrap();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: Arc::new(StoredCredentials::new(secrets, OAuthClients::default())),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::SyncAll);
    assert_eq!(finish_round(&handle).new_messages, 1);
    let after_first = s.server.connect_count();

    s.server.deliver("INBOX", "Again", "a@example.com", 200);
    handle.send(Command::SyncAll);
    assert_eq!(finish_round(&handle).new_messages, 1);
    assert_eq!(s.server.connect_count(), after_first, "the second sync used the kept connection");

    // The server closed it in the meantime: log in again, and the sync still works.
    s.server.drop_connections();
    s.server.deliver("INBOX", "Third", "a@example.com", 300);
    handle.send(Command::SyncAll);
    assert_eq!(finish_round(&handle).new_messages, 1);
    assert_eq!(s.server.connect_count(), after_first + 1);
    handle.shutdown();
}
