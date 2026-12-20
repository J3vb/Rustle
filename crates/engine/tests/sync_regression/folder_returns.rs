//! A refused DELETE may return a folder's mail with entirely new UIDs.

use super::*;
use rustle_domain::MessageId;

async fn pending_actions() -> (Setup, MessageId, MessageId) {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    let raw = b"Message-ID: <duplicate@example.com>\r\n\r\nbody".to_vec();
    s.server.deliver_with_raw("Trash", "other", "x@example.com", 1, raw.clone());
    s.server.deliver_with_raw("Work", "sleep", "x@example.com", 2, raw.clone());
    s.server.deliver_with_raw("Work", "wake", "x@example.com", 3, raw);
    s.sync().await;
    let mail = s.store.list_messages(folder_id(&s, "Work"), 10, 0).unwrap();
    let sleep = mail.iter().find(|m| m.uid == 1).unwrap();
    let wake = mail.iter().find(|m| m.uid == 2).unwrap();
    assert!(sleep.message_id_header.is_some());
    assert_eq!(sleep.message_id_header, wake.message_id_header);
    s.store.snooze(&[sleep.id, wake.id], i64::MAX).unwrap();
    s.store.unsnooze(&[wake.id]).unwrap();
    s.server.refuse_folder_delete();
    (s, sleep.id, wake.id)
}

#[tokio::test]
async fn confirmed_folder_returns_preserve_the_snooze_and_pending_wake_across_sync() {
    let (s, sleep, wake) = pending_actions().await;
    let work = folder_id(&s, "Work");
    let err = s.pool().delete_folder(work).await.unwrap_err();
    assert!(err.to_string().contains("restored"), "{err}");
    assert_eq!(s.server.uids("Work"), [3, 4]);
    assert_eq!(s.server.uids("Trash"), [1]);
    assert!(s.sync().await.folder_errors.is_empty());
    assert_eq!(s.store.message_location(sleep).unwrap().uid, 3);
    assert_eq!(s.store.message_location(wake).unwrap().uid, 4);
    let timers = s.store.snoozed().unwrap();
    assert_eq!(timers.len(), 1);
    assert_eq!((timers[0].0.id, timers[0].0.folder_id, timers[0].1), (sleep, work, i64::MAX));
    assert_eq!(s.store.pending_wakes(s.account.id).unwrap(), [wake]);
    assert_eq!(s.store.message_folder_and_snooze(wake).unwrap(), Some((work, false)));
}

#[tokio::test]
async fn a_return_without_copyuid_never_assigns_actions_by_message_id_or_position() {
    let (s, sleep, wake) = pending_actions().await;
    let work = folder_id(&s, "Work");
    let server = s.server.clone();
    s.server.after_next_uid_list(move || {
        let other = server.clone();
        // Only the return from Trash is missing its receipt.
        server.after_next_uid_list(move || other.without_uidplus(true));
    });
    let err = s.pool().delete_folder(work).await.unwrap_err();
    assert!(err.to_string().contains("Trash"), "{err}");
    assert_eq!(s.server.uids("Work"), [3, 4]);
    assert_eq!(s.store.message_location(sleep).unwrap().uid, 1);
    assert_eq!(s.store.message_location(wake).unwrap().uid, 2);
    assert!(s.sync().await.folder_errors.is_empty());
    assert_eq!(s.store.list_uids(work).unwrap(), [3, 4]);
    assert!(s.store.snoozed().unwrap().is_empty());
    assert!(s.store.pending_wakes(s.account.id).unwrap().is_empty());
}

