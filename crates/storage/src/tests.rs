use super::*;

fn sample_config(email: &str) -> AccountConfig {
    AccountConfig {
        display_name: "Test".into(),
        email: email.into(),
        provider: Provider::Telenet,
        username: email.into(),
        auth: AuthKind::Password,
        imap: ServerConfig { host: "imap.example.com".into(), port: 993, security: Security::Tls },
        smtp: ServerConfig { host: "smtp.example.com".into(), port: 587, security: Security::StartTls },
    }
}

fn msg(uid: u32, date: i64, seen: bool) -> MessageHeaders {
    MessageHeaders {
        uid,
        subject: format!("Subject {uid}"),
        from: Some(Address { name: Some("Sender".into()), email: "s@example.com".into() }),
        to: vec![Address { name: None, email: "me@example.com".into() }],
        date,
        flags: Flags { seen, ..Default::default() },
        size: 1000 + uid,
        message_id_header: Some(format!("<{uid}@example.com>")),
    }
}

fn setup() -> (Store, AccountId, FolderId) {
    let store = Store::open_in_memory().unwrap();
    let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
    let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    (store, acc, inbox)
}

#[test]
fn migrations_reach_latest_version() {
    let store = Store::open_in_memory().unwrap();
    assert_eq!(store.schema_version().unwrap(), MIGRATIONS.len() as u32);
}

#[test]
fn reopening_a_file_db_does_not_rerun_migrations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    {
        let s = Store::open(&path).unwrap();
        s.insert_account(&sample_config("a@example.com")).unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.list_accounts().unwrap().len(), 1);
    assert_eq!(s.schema_version().unwrap(), MIGRATIONS.len() as u32);
}

#[test]
fn account_roundtrip() {
    let store = Store::open_in_memory().unwrap();
    let cfg = sample_config("me@example.com");
    let id = store.insert_account(&cfg).unwrap();
    let acc = store.get_account(id).unwrap();
    assert_eq!(acc.config, cfg);
}

#[test]
fn deleting_account_cascades_to_folders_and_messages() {
    let (store, acc, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap();
    store.delete_account(acc).unwrap();
    assert!(store.list_accounts().unwrap().is_empty());
    assert_eq!(store.count_messages(inbox).unwrap(), 0);
}

#[test]
fn delete_missing_account_is_not_found() {
    let store = Store::open_in_memory().unwrap();
    assert!(matches!(store.delete_account(AccountId(99)), Err(StoreError::NotFound(_))));
}

#[test]
fn upsert_folder_is_idempotent() {
    let (store, acc, inbox) = setup();
    let again = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    assert_eq!(inbox, again);
    assert_eq!(store.list_folders(acc).unwrap().len(), 1);
}

#[test]
fn folders_sorted_inbox_first_with_counts() {
    let (store, acc, inbox) = setup();
    store.upsert_folder(acc, "Archive2024", Some("/"), None).unwrap();
    store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 200, true)]).unwrap();
    let folders = store.list_folders(acc).unwrap();
    let paths: Vec<_> = folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["INBOX", "Sent", "Archive2024"]);
    assert_eq!(folders[0].total, 2);
    assert_eq!(folders[0].unread, 1);
}

#[test]
fn remove_folders_except_drops_missing_ones() {
    let (store, acc, _) = setup();
    store.upsert_folder(acc, "Old", Some("/"), None).unwrap();
    let removed = store.remove_folders_except(acc, &["INBOX"]).unwrap();
    assert_eq!(removed, 1);
    assert_eq!(store.list_folders(acc).unwrap().len(), 1);
}

#[test]
fn messages_listed_newest_first() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 300, false), msg(3, 200, false)]).unwrap();
    let list = store.list_messages(inbox, 10, 0).unwrap();
    let uids: Vec<_> = list.iter().map(|m| m.uid).collect();
    assert_eq!(uids, [2, 3, 1]);
    assert_eq!(list[0].from.as_ref().unwrap().display(), "Sender");
    assert_eq!(list[0].to.len(), 1);
}

#[test]
fn upsert_messages_updates_existing_rows() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap();
    store.upsert_messages(inbox, &[msg(1, 100, true)]).unwrap();
    assert_eq!(store.count_messages(inbox).unwrap(), 1);
    assert!(store.list_messages(inbox, 10, 0).unwrap()[0].flags.seen);
}

