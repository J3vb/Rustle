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