#[tokio::test]
async fn stale_or_duplicate_return_pairs_do_not_partly_update_the_cache() {
    let (s, sleep, wake) = pending_actions().await;
    let work = s.store.folder(folder_id(&s, "Work")).unwrap();
    let trash = s.store.folder(folder_id(&s, "Trash")).unwrap();
    let temporary = "Work-Rustle-1";
    s.store.begin_folder_rename(&work, temporary).unwrap();
    let pairs = [(1, 3), (2, 4)];
    let mut stale = work.clone();
    stale.uid_validity = Some(99);
    assert!(s.store.restore_folder_uids(&stale, temporary, &trash, &pairs).is_err());
    let mut replaced = trash.clone();
    replaced.uid_validity = Some(99);
    assert!(s.store.restore_folder_uids(&work, temporary, &replaced, &pairs).is_err());
    assert!(s.store.restore_folder_uids(&work, "other", &trash, &pairs).is_err());
    for bad in [[(1, 3), (2, 3)], [(1, 3), (1, 4)], [(1, 3), (2, 1)]] {
        assert!(s.store.restore_folder_uids(&work, temporary, &trash, &bad).is_err());
    }
    assert_eq!(s.store.message_location(sleep).unwrap().uid, 1);
    assert_eq!(s.store.message_location(wake).unwrap().uid, 2);
    assert_eq!(s.store.message_folder_and_snooze(sleep).unwrap(), Some((work.id, true)));
    assert!(s.store.has_pending_wake(wake).unwrap());
}

#[tokio::test]
async fn a_reused_name_cannot_lend_its_subscription_to_a_temporary_folder() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "Original", "a@example.org", 1);
    s.sync().await;
    let work = folder_id(&s, "Work");
    s.server.refuse_next_lsub();
    s.server.disconnect_after_rename(true);
    assert!(s.pool().delete_folder_confirmed(work, true).await.is_err());
    let temporary = s.store.pending_folder_renames(s.account.id).unwrap().remove(0).1;
    assert_eq!(s.store.rename_subscription(work, &temporary).unwrap(), None);

    s.server.add_folder("Work", None);
    s.server.reset_uid_validity("Work");
    s.server.subscribe("Work");
    s.server.unreachable(false);
    s.sync().await;
    assert_eq!(folder_id(&s, &temporary), work);
    assert_ne!(folder_id(&s, "Work"), work);
    assert!(s.server.subscribed("Work"));
    assert!(!s.server.subscribed(&temporary));
}

#[tokio::test]
async fn confirmed_returns_keep_their_timers_when_the_next_return_fails() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    for date in 1..=501 {
        s.server.deliver("Work", "sleep", "x@example.org", date);
    }
    let opts = SyncOptions { initial_window: 501, ..Default::default() };
    s.sync_with(&opts).await;
    let work = folder_id(&s, "Work");
    let mut mail = s.store.list_messages(work, 501, 0).unwrap();
    mail.sort_unstable_by_key(|m| m.uid);
    assert_eq!(mail.len(), 501);
    let ids: Vec<_> = mail.iter().map(|m| m.id).collect();
    s.store.snooze(&ids, i64::MAX).unwrap();

    // Permit both outward moves and just the first 500-message return.
    s.server.refuse_folder_delete();
    let gate = s.server.hold_moves();
    gate.add_permits(3);
    let pool = s.pool();
    let delete = pool.delete_folder(work);
    tokio::pin!(delete);
    assert!(futures::poll!(&mut delete).is_pending());
    assert_eq!(s.server.uids("Trash"), [501]);
    s.server.refuse_moves_from("Trash");
    gate.add_permits(1);
    let err = delete.await.unwrap_err();
    assert!(err.to_string().contains("Trash"), "{err}");
    assert_eq!(s.server.uids("Work").len(), 500);
    assert_eq!(s.server.uids("Trash"), [501]);
    assert!(s.sync_with(&opts).await.folder_errors.is_empty());
    let timers = s.store.snoozed().unwrap();
    assert_eq!(timers.len(), 500);
    for (message, until) in timers {
        assert_eq!((message.folder_id, until), (work, i64::MAX));
        assert_eq!(message.id, ids[(message.uid - 502) as usize]);
    }
}