#[test]
fn sync_state_tracks_highest_uid() {
    let (store, _, inbox) = setup();
    assert_eq!(store.folder_sync_state(inbox).unwrap(), FolderSyncState::default());
    store.upsert_messages(inbox, &[msg(5, 1, false), msg(9, 2, false)]).unwrap();
    assert_eq!(store.folder_sync_state(inbox).unwrap().highest_uid, Some(9));
}

#[test]
fn uid_validity_change_resets_folder() {
    let (store, _, inbox) = setup();
    assert!(!store.set_uid_validity(inbox, 1).unwrap());
    store.upsert_messages(inbox, &[msg(1, 1, false)]).unwrap();
    assert!(!store.set_uid_validity(inbox, 1).unwrap());
    assert_eq!(store.count_messages(inbox).unwrap(), 1);
    assert!(store.set_uid_validity(inbox, 2).unwrap());
    assert_eq!(store.count_messages(inbox).unwrap(), 0);
    assert_eq!(store.folder_sync_state(inbox).unwrap().uid_validity, Some(2));
}

#[test]
fn update_flags_counts_only_real_changes() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 1, false), msg(2, 2, true)]).unwrap();
    let seen = Flags { seen: true, ..Default::default() };
    let changed = store.update_flags(inbox, &[(1, seen), (2, seen), (99, seen)]).unwrap();
    assert_eq!(changed, 1);
}

#[test]
fn delete_uids_removes_only_those() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 1, false), msg(2, 2, false), msg(3, 3, false)]).unwrap();
    assert_eq!(store.delete_uids(inbox, &[1, 3]).unwrap(), 2);
    assert_eq!(store.list_uids(inbox).unwrap(), vec![2]);
}

#[test]
fn two_stores_on_same_file_see_each_others_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    let writer = Store::open(&path).unwrap();
    let reader = Store::open(&path).unwrap();
    writer.insert_account(&sample_config("a@example.com")).unwrap();
    assert_eq!(reader.list_accounts().unwrap().len(), 1);
}

#[test]
fn body_roundtrip_and_cascade() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(7, 1, false)]).unwrap();
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    assert_eq!(store.get_body(id).unwrap(), None);
    store.save_body(id, b"Subject: x\r\n\r\nhello").unwrap();
    store.save_body(id, b"Subject: x\r\n\r\nhello again").unwrap();
    assert_eq!(store.get_body(id).unwrap().unwrap(), b"Subject: x\r\n\r\nhello again");

    // A changed UIDVALIDITY drops the message, and its body goes with it.
    store.set_uid_validity(inbox, 1).unwrap();
    store.set_uid_validity(inbox, 2).unwrap();
    assert_eq!(store.get_body(id).unwrap(), None);
}

#[test]
fn body_survives_header_refresh() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(7, 1, false)]).unwrap();
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    store.save_body(id, b"raw").unwrap();
    store.upsert_messages(inbox, &[msg(7, 1, true)]).unwrap();
    assert_eq!(store.get_body(id).unwrap().unwrap(), b"raw");
}

#[test]
fn message_location_and_flags() {
    let (store, acc, inbox) = setup();
    store.set_uid_validity(inbox, 42).unwrap();
    store.upsert_messages(inbox, &[msg(7, 1, false)]).unwrap();
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    let loc = store.message_location(id).unwrap();
    assert_eq!(
        (loc.account, loc.folder, loc.folder_path.as_str(), loc.uid, loc.uid_validity),
        (acc, inbox, "INBOX", 7, Some(42))
    );
    let mut f = store.message_flags(id).unwrap();
    assert!(!f.seen);
    f.seen = true;
    store.set_message_flags(id, f).unwrap();
    assert!(store.message_flags(id).unwrap().seen);
    assert!(matches!(store.message_location(MessageId(999)), Err(StoreError::NotFound(_))));
}

#[test]
fn folder_by_id() {
    let s = Store::open_in_memory().unwrap();
    let acc = s.insert_account(&sample_config("a@b.be")).unwrap();
    let f = s.upsert_folder(acc, "Archive", Some("/"), None).unwrap();
    let got = s.folder(f).unwrap();
    assert_eq!((got.path.as_str(), got.account_id), ("Archive", acc));
    assert!(s.folder(FolderId(999)).is_err());
}
