//! Tests for the store: accounts, folders, messages, search, encryption and migrations.

use super::*;
use rustle_domain::MessageHeaders;

mod delivery;

fn test_key() -> DbKey {
    DbKey::from_bytes([7; vault::KEY_LEN])
}

fn file_contains(path: &Path, needle: &[u8]) -> bool {
    std::fs::read(path).map(|b| b.windows(needle.len()).any(|w| w == needle)).unwrap_or(false)
}

/// Every file next to the database (db, -wal, -shm, leftovers).
fn files_beside(path: &Path) -> Vec<std::path::PathBuf> {
    let dir = path.parent().unwrap();
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect()
}

const MARKER: &str = "Zebra-quartz-7781 secret subject";

fn store_with_marker(store: &Store) {
    let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
    let f = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let mut m = msg(1, 1_700_000_000, false);
    m.subject = MARKER.into();
    store.upsert_messages(f, &[m]).unwrap();
}

#[test]
fn the_database_file_holds_no_readable_mail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    {
        let store = Store::open(&path, &test_key()).unwrap();
        store_with_marker(&store);
        assert!(store.is_encrypted().unwrap());
        assert_eq!(store.search(MARKER, 10).unwrap().len(), 1, "search still works");
        for f in files_beside(&path) {
            assert!(!file_contains(&f, MARKER.as_bytes()), "{} holds the subject in plain text", f.display());
        }
    }
    assert!(!encrypt::is_plain_database(&path));
    for f in files_beside(&path) {
        assert!(!file_contains(&f, MARKER.as_bytes()), "{} holds the subject after closing", f.display());
    }
    let again = Store::open(&path, &test_key()).unwrap();
    assert_eq!(again.search(MARKER, 10).unwrap().len(), 1);
}

#[test]
fn another_key_cannot_open_the_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    store_with_marker(&Store::open(&path, &test_key()).unwrap());
    let other = DbKey::from_bytes([8; vault::KEY_LEN]);
    assert!(matches!(Store::open(&path, &other), Err(StoreError::WrongKey)));
}

/// An unencrypted database from an older Rustle, made with the key left out.
fn make_plain_database(path: &Path) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.pragma_update(None, "journal_mode", "WAL").unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    let mut conn = conn;
    migrate(&mut conn).unwrap();
    let store = Store { conn: Arc::new(Mutex::new(conn)) };
    store_with_marker(&store);
    store.save_draft_for_test();
}

impl Store {
    fn save_draft_for_test(&self) {
        self.conn().execute("INSERT INTO drafts (account_id, data, updated_at) VALUES (1, ?1, 0)", [MARKER]).unwrap();
    }
}

#[test]
fn an_old_unencrypted_database_is_encrypted_and_the_plain_file_wiped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    make_plain_database(&path);
    assert!(encrypt::is_plain_database(&path));
    assert!(
        file_contains(&path, MARKER.as_bytes()) || file_contains(&dir.path().join("rustle.db-wal"), MARKER.as_bytes())
    );
    let version_before = MIGRATIONS.len() as u32;

    let store = Store::open(&path, &test_key()).unwrap();
    assert!(store.is_encrypted().unwrap());
    assert_eq!(store.schema_version().unwrap(), version_before, "schema version kept");
    assert_eq!(store.search(MARKER, 10).unwrap().len(), 1, "mail and search index kept");
    let drafts: i64 = store.conn().query_row("SELECT count(*) FROM drafts", [], |r| r.get(0)).unwrap();
    assert_eq!(drafts, 1, "drafts kept");
    drop(store);

    let names: Vec<String> =
        files_beside(&path).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert!(!names.iter().any(|n| n.contains("wiping") || n.contains("encrypting")), "leftovers: {names:?}");
    for f in files_beside(&path) {
        assert!(!file_contains(&f, MARKER.as_bytes()), "{} still holds plain mail", f.display());
    }
}

#[test]
fn an_encryption_cut_off_midway_is_finished_on_the_next_start() {
    // Cut off after the old file was moved aside, before the copy took its place.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    make_plain_database(&path);
    let store = Store::open(&path, &test_key()).unwrap();
    drop(store);
    std::fs::rename(&path, dir.path().join("rustle.db.encrypting")).unwrap();
    make_plain_database(&dir.path().join("rustle.db.wiping"));

    let store = Store::open(&path, &test_key()).unwrap();
    assert_eq!(store.search(MARKER, 10).unwrap().len(), 1);
    drop(store);
    assert!(!dir.path().join("rustle.db.wiping").exists());
    assert!(!dir.path().join("rustle.db.encrypting").exists());
    for f in files_beside(&path) {
        assert!(!file_contains(&f, MARKER.as_bytes()), "{} still holds plain mail", f.display());
    }
}

#[test]
fn a_cut_off_encryption_with_a_lost_key_keeps_the_mail() {
    // Cut off between moving the old file aside and moving the copy in, and the key is gone:
    // a new key is made. The old plain file must not be wiped for a copy nobody can open.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    make_plain_database(&path);
    drop(Store::open(&path, &test_key()).unwrap());
    std::fs::rename(&path, dir.path().join("rustle.db.encrypting")).unwrap();
    make_plain_database(&dir.path().join("rustle.db.wiping"));

    let new_key = DbKey::generate().unwrap();
    let store = Store::open(&path, &new_key).unwrap();
    assert_eq!(store.search(MARKER, 10).unwrap().len(), 1, "the mail is still there");
    drop(store);
    assert!(!dir.path().join("rustle.db.wiping").exists());
    for f in files_beside(&path) {
        assert!(!file_contains(&f, MARKER.as_bytes()), "{} still holds plain mail", f.display());
    }
}

#[test]
fn a_half_made_copy_is_thrown_away_and_made_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    make_plain_database(&path);
    std::fs::write(dir.path().join("rustle.db.encrypting"), b"half a copy").unwrap();
    let store = Store::open(&path, &test_key()).unwrap();
    assert_eq!(store.search(MARKER, 10).unwrap().len(), 1);
    assert!(!dir.path().join("rustle.db.encrypting").exists());
}

#[test]
fn wipe_overwrites_before_deleting() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("f");
    std::fs::write(&p, MARKER).unwrap();
    encrypt::wipe_file(&p).unwrap();
    assert!(!p.exists());
    encrypt::wipe_file(&p).unwrap();
}

pub(crate) fn sample_config(email: &str) -> AccountConfig {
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
        cc: Vec::new(),
        date,
        flags: Flags { seen, ..Default::default() },
        size: 1000 + uid,
        message_id_header: Some(format!("<{uid}@example.com>")),
        has_attachments: false,
        references: Vec::new(),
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
        let s = Store::open(&path, &test_key()).unwrap();
        s.insert_account(&sample_config("a@example.com")).unwrap();
    }
    let s = Store::open(&path, &test_key()).unwrap();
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
fn ids_of_deleted_mail_and_accounts_are_not_given_out_again() {
    let (store, acc, inbox) = setup();
    let first = store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 200, false)]).unwrap();
    let newest = first.iter().map(|(_, id)| id.0).max().unwrap();
    store.delete_uids(inbox, &[2]).unwrap();
    let again = store.upsert_messages(inbox, &[msg(3, 300, false)]).unwrap();
    assert!(again[0].1.0 > newest, "a deleted mail's id came back: {again:?}");
    // Also when the mail goes with its whole account (folders and mail cascade).
    let other = store.insert_account(&sample_config("other@example.com")).unwrap();
    let f = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let gone = store.upsert_messages(f, &[msg(1, 100, false)]).unwrap()[0].1.0;
    store.delete_account(other).unwrap();
    let back = store.insert_account(&sample_config("new@example.com")).unwrap();
    assert!(back.0 > other.0, "a removed account's id came back");
    let f = store.upsert_folder(back, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    assert!(store.upsert_messages(f, &[msg(1, 100, false)]).unwrap()[0].1.0 > gone);
    assert!(store.list_accounts().unwrap().iter().any(|a| a.id == acc));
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

/// Test report: with role-first sorting, Gmail's "[Gmail]/Sent Mail" landed far
/// away from "[Gmail]" and the tree looked scrambled.
#[test]
fn folders_sort_as_a_tree_with_children_under_their_parent() {
    let (store, acc, _inbox) = setup();
    let add = |p: &str, role| store.upsert_folder(acc, p, Some("/"), role).unwrap();
    add("Work", None);
    add("Work/Clients", None);
    add("[Gmail]", None);
    add("[Gmail]/Trash", Some(FolderRole::Trash));
    add("[Gmail]/Sent Mail", Some(FolderRole::Sent));
    add("[Gmail]/Starred", None);
    add("[Gmail]/Drafts", Some(FolderRole::Drafts));
    add("Archive2024", None);
    add("INBOX/Receipts", None);
    store.set_folder_selectable(acc, "[Gmail]", false).unwrap();
    let folders = store.list_folders(acc).unwrap();
    let paths: Vec<_> = folders.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "INBOX",
            "INBOX/Receipts",
            "[Gmail]",
            "[Gmail]/Drafts",
            "[Gmail]/Sent Mail",
            "[Gmail]/Trash",
            "[Gmail]/Starred",
            "Archive2024",
            "Work",
            "Work/Clients",
        ]
    );
    let selectable: Vec<_> = folders.iter().filter(|f| !f.selectable).map(|f| f.path.as_str()).collect();
    assert_eq!(selectable, ["[Gmail]"]);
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

/// A mail in its own window is read by its id, wherever the list is.
#[test]
fn one_message_can_be_read_by_its_id_and_is_gone_when_deleted() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 300, true)]).unwrap();
    let list = store.list_messages(inbox, 10, 0).unwrap();
    for row in &list {
        assert_eq!(store.message_summary(row.id).unwrap().as_ref(), Some(row), "the same as its row in the list");
    }
    assert_eq!(store.message_summary(list[0].id).unwrap().unwrap().folder_id, inbox);
    assert_eq!(store.message_summary(MessageId(9_999)).unwrap(), None);
    let old = list.iter().find(|m| m.uid == 1).unwrap().id;
    store.delete_uids(inbox, &[1]).unwrap();
    assert_eq!(store.message_summary(old).unwrap(), None);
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
    let changed = store.update_flags(inbox, &[(1, seen), (2, seen), (99, seen)], i64::MAX).unwrap();
    assert_eq!(changed, 1);
}

/// A sync that read the server's flags shortly after a change here does not undo
/// it; one that read them well after it does follow the server.
#[test]
fn flags_changed_here_win_over_a_sync_for_a_short_while() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 1, false)]).unwrap();
    let id = store.list_messages(inbox, 1, 0).unwrap()[0].id;
    store.set_message_flags(id, Flags { flagged: true, ..Default::default() }).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let server = Flags::default();
    assert_eq!(
        store.update_flags(inbox, &[(1, server)], now - LOCAL_FLAGS_WIN).unwrap(),
        0,
        "read just after the change"
    );
    assert_eq!(store.apply_unseen_and_flagged(inbox, &[1], &[], now - LOCAL_FLAGS_WIN).unwrap(), 0);
    assert!(store.message_flags(id).unwrap().flagged);
    assert_eq!(store.update_flags(inbox, &[(1, server)], now + 2).unwrap(), 1, "read later");
    assert!(!store.message_flags(id).unwrap().flagged);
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
    let writer = Store::open(&path, &test_key()).unwrap();
    let reader = Store::open(&path, &test_key()).unwrap();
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

fn mail(uid: u32, subject: &str, from: (&str, &str), date: i64) -> MessageHeaders {
    MessageHeaders {
        subject: subject.into(),
        from: Some(Address { name: Some(from.0.into()), email: from.1.into() }),
        ..msg(uid, date, false)
    }
}

fn subjects(found: &[MessageSummary]) -> Vec<&str> {
    found.iter().map(|m| m.subject.as_str()).collect()
}

#[test]
fn search_query_is_safe_and_prefix_matching() {
    assert_eq!(search_query("  "), None);
    assert_eq!(search_query("inv"), Some(r#""inv"*"#.into()));
    assert_eq!(search_query("from:anna factuur"), Some(r#"sender:"anna"* AND "factuur"*"#.into()));
    // FTS operators and quotes are just text.
    assert_eq!(search_query(r#"a"b OR NEAR("#), Some(r#""a"* AND "b"* AND "OR"* AND "NEAR"*"#.into()));
    assert_eq!(search_query("anna@telenet.be"), Some(r#""anna"* AND "telenet"* AND "be"*"#.into()));
}

#[test]
fn search_finds_headers_across_folders_newest_first() {
    let (store, acc, inbox) = setup();
    let archive = store.upsert_folder(acc, "Archive", Some("/"), None).unwrap();
    store
        .upsert_messages(
            inbox,
            &[
                mail(1, "Factuur november", ("Telco", "billing@telco.example"), 10),
                mail(2, "Lunch vrijdag?", ("Anna Peeters", "anna@telenet.be"), 20),
            ],
        )
        .unwrap();
    store.upsert_messages(archive, &[mail(3, "Factuur oktober", ("Telco", "billing@telco.example"), 5)]).unwrap();

    assert_eq!(subjects(&store.search("factuur", 50).unwrap()), vec!["Factuur november", "Factuur oktober"]);
    assert_eq!(subjects(&store.search("fact", 50).unwrap()).len(), 2, "word starts match");
    assert_eq!(subjects(&store.search("anna", 50).unwrap()), vec!["Lunch vrijdag?"]);
    assert_eq!(subjects(&store.search("from:telco oktober", 50).unwrap()), vec!["Factuur oktober"]);
    assert!(store.search("subject:telco", 50).unwrap().is_empty());
    assert_eq!(store.search("me@example.com", 50).unwrap().len(), 3, "recipients are searchable");
    let found = store.search("oktober", 50).unwrap();
    assert_eq!(found[0].folder_id, archive);
    assert_eq!(store.search("factuur", 1).unwrap().len(), 1, "limit");
}

#[test]
fn search_filters_narrow_the_results() {
    let (store, _acc, inbox) = setup();
    let day = |d: &str| SearchQuery::parse(&format!("after:{d}")).unwrap().after.unwrap();
    let (nov, dec) = (day("2026-11-15"), day("2026-12-10"));
    let with_file = MessageHeaders {
        has_attachments: true,
        ..mail(1, "Factuur november", ("Telco", "billing@telco.example"), nov)
    };
    let starred = MessageHeaders {
        flags: Flags { seen: true, flagged: true, ..Default::default() },
        ..mail(2, "Lunch vrijdag", ("Anna Peeters", "anna@telenet.be"), dec)
    };
    let unread = mail(3, "Factuur december", ("Telco", "billing@telco.example"), dec + 60);
    store.upsert_messages(inbox, &[with_file, starred, unread]).unwrap();

    let find = |q: &str| subjects(&store.search(q, 50).unwrap()).into_iter().map(String::from).collect::<Vec<_>>();
    assert_eq!(find("has:attachment"), vec!["Factuur november"], "a filter alone searches");
    assert_eq!(find("factuur has:attachment"), vec!["Factuur november"]);
    assert_eq!(find("factuur is:unread"), vec!["Factuur december", "Factuur november"]);
    assert_eq!(find("is:read"), vec!["Lunch vrijdag"]);
    assert_eq!(find("is:starred"), vec!["Lunch vrijdag"]);
    assert_eq!(find("after:2026-12-01"), vec!["Factuur december", "Lunch vrijdag"]);
    assert_eq!(find("factuur before:1-12-2026"), vec!["Factuur november"]);
    assert_eq!(find("from:telco after:2026-12-01 before:2026-12-31"), vec!["Factuur december"]);
    assert!(find("has:attachment is:starred").is_empty());
}

/// Test report: on Gmail every search hit showed up twice or more (Inbox, All Mail,
/// Trash...) because Gmail keeps one copy per label.
#[test]
fn search_shows_gmail_label_copies_once() {
    let (store, acc, inbox) = setup();
    let all = store.upsert_folder(acc, "[Gmail]/All Mail", Some("/"), Some(FolderRole::All)).unwrap();
    let trash = store.upsert_folder(acc, "[Gmail]/Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    let label = store.upsert_folder(acc, "Bills", Some("/"), None).unwrap();
    // The same message (same Message-ID) in three folders, under other UIDs.
    let copy = |uid| MessageHeaders {
        message_id_header: Some("<bill@x.be>".into()),
        has_attachments: false,
        references: Vec::new(),
        ..mail(uid, "Factuur", ("P", "p@x.be"), 9)
    };
    store.upsert_messages(all, &[copy(50)]).unwrap();
    store.upsert_messages(inbox, &[copy(7)]).unwrap();
    store.upsert_messages(label, &[copy(3)]).unwrap();
    // Only in Trash and All Mail: All Mail wins.
    let gone = |uid| MessageHeaders {
        message_id_header: Some("<old@x.be>".into()),
        has_attachments: false,
        references: Vec::new(),
        ..mail(uid, "Factuur oud", ("P", "p@x.be"), 1)
    };
    store.upsert_messages(trash, &[gone(4)]).unwrap();
    store.upsert_messages(all, &[gone(51)]).unwrap();
    // No Message-ID: never merged.
    let bare = |uid| MessageHeaders { message_id_header: None, ..mail(uid, "Factuur los", ("P", "p@x.be"), 5) };
    store.upsert_messages(inbox, &[bare(8), bare(9)]).unwrap();

    let found = store.search("factuur", 50).unwrap();
    assert_eq!(subjects(&found), vec!["Factuur", "Factuur los", "Factuur los", "Factuur oud"]);
    assert!([inbox, label].contains(&found[0].folder_id));
    assert_eq!(found[3].folder_id, all);
    assert_eq!(store.search("factuur", 2).unwrap().len(), 2, "limit counts shown rows");
}

/// Test report: after reading a Gmail mail, its All Mail copy still counted as unread.
#[test]
fn label_copies_get_the_same_flags() {
    let (store, acc, inbox) = setup();
    let all = store.upsert_folder(acc, "[Gmail]/All Mail", Some("/"), Some(FolderRole::All)).unwrap();
    let copy = |uid| MessageHeaders { message_id_header: Some("<same@x.be>".into()), ..msg(uid, 1, false) };
    store.upsert_messages(inbox, &[copy(1)]).unwrap();
    store.upsert_messages(all, &[copy(40), msg(41, 2, false)]).unwrap();
    let other = store.insert_account(&sample_config("you@example.com")).unwrap();
    let theirs = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_messages(theirs, &[copy(1)]).unwrap();

    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    store.set_message_flags(id, Flags { seen: true, ..Default::default() }).unwrap();
    assert_eq!(store.copy_flags_to_label_copies(id).unwrap(), 1);
    let all_mail = store.list_messages(all, 10, 0).unwrap();
    let seen: Vec<_> = all_mail.iter().map(|m| (m.uid, m.flags.seen)).collect();
    assert_eq!(seen, [(41, false), (40, true)], "only the copy, not other mail");
    assert!(!store.list_messages(theirs, 10, 0).unwrap()[0].flags.seen, "other accounts untouched");
}

#[test]
fn search_ignores_accents_and_case() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[mail(1, "Réunion à Liège", ("Zoë", "zoe@x.be"), 1)]).unwrap();
    assert_eq!(store.search("reunion liege", 10).unwrap().len(), 1);
    assert_eq!(store.search("ZOE", 10).unwrap().len(), 1);
}

#[test]
fn search_index_follows_updates_and_deletes() {
    let (store, acc, inbox) = setup();
    store.upsert_messages(inbox, &[mail(1, "Old subject", ("A", "a@x.be"), 1)]).unwrap();
    store.upsert_messages(inbox, &[mail(1, "New subject", ("A", "a@x.be"), 1)]).unwrap();
    assert!(store.search("old", 10).unwrap().is_empty());
    assert_eq!(store.search("new", 10).unwrap().len(), 1);
    store.delete_uids(inbox, &[1]).unwrap();
    assert!(store.search("new", 10).unwrap().is_empty());

    store.upsert_messages(inbox, &[mail(2, "Gone with the account", ("A", "a@x.be"), 1)]).unwrap();
    store.delete_account(acc).unwrap();
    assert!(store.search("gone", 10).unwrap().is_empty(), "cascade deletes leave no search rows");
    let rows: i64 = store.conn().query_row("SELECT count(*) FROM message_search", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 0);
}

#[test]
fn body_text_becomes_searchable_once_indexed() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[mail(1, "Hello", ("A", "a@x.be"), 1)]).unwrap();
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    store.save_body(id, b"Subject: Hello\r\n\r\nThe tracking code is ZX42\r\n").unwrap();
    assert_eq!(store.unindexed_bodies(10).unwrap().len(), 1);
    assert!(store.search("zx42", 10).unwrap().is_empty());

    store.index_body_text(id, "The tracking code is ZX42").unwrap();
    assert!(store.unindexed_bodies(10).unwrap().is_empty());
    assert_eq!(store.search("tracking zx42", 10).unwrap().len(), 1);

    // A header refresh keeps the body text; a new download asks to index again.
    store.upsert_messages(inbox, &[mail(1, "Hello again", ("A", "a@x.be"), 1)]).unwrap();
    assert_eq!(store.search("zx42", 10).unwrap().len(), 1);
    store.save_body(id, b"new raw").unwrap();
    assert_eq!(store.unindexed_bodies(10).unwrap().len(), 1);
}

#[test]
fn upgrading_an_existing_database_indexes_old_mail() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        tx.execute_batch(MIGRATIONS[0]).unwrap();
        tx.execute_batch(MIGRATIONS[1]).unwrap();
        tx.pragma_update(None, "user_version", 2).unwrap();
        tx.execute_batch(
            "INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'T', 'me@x.be', 'telenet', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO folders (id, account_id, path) VALUES (1, 1, 'INBOX');
             INSERT INTO messages (folder_id, uid, subject, date) VALUES (1, 1, 'Pakket onderweg', 1);
             INSERT INTO message_bodies (message_id, raw) VALUES (1, X'78');",
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let store = Store::open(&path, &test_key()).unwrap();
    assert_eq!(store.search("pakket", 10).unwrap().len(), 1);
    assert_eq!(store.unindexed_bodies(10).unwrap().len(), 1, "old bodies wait for the engine to index them");
}

#[test]
fn web_images_are_stored_once() {
    let (store, _, _) = setup();
    assert_eq!(store.web_image("https://x.be/a.png").unwrap(), None);
    store.save_web_image("https://x.be/a.png", "image/png", b"png").unwrap();
    store.save_web_image("https://x.be/pixel.gif", "", b"").unwrap();
    assert_eq!(store.web_image("https://x.be/a.png").unwrap(), Some(("image/png".into(), b"png".to_vec())));
    assert_eq!(store.web_image("https://x.be/pixel.gif").unwrap(), Some((String::new(), Vec::new())));
    store.save_web_image("https://x.be/a.png", "image/png", b"new").unwrap();
    assert_eq!(store.web_image("https://x.be/a.png").unwrap().unwrap().1, b"new");
}

fn mail_to(uid: u32, from: (&str, &str), to: &[(&str, &str)]) -> MessageHeaders {
    let addr = |(n, e): (&str, &str)| Address { name: (!n.is_empty()).then(|| n.to_string()), email: e.into() };
    MessageHeaders { from: Some(addr(from)), to: to.iter().map(|a| addr(*a)).collect(), ..msg(uid, 100, true) }
}

#[test]
fn address_suggestions_rank_contacts_then_people_you_write_to() {
    let (store, acc, inbox) = setup();
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store
        .upsert_messages(
            inbox,
            &[
                mail_to(1, ("Annie Newsletter", "news@annie-shop.example"), &[("", "me@example.com")]),
                mail_to(2, ("Annie Newsletter", "news@annie-shop.example"), &[("", "me@example.com")]),
            ],
        )
        .unwrap();
    store
        .upsert_messages(sent, &[mail_to(3, ("Me", "me@example.com"), &[("Anna Peeters", "anna@example.org")])])
        .unwrap();
    store.upsert_contact(acc, "card-1", "e1", "Ann Janssens", &["ann.j@example.net".into(), "junk".into()]).unwrap();

    let found = store.suggest_addresses("ann").unwrap();
    let emails: Vec<&str> = found.iter().map(|a| a.email.as_str()).collect();
    assert_eq!(emails, vec!["ann.j@example.net", "anna@example.org", "news@annie-shop.example"]);
    assert_eq!(found[0].name.as_deref(), Some("Ann Janssens"));
    assert_eq!(found[1].name.as_deref(), Some("Anna Peeters"));

    assert!(store.suggest_addresses("me@").unwrap().is_empty(), "your own address is not suggested");
    assert!(store.suggest_addresses("  ").unwrap().is_empty());
    assert!(store.suggest_addresses("%").unwrap().is_empty(), "wildcards are plain text");
    assert_eq!(store.suggest_addresses("PEETERS").unwrap().len(), 1, "case does not matter");
}

#[test]
fn contacts_update_and_go_away() {
    let (store, acc, _) = setup();
    store.upsert_contact(acc, "card-1", "e1", "Ann", &["ann@example.net".into()]).unwrap();
    store.upsert_contact(acc, "card-1", "e2", "Ann J", &["ann.j@example.net".into()]).unwrap();
    assert_eq!(store.contact_etags(acc).unwrap().get("card-1").map(String::as_str), Some("e2"));
    let found = store.suggest_addresses("ann").unwrap();
    assert_eq!(found.len(), 1, "old address replaced");
    assert_eq!(found[0].email, "ann.j@example.net");
    assert_eq!(store.delete_contacts(acc, &["card-1".into()]).unwrap(), 1);
    assert!(store.suggest_addresses("ann").unwrap().is_empty());
    assert_eq!(store.contact_count(acc).unwrap(), 0);
}

fn query_plan(store: &Store, sql: &str) -> String {
    let conn = store.conn();
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = stmt.query_map([1i64], |r| r.get::<_, String>(3)).unwrap();
    rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("\n")
}

/// Review finding: both lookups read every mail row, so they got slower as the mailbox grew.
#[test]
fn folder_counts_and_label_copies_use_their_indexes() {
    let (store, _, _) = setup();
    let plan = query_plan(&store, LIST_FOLDERS_SQL);
    assert!(plan.contains("USING COVERING INDEX messages_folder_flags"), "{plan}");
    let plan = query_plan(&store, COPY_FLAGS_SQL);
    assert!(plan.contains("USING INDEX messages_message_id"), "{plan}");
}

#[test]
fn folder_counts_are_still_right_with_the_index() {
    let (store, acc, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 10, false), msg(2, 20, true), msg(3, 30, false)]).unwrap();
    let f = store.list_folders(acc).unwrap().into_iter().find(|f| f.id == inbox).unwrap();
    assert_eq!((f.unread, f.total), (2, 3));
    store.update_flags(inbox, &[(1, Flags { seen: true, ..Default::default() })], i64::MAX).unwrap();
    let f = store.list_folders(acc).unwrap().into_iter().find(|f| f.id == inbox).unwrap();
    assert_eq!((f.unread, f.total), (1, 3));
}

/// Review finding: the window and the engine shared one connection, so the window
/// waited for every sync write. With a connection each, reads go on during a write.
#[test]
fn a_second_connection_reads_while_the_first_is_writing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    let engine = Store::open(&path, &test_key()).unwrap();
    let window = Store::open(&path, &test_key()).unwrap();
    assert!(!engine.same_connection(&window));
    assert!(engine.same_connection(&engine.clone()));

    let acc = engine.insert_account(&sample_config("me@example.com")).unwrap();
    let inbox = engine.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    engine.upsert_messages(inbox, &[msg(1, 10, false)]).unwrap();

    // The engine is in the middle of a big write and holds its own lock.
    let mut conn = engine.conn();
    let tx = write_tx(&mut conn).unwrap();
    tx.execute("DELETE FROM messages", []).unwrap();

    let started = std::time::Instant::now();
    assert_eq!(window.count_messages(inbox).unwrap(), 1, "the window sees the last saved state");
    assert!(started.elapsed() < std::time::Duration::from_secs(2), "the read waited for the write");

    tx.commit().unwrap();
    drop(conn);
    assert_eq!(window.count_messages(inbox).unwrap(), 0);
}

/// Two connections: a write that starts by reading must not fail when the other
/// connection wrote just before it.
#[test]
fn writes_from_two_connections_do_not_trip_over_each_other() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rustle.db");
    let a = Store::open(&path, &test_key()).unwrap();
    let b = Store::open(&path, &test_key()).unwrap();
    let acc = a.insert_account(&sample_config("me@example.com")).unwrap();
    let inbox = a.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    for round in 0..20u32 {
        a.upsert_messages(inbox, &[msg(round + 1, 10, false)]).unwrap();
        assert!(!b.set_uid_validity(inbox, 7).unwrap() || round == 0);
        b.update_flags(inbox, &[(round + 1, Flags { seen: true, ..Default::default() })], i64::MAX).unwrap();
    }
    assert_eq!(a.count_messages(inbox).unwrap(), 20);
    let f = a.list_folders(acc).unwrap().into_iter().find(|f| f.id == inbox).unwrap();
    assert_eq!(f.unread, 0);
}

#[test]
fn signature_is_kept_per_account_and_trimmed() {
    let store = Store::open_in_memory().unwrap();
    let a = store.insert_account(&sample_config("a@example.com")).unwrap();
    let b = store.insert_account(&sample_config("b@example.com")).unwrap();
    assert_eq!(store.signature(a).unwrap(), "", "none to start with");
    store.set_signature(a, "\nKind regards,\nAnna\n\n").unwrap();
    assert_eq!(store.signature(a).unwrap(), "Kind regards,\nAnna");
    assert_eq!(store.signature(b).unwrap(), "");
    store.set_signature(a, "").unwrap();
    assert_eq!(store.signature(a).unwrap(), "");
    assert!(store.set_signature(AccountId(999), "x").is_err(), "unknown account");
}

#[test]
fn drafts_are_saved_changed_listed_and_deleted() {
    use rustle_domain::{DraftContent, DraftId};
    let (store, acc, _) = setup();
    let first =
        DraftContent { kind: "new".into(), to: "anna@example.be".into(), subject: "Hi".into(), ..Default::default() };
    let a = store.save_draft(None, acc, &first).unwrap();
    let b = store.save_draft(None, acc, &DraftContent { subject: "Second".into(), ..Default::default() }).unwrap();
    assert_ne!(a, b);
    assert_eq!(store.get_draft(a).unwrap().unwrap().content, first);

    // Saving again under the same id replaces it: no second copy.
    let changed = DraftContent {
        body: "Hello\n\n> quoted".into(),
        tail: "\n\n> quoted".into(),
        references: vec!["<x@y>".into()],
        files: vec!["/tmp/factuur.pdf".into()],
        ..first.clone()
    };
    assert_eq!(store.save_draft(Some(a), acc, &changed).unwrap(), a);
    let all = store.list_drafts().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all.iter().find(|d| d.id == a).unwrap().content, changed);
    assert!(all.iter().all(|d| d.account == acc && d.updated_at > 0));

    store.delete_draft(a).unwrap();
    store.delete_draft(a).unwrap();
    assert_eq!(store.get_draft(a).unwrap(), None);
    // A draft deleted elsewhere while it was open comes back on the next save.
    assert_eq!(store.save_draft(Some(a), acc, &first).unwrap(), a);
    assert_eq!(store.list_drafts().unwrap().len(), 2);
    assert_eq!(store.get_draft(DraftId(999)).unwrap(), None);
}

#[test]
fn drafts_go_away_with_their_account() {
    use rustle_domain::DraftContent;
    let (store, acc, _) = setup();
    store.save_draft(None, acc, &DraftContent::default()).unwrap();
    store.delete_account(acc).unwrap();
    assert!(store.list_drafts().unwrap().is_empty());
}

#[test]
fn sync_mark_is_cleared_by_any_change_to_the_folders_mail() {
    let (store, acc, inbox) = setup();
    let other = store.upsert_folder(acc, "Archive", Some("/"), None).unwrap();
    let mark = |f| store.sync_mark(f).unwrap();
    assert_eq!(mark(inbox), None);
    let set = || {
        store.set_sync_mark(inbox, Some("1:5:2:77")).unwrap();
        store.set_sync_mark(other, Some("1:1:0:3")).unwrap();
    };

    set();
    assert_eq!(mark(inbox).as_deref(), Some("1:5:2:77"));
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 200, false)]).unwrap();
    assert_eq!(mark(inbox), None, "new mail");
    assert_eq!(mark(other).as_deref(), Some("1:1:0:3"), "other folders keep theirs");

    set();
    assert_eq!(store.update_flags(inbox, &[(1, Flags { seen: true, ..Default::default() })], i64::MAX).unwrap(), 1);
    assert_eq!(mark(inbox), None, "flags from a sync");

    set();
    assert_eq!(store.update_flags(inbox, &[(1, Flags { seen: true, ..Default::default() })], i64::MAX).unwrap(), 0);
    assert_eq!(mark(inbox).as_deref(), Some("1:5:2:77"), "nothing really changed");
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    store.set_message_flags(id, Flags { flagged: true, ..Default::default() }).unwrap();
    assert_eq!(mark(inbox), None, "a flag set by the user");

    set();
    store.delete_uids(inbox, &[1]).unwrap();
    assert_eq!(mark(inbox), None, "a delete");
    assert_eq!(mark(other).as_deref(), Some("1:1:0:3"));
}

#[test]
fn unread_and_flagged_lists_update_only_those_two_flags() {
    let (store, _, inbox) = setup();
    let mut answered = msg(3, 300, true);
    answered.flags.answered = true;
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 200, true), answered]).unwrap();
    // Server: 2 is unread now, 1 is read, 3 got flagged. UID 9 is not stored here.
    assert_eq!(store.apply_unseen_and_flagged(inbox, &[2, 9], &[3, 9], i64::MAX).unwrap(), 3);
    let flags = |uid: u32| {
        store
            .list_messages(inbox, 10, 0)
            .unwrap()
            .into_iter()
            .find(|m| m.subject == format!("Subject {uid}"))
            .unwrap()
            .flags
    };
    assert_eq!(flags(1), Flags { seen: true, ..Default::default() });
    assert_eq!(flags(2), Flags::default());
    assert_eq!(flags(3), Flags { seen: true, flagged: true, answered: true, ..Default::default() });
    assert_eq!(store.apply_unseen_and_flagged(inbox, &[2], &[3], i64::MAX).unwrap(), 0, "already the same");
}

#[test]
fn storing_mail_says_which_messages_are_new() {
    let (store, _, inbox) = setup();
    let first = store.upsert_messages(inbox, &[msg(1, 100, true), msg(2, 200, false)]).unwrap();
    assert_eq!(first.iter().map(|(uid, _)| *uid).collect::<Vec<_>>(), vec![1, 2]);
    let listed = store.list_messages(inbox, 10, 0).unwrap();
    for (uid, id) in &first {
        assert!(listed.iter().any(|m| m.uid == *uid && m.id == *id), "a new message's id is not the stored one");
    }

    // Storing the same mail again (a second sync that overlaps the first) adds nothing new.
    let again = store.upsert_messages(inbox, &[msg(2, 200, true), msg(3, 300, false)]).unwrap();
    assert_eq!(again.iter().map(|(uid, _)| *uid).collect::<Vec<_>>(), vec![3]);
}

#[test]
fn a_folder_counts_as_synced_only_after_a_finished_sync() {
    let (store, _, inbox) = setup();
    assert!(!store.folder_was_synced(inbox).unwrap());
    store.set_uid_validity(inbox, 1).unwrap();
    assert!(!store.folder_was_synced(inbox).unwrap());
    store.mark_folder_synced(inbox).unwrap();
    assert!(store.folder_was_synced(inbox).unwrap());
    assert!(store.folder_was_synced(FolderId(999)).is_err());
}

#[test]
fn paperclip_marks_are_stored_listed_and_found_by_search() {
    let (store, _, inbox) = setup();
    let with_file = MessageHeaders { has_attachments: true, subject: "Factuur maart".into(), ..msg(2, 200, false) };
    store.upsert_messages(inbox, &[msg(1, 100, false), with_file.clone()]).unwrap();
    let clips =
        || store.list_messages(inbox, 10, 0).unwrap().iter().map(|m| (m.uid, m.has_attachments)).collect::<Vec<_>>();
    assert_eq!(clips(), [(2, true), (1, false)]);
    assert!(store.search("factuur", 10).unwrap()[0].has_attachments);

    // Headers are only a guess. A later sync may change it while the mail is not downloaded...
    store.upsert_messages(inbox, &[MessageHeaders { has_attachments: false, ..with_file.clone() }]).unwrap();
    assert_eq!(clips(), [(2, false), (1, false)]);
    // ...but once it is downloaded the app knows for sure, and a sync leaves that alone.
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    store.save_body(id, b"raw").unwrap();
    assert!(store.set_has_attachments(id, true).unwrap());
    assert!(!store.set_has_attachments(id, true).unwrap(), "already set");
    store.upsert_messages(inbox, &[MessageHeaders { has_attachments: false, ..with_file }]).unwrap();
    assert_eq!(clips(), [(2, true), (1, false)]);
}

/// Mail stored by an older version has no paperclip marks. They are added once per folder.
#[test]
fn old_mail_gets_paperclip_marks_once_and_the_folder_remembers() {
    let (store, _, inbox) = setup();
    assert!(!store.attachments_checked(inbox).unwrap());
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 200, false), msg(3, 300, false)]).unwrap();
    let downloaded = store.list_messages(inbox, 10, 0).unwrap().into_iter().find(|m| m.uid == 3).unwrap().id;
    store.save_body(downloaded, b"raw").unwrap();

    // UID 9 is not stored here; UID 3 is downloaded, so its exact mark stays.
    assert_eq!(store.set_attachment_marks(inbox, &[(1, true), (2, false), (3, true), (9, true)]).unwrap(), 1);
    assert!(store.attachments_checked(inbox).unwrap());
    let clips: Vec<(u32, bool)> =
        store.list_messages(inbox, 10, 0).unwrap().iter().map(|m| (m.uid, m.has_attachments)).collect();
    assert_eq!(clips, [(3, false), (2, false), (1, true)]);
    assert!(store.attachments_checked(FolderId(999)).is_err());
}

/// A paperclip mark is our own note, not something the server changed:
/// the next sync must still be able to skip the folder.
#[test]
fn paperclip_marks_do_not_clear_the_sync_mark_but_flags_still_do() {
    let (store, _, inbox) = setup();
    store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap();
    let id = store.list_messages(inbox, 10, 0).unwrap()[0].id;
    store.set_sync_mark(inbox, Some("1:1:2:7")).unwrap();

    assert_eq!(store.set_attachment_marks(inbox, &[(1, true)]).unwrap(), 1);
    assert!(store.set_has_attachments(id, false).unwrap());
    assert_eq!(store.sync_mark(inbox).unwrap().as_deref(), Some("1:1:2:7"));

    store.set_message_flags(id, Flags { seen: true, ..Default::default() }).unwrap();
    assert_eq!(store.sync_mark(inbox).unwrap(), None);
}

#[test]
fn upgrading_keeps_mail_and_leaves_folders_to_be_checked_for_paperclips() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for migration in &MIGRATIONS[..12] {
            tx.execute_batch(migration).unwrap();
        }
        tx.pragma_update(None, "user_version", 12).unwrap();
        tx.execute_batch(
            "INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'T', 'me@x.be', 'other', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO folders (id, account_id, path) VALUES (1, 1, 'INBOX');
             INSERT INTO messages (folder_id, uid, subject, date) VALUES (1, 1, 'Pakket onderweg', 1);
             UPDATE folders SET sync_mark = '1:1:2:7' WHERE id = 1;",
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let store = Store::open(&path, &test_key()).unwrap();
    let listed = store.list_messages(FolderId(1), 10, 0).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(!listed[0].has_attachments);
    assert!(!store.attachments_checked(FolderId(1)).unwrap());
    assert_eq!(store.sync_mark(FolderId(1)).unwrap().as_deref(), Some("1:1:2:7"), "the upgrade is not a change");
    // The replaced trigger still does its job.
    store.set_message_flags(listed[0].id, Flags { seen: true, ..Default::default() }).unwrap();
    assert_eq!(store.sync_mark(FolderId(1)).unwrap(), None);
}

#[test]
fn senders_whose_pictures_always_show_are_remembered_without_regard_to_case() {
    let (store, _, _) = setup();
    assert!(!store.pictures_allowed_from("news@shop.example").unwrap());
    store.allow_pictures_from(" News@Shop.example ").unwrap();
    store.allow_pictures_from("news@shop.example").unwrap();
    store.allow_pictures_from("").unwrap();
    assert!(store.pictures_allowed_from("NEWS@shop.example").unwrap());
    assert!(!store.pictures_allowed_from("other@shop.example").unwrap());
    assert_eq!(store.picture_sender_count().unwrap(), 1);
    assert_eq!(store.forget_picture_senders().unwrap(), 1);
    assert!(!store.pictures_allowed_from("news@shop.example").unwrap());
}

#[test]
fn renaming_a_folder_moves_its_subfolders_and_keeps_all_mail() {
    let (store, acc, _) = setup();
    let work = store.upsert_folder(acc, "Work", Some("/"), None).unwrap();
    let sub = store.upsert_folder(acc, "Work/2026", Some("/"), None).unwrap();
    let alike = store.upsert_folder(acc, "Workshop", Some("/"), None).unwrap();
    store.upsert_messages(work, &[msg(1, 100, false)]).unwrap();
    store.upsert_messages(sub, &[msg(1, 100, false), msg(2, 200, false)]).unwrap();

    assert_eq!(store.rename_folder(acc, "Work", "Clients", "/").unwrap(), 2);
    let path = |id| store.folder(id).unwrap().path;
    assert_eq!((path(work), path(sub), path(alike)), ("Clients".into(), "Clients/2026".into(), "Workshop".into()));
    assert_eq!((store.count_messages(work).unwrap(), store.count_messages(sub).unwrap()), (1, 2));

    // Another account's folder with the same name is not touched.
    let other = store.insert_account(&sample_config("other@example.com")).unwrap();
    let theirs = store.upsert_folder(other, "Clients", Some("/"), None).unwrap();
    store.rename_folder(acc, "Clients", "Customers", "/").unwrap();
    assert_eq!((path(work), path(theirs)), ("Customers".into(), "Clients".into()));

    // Without a delimiter there are no subfolders to move.
    assert_eq!(store.rename_folder(acc, "Workshop", "Shed", "").unwrap(), 1);
    assert_eq!(path(alike), "Shed");
}

#[test]
fn removing_a_folder_forgets_its_mail() {
    let (store, acc, inbox) = setup();
    let old = store.upsert_folder(acc, "Old", Some("/"), None).unwrap();
    store.upsert_messages(old, &[msg(1, 100, false)]).unwrap();
    store.upsert_messages(inbox, &[msg(1, 100, false)]).unwrap();
    store.remove_folder(old).unwrap();
    assert!(store.folder(old).is_err());
    assert_eq!(store.list_folders(acc).unwrap().len(), 1);
    assert_eq!(store.count_messages(inbox).unwrap(), 1);
    assert!(store.search("subject", 10).unwrap().iter().all(|m| m.folder_id == inbox), "gone from search too");
}

/// Review finding: every key press in To or Cc read the To line of every stored mail.
/// Suggestions now come from a small table that grows as mail arrives.
#[test]
fn people_from_mail_are_remembered_once_per_address() {
    let (store, acc, inbox) = setup();
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    let known = || -> Vec<(String, Option<String>, i64)> {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT email, name, score FROM known_addresses ORDER BY email").unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    };
    let from_bart = mail_to(1, ("Bart", "Bart@Example.org"), &[("", "me@example.com")]);
    store.upsert_messages(inbox, &[from_bart.clone(), mail_to(2, ("", "bart@example.org"), &[])]).unwrap();
    store
        .upsert_messages(sent, &[mail_to(3, ("Me", "me@example.com"), &[("Carla", "carla@example.org"), ("", "junk")])])
        .unwrap();
    assert_eq!(
        known(),
        [
            ("bart@example.org".to_string(), Some("Bart".to_string()), 2),
            ("carla@example.org".to_string(), Some("Carla".to_string()), 3),
            ("me@example.com".to_string(), Some("Me".to_string()), 1),
        ],
        "one row per address; a mail you sent counts for three; text without @ is no address"
    );

    // A sync that sees the same mail again does not count it twice.
    store.upsert_messages(inbox, &[from_bart]).unwrap();
    assert_eq!(known()[0].2, 2);

    // People stay known after their mail is deleted: you may still want to write to them.
    store.delete_uids(inbox, &[1, 2]).unwrap();
    assert_eq!(store.suggest_addresses("bart").unwrap().len(), 1);

    // Removing the account forgets them.
    store.delete_account(acc).unwrap();
    assert!(known().is_empty());
}

#[test]
fn upgrading_fills_the_known_addresses_from_the_mail_already_stored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for migration in &MIGRATIONS[..13] {
            tx.execute_batch(migration).unwrap();
        }
        tx.pragma_update(None, "user_version", 13).unwrap();
        tx.execute_batch(
            r#"INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'T', 'me@x.be', 'other', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO folders (id, account_id, path, role) VALUES (1, 1, 'INBOX', 'inbox'), (2, 1, 'Sent', 'sent');
             INSERT INTO messages (folder_id, uid, subject, date, from_name, from_email, to_json) VALUES
                (1, 1, 'a', 1, 'Shop', 'News@Shop.example', '[{"name":null,"email":"me@x.be"}]'),
                (1, 2, 'b', 2, 'Shop', 'news@shop.example', '[]'),
                (2, 1, 'c', 3, 'Me', 'me@x.be', '[{"name":"Anna Peeters","email":"anna@example.org"},{"name":null,"email":"not an address"}]');"#,
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let store = Store::open(&path, &test_key()).unwrap();
    let found = store.suggest_addresses("a").unwrap();
    let got: Vec<(&str, Option<&str>)> = found.iter().map(|a| (a.email.as_str(), a.name.as_deref())).collect();
    assert_eq!(got, [("anna@example.org", Some("Anna Peeters")), ("news@shop.example", Some("Shop"))]);
}

/// A mail for the conversation tests: its own Message-ID and the ids it answers.
fn linked(uid: u32, subject: &str, own: &str, answers: &[&str]) -> MessageHeaders {
    MessageHeaders {
        subject: subject.into(),
        message_id_header: (!own.is_empty()).then(|| own.to_string()),
        references: answers.iter().map(|s| s.to_string()).collect(),
        ..msg(uid, 100 + uid as i64, true)
    }
}

/// (subject, conversation number) of a folder's mail, oldest first.
fn threads(store: &Store, folder: FolderId) -> Vec<(String, i64)> {
    let mut all = store.list_messages(folder, 100, 0).unwrap();
    all.sort_by_key(|m| m.uid);
    all.into_iter().map(|m| (m.subject, m.thread)).collect()
}

/// Review: every mail was its own row; replies were not kept together.
#[test]
fn a_reply_joins_the_conversation_of_the_mail_it_answers() {
    let (store, acc, inbox) = setup();
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store
        .upsert_messages(
            inbox,
            &[
                linked(1, "Offerte", "<a@x>", &[]),
                linked(2, "Iets anders", "<z@x>", &[]),
                linked(3, "Re: Offerte", "<c@x>", &["<a@x>", "<b@me>"]),
            ],
        )
        .unwrap();
    // My own answer sits in Sent; it is part of the same conversation.
    store.upsert_messages(sent, &[linked(1, "RE: Offerte", "<b@me>", &["<a@x>"])]).unwrap();

    let inbox_threads = threads(&store, inbox);
    let offerte = inbox_threads[0].1;
    assert_ne!(offerte, 0);
    assert_eq!(inbox_threads[2].1, offerte, "the reply");
    assert_ne!(inbox_threads[1].1, offerte, "other mail keeps its own number");
    assert_eq!(threads(&store, sent)[0].1, offerte, "my answer in Sent");
    // Search results carry the number too.
    assert!(store.search("offerte", 10).unwrap().iter().all(|m| m.thread == offerte));

    // A sync that sees the same mail again changes nothing.
    store.upsert_messages(inbox, &[linked(3, "Re: Offerte", "<c@x>", &["<a@x>", "<b@me>"])]).unwrap();
    assert_eq!(threads(&store, inbox), inbox_threads);
}

#[test]
fn the_order_in_which_mail_arrives_does_not_matter_for_conversations() {
    let (store, _, inbox) = setup();
    // Two answers arrive before the mail they answer (a folder is synced newest first).
    store.upsert_messages(inbox, &[linked(3, "Re: Plan", "<r2@x>", &["<a@x>", "<r1@x>"])]).unwrap();
    store.upsert_messages(inbox, &[linked(2, "Re: Plan", "<r1@x>", &["<a@x>"])]).unwrap();
    store.upsert_messages(inbox, &[linked(1, "Plan", "<a@x>", &[])]).unwrap();
    let t = threads(&store, inbox);
    assert!(t.iter().all(|(_, thread)| *thread == t[0].1), "{t:?}");

    // Two conversations that turn out to be one: a late mail names both.
    store.upsert_messages(inbox, &[linked(10, "Re: Feest", "<p1@x>", &["<start@x>"])]).unwrap();
    store.upsert_messages(inbox, &[linked(11, "Re: Feest", "<q1@x>", &["<other@x>"])]).unwrap();
    let before = threads(&store, inbox);
    assert_ne!(before[3].1, before[4].1);
    store.upsert_messages(inbox, &[linked(12, "RE: Feest", "<late@x>", &["<start@x>", "<other@x>"])]).unwrap();
    let after = threads(&store, inbox);
    assert!(after[3..].iter().all(|(_, thread)| *thread == after[3].1), "{after:?}");
    assert_ne!(after[3].1, after[0].1, "and still apart from the first conversation");
}

/// Like Gmail: a changed subject starts a new conversation, also when the mail
/// program still names the old mail. And senders that reuse one Message-ID for
/// everything (some ticket systems) do not end up in one giant conversation.
#[test]
fn another_subject_is_another_conversation() {
    let (store, _, inbox) = setup();
    store
        .upsert_messages(
            inbox,
            &[
                linked(1, "Offerte", "<a@x>", &[]),
                linked(2, "Nieuwe vraag", "<b@x>", &["<a@x>"]),
                linked(3, "Re: Nieuwe vraag", "<c@x>", &["<a@x>", "<b@x>"]),
                linked(4, "Ticket 1 closed", "<same@tickets>", &[]),
                linked(5, "Ticket 2 closed", "<same@tickets>", &[]),
                linked(6, "No ids at all", "", &[]),
                linked(7, "No ids at all", "", &[]),
            ],
        )
        .unwrap();
    let t: Vec<i64> = threads(&store, inbox).into_iter().map(|(_, thread)| thread).collect();
    assert_ne!(t[1], t[0], "new subject");
    assert_eq!(t[2], t[1], "the answer to the new subject follows it");
    assert_ne!(t[4], t[3], "same Message-ID, other subject");
    assert_ne!(t[6], t[5], "mail without any id is never grouped");
    let mut unique = t.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 6);
}

#[test]
fn conversations_stay_inside_one_account_and_survive_a_move() {
    let (store, _, inbox) = setup();
    let other = store.insert_account(&sample_config("other@example.com")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store
        .upsert_messages(inbox, &[linked(1, "Plan", "<a@x>", &[]), linked(2, "Re: Plan", "<b@x>", &["<a@x>"])])
        .unwrap();
    store.upsert_messages(other_inbox, &[linked(1, "Re: Plan", "<c@x>", &["<a@x>"])]).unwrap();
    let mine = threads(&store, inbox)[0].1;
    assert_ne!(threads(&store, other_inbox)[0].1, mine);

    // Moved to another folder: the server gives it a new UID there, the row is new,
    // the conversation is the same.
    let acc = store.list_accounts().unwrap()[0].id;
    let archive = store.upsert_folder(acc, "Archive", Some("/"), Some(FolderRole::Archive)).unwrap();
    store.delete_uids(inbox, &[2]).unwrap();
    store.upsert_messages(archive, &[linked(9, "Re: Plan", "<b@x>", &["<a@x>"])]).unwrap();
    assert_eq!(threads(&store, archive)[0].1, mine);
}

#[test]
fn upgrading_leaves_stored_mail_alone_until_its_folder_is_linked_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let mut conn = Connection::open(&path).unwrap();
        let tx = conn.transaction().unwrap();
        for migration in &MIGRATIONS[..14] {
            tx.execute_batch(migration).unwrap();
        }
        tx.pragma_update(None, "user_version", 14).unwrap();
        tx.execute_batch(
            r#"INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'T', 'me@x.be', 'other', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO folders (id, account_id, path, role) VALUES (1, 1, 'INBOX', 'inbox');
             INSERT INTO messages (folder_id, uid, subject, date, message_id_header) VALUES
                (1, 1, 'Plan', 1, '<a@x>'), (1, 2, 'Re: Plan', 2, '<b@x>'), (1, 3, 'Los', 3, '<c@x>');"#,
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let store = Store::open(&path, &test_key()).unwrap();
    let inbox = FolderId(1);
    let before = threads(&store, inbox);
    assert_eq!(before.len(), 3);
    assert!(before.iter().all(|(_, t)| *t != 0));
    assert_ne!(before[0].1, before[1].1, "nothing is known about replies yet");
    assert!(!store.threads_checked(inbox).unwrap());

    // The next sync reads the headers once more and hands over the links.
    let links = [
        (1, Some("<a@x>".to_string()), vec![]),
        (2, Some("<b@x>".to_string()), vec!["<a@x>".to_string()]),
        (3, Some("<c@x>".to_string()), vec![]),
        (99, None, vec![]),
    ];
    assert_eq!(store.set_thread_links(inbox, &links).unwrap(), 1, "one mail joined another");
    assert!(store.threads_checked(inbox).unwrap());
    let after = threads(&store, inbox);
    assert_eq!(after[0].1, after[1].1);
    assert_ne!(after[2].1, after[0].1);
    assert_eq!(store.thread_of(store.list_messages(inbox, 10, 0).unwrap()[0].id).unwrap(), after[2].1);
    // Linking is no change the server knows about: the folder still counts as unchanged.
    store.set_sync_mark(inbox, Some("mark")).unwrap();
    store.set_thread_links(inbox, &links).unwrap();
    assert_eq!(store.sync_mark(inbox).unwrap().as_deref(), Some("mark"));
}

/// A deleted mail's row number can be handed out again. A mail that comes back
/// (moved to another folder) must still be found by its replies.
#[test]
fn a_mail_that_comes_back_after_its_number_was_reused_still_gets_its_replies() {
    let (store, acc, inbox) = setup();
    let archive = store.upsert_folder(acc, "Archive", Some("/"), Some(FolderRole::Archive)).unwrap();
    store.upsert_messages(inbox, &[linked(1, "Plan", "<a@x>", &[])]).unwrap();
    store.delete_uids(inbox, &[1]).unwrap();
    // Other mail takes the freed number, then "Plan" shows up in Archive.
    store.upsert_messages(inbox, &[linked(2, "Invoice", "<other@x>", &[])]).unwrap();
    store.upsert_messages(archive, &[linked(7, "Plan", "<a@x>", &[])]).unwrap();
    store.upsert_messages(inbox, &[linked(3, "Re: Plan", "<b@x>", &["<a@x>"])]).unwrap();

    let plan = threads(&store, archive)[0].1;
    let inbox_now = threads(&store, inbox);
    assert_eq!(inbox_now[1], ("Re: Plan".to_string(), plan), "the reply is with the mail it answers");
    assert_ne!(inbox_now[0].1, plan, "the other mail is not part of it");
}

fn outgoing(subject: &str) -> rustle_domain::OutgoingDraft {
    rustle_domain::OutgoingDraft {
        to: vec!["anna@example.be".into()],
        subject: subject.into(),
        body: "Hello".into(),
        html: Some("<b>Hello</b>".into()),
        files: vec!["/tmp/a file.pdf".into()],
        ..Default::default()
    }
}

/// Review: "Outbox. Today: a mail that cannot be sent stays in the compose screen."
#[test]
fn a_message_stays_in_the_outbox_until_it_is_sent() {
    use rustle_domain::OutboxState;
    let (store, acc, _) = setup();
    let source = rustle_domain::DraftContent {
        kind: "new".into(),
        subject: "One".into(),
        marks: vec![(0, 5, 1)],
        ..Default::default()
    };
    let one = store.outbox_add(acc, &outgoing("One"), Some(&source)).unwrap();
    let two = store.outbox_add(acc, &outgoing("Two"), None).unwrap();
    let all = store.outbox_list().unwrap();
    assert_eq!(all.iter().map(|i| i.draft.subject.as_str()).collect::<Vec<_>>(), ["One", "Two"]);
    assert_eq!(all[0].draft, outgoing("One"), "everything of the message is kept");
    assert_eq!(all[0].source.as_ref(), Some(&source));
    assert_eq!((all[0].state, all[0].attempts), (OutboxState::Waiting, 0));
    assert_eq!(store.outbox_due(0).unwrap().len(), 2, "new messages are due at once");

    // A try that fails: the message waits for its next turn.
    assert!(store.outbox_claim(one).unwrap());
    assert!(!store.outbox_claim(one).unwrap(), "a message is sent by one hand at a time");
    assert_eq!(store.outbox_due(i64::MAX).unwrap().len(), 1, "not due while it is being sent");
    store.outbox_failed(one, OutboxState::Waiting, "no connection", 500).unwrap();
    assert_eq!(store.outbox_due(499).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [two]);
    assert_eq!(store.outbox_due(500).unwrap().len(), 2);
    assert_eq!(store.outbox_next_due().unwrap(), Some(0));
    let item = store.outbox_get(one).unwrap().unwrap();
    assert_eq!((item.attempts, item.last_error.as_deref(), item.next_try_at), (1, Some("no connection"), 500));

    // Sent: gone.
    assert!(store.outbox_claim(two).unwrap());
    store.outbox_sent(two).unwrap();
    assert_eq!(store.outbox_count().unwrap(), 1);
    assert_eq!(store.outbox_next_due().unwrap(), Some(500));
}

#[test]
fn stopped_messages_wait_for_the_user_and_sending_ones_cannot_be_taken_back() {
    use rustle_domain::OutboxState;
    let (store, acc, _) = setup();
    let other = store.insert_account(&sample_config("other@example.com")).unwrap();
    let bad = store.outbox_add(acc, &outgoing("Refused"), None).unwrap();
    let login = store.outbox_add(acc, &outgoing("Needs sign-in"), None).unwrap();
    let theirs = store.outbox_add(other, &outgoing("Other account"), None).unwrap();
    for (id, state) in [(bad, OutboxState::Stopped), (login, OutboxState::SignIn), (theirs, OutboxState::SignIn)] {
        assert!(store.outbox_claim(id).unwrap());
        store.outbox_failed(id, state, "said no", 0).unwrap();
    }
    assert!(store.outbox_due(i64::MAX).unwrap().is_empty(), "none of them is tried again by itself");
    assert_eq!(store.outbox_next_due().unwrap(), None);

    // Signing in again sends what waited for it, of that account only.
    assert_eq!(store.outbox_hurry(acc, false).unwrap(), 0);
    assert_eq!(store.outbox_hurry(acc, true).unwrap(), 1);
    assert_eq!(store.outbox_due(0).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [login]);

    // "Send now" also works for a stopped one; not for one that is on its way.
    assert!(store.outbox_retry_now(bad).unwrap());
    assert!(store.outbox_claim(bad).unwrap());
    assert!(!store.outbox_retry_now(bad).unwrap());
    assert_eq!(store.outbox_take(bad).unwrap(), None, "too late to take it back");

    // Closed in the middle of sending: it is not sent a second time by itself.
    assert_eq!(store.outbox_interrupted().unwrap(), 1);
    let item = store.outbox_get(bad).unwrap().unwrap();
    assert_eq!((item.state, item.last_error.as_deref()), (OutboxState::Stopped, Some(crate::OUTBOX_INTERRUPTED)));
    assert_eq!(store.outbox_take(bad).unwrap().map(|i| i.draft.subject), Some("Refused".to_string()));
    assert_eq!(store.outbox_get(bad).unwrap(), None);

    // Removing an account takes its waiting mail along.
    store.delete_account(other).unwrap();
    assert_eq!(store.outbox_list().unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [login]);
}

#[test]
fn dismissed_reminders_are_remembered_and_old_ones_forgotten() {
    let s = Store::open_in_memory().unwrap();
    assert!(s.reminders_done().unwrap().is_empty());
    s.reminders_mark_done(&["a".into(), "b".into()], 1_000).unwrap();
    s.reminders_mark_done(&["b".into(), "c".into()], 2_000).unwrap();
    let done = s.reminders_done().unwrap();
    assert_eq!(done.len(), 3, "{done:?}");
    assert_eq!(s.reminders_forget_before(1_500).unwrap(), 1, "only a is that old; b was marked again later");
    let mut left: Vec<String> = s.reminders_done().unwrap().into_iter().collect();
    left.sort();
    assert_eq!(left, vec!["b".to_string(), "c".to_string()]);
}

#[test]
fn the_answer_to_an_invitation_is_kept_per_account_and_meeting() {
    let s = Store::open_in_memory().unwrap();
    let a = s.insert_account(&sample_config("a@example.org")).unwrap();
    let b = s.insert_account(&sample_config("b@example.org")).unwrap();
    assert_eq!(s.invite_answer(a, "meet-1").unwrap(), None);
    s.set_invite_answer(a, "meet-1", 0, "tentative", 100).unwrap();
    s.set_invite_answer(a, "meet-1", 1, "accepted", 200).unwrap();
    s.set_invite_answer(a, "meet-1", 0, "declined", 300).unwrap();
    let got = s.invite_answer(a, "meet-1").unwrap().unwrap();
    assert_eq!((got.answer.as_str(), got.sequence, got.answered_at), ("accepted", 1, 200), "the newer answer wins");
    assert_eq!(s.invite_answer(b, "meet-1").unwrap(), None, "another account did not answer");
    assert_eq!(s.invite_answer(a, "meet-2").unwrap(), None);
    s.delete_account(a).unwrap();
    assert_eq!(s.invite_answer(a, "meet-1").unwrap(), None, "gone with the account");
}

#[test]
fn a_meeting_is_found_in_the_calendar_by_its_uid() {
    let s = Store::open_in_memory().unwrap();
    let a = s.insert_account(&sample_config("a@example.org")).unwrap();
    let b = s.insert_account(&sample_config("b@example.org")).unwrap();
    let cal = s.upsert_calendar(a, "https://x/cal/", "Work", None).unwrap();
    let ics = "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:meet-1@example.org\r\nDTSTART:20261214T090000Z\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    s.upsert_calendar_object(cal, "https://x/cal/1.ics", "e", ics).unwrap();
    assert!(s.calendar_has_uid(a, "meet-1@example.org").unwrap());
    assert!(!s.calendar_has_uid(a, "meet-1").unwrap(), "part of a UID is not that UID");
    assert!(!s.calendar_has_uid(a, "other").unwrap());
    assert!(!s.calendar_has_uid(a, "").unwrap());
    assert!(!s.calendar_has_uid(b, "meet-1@example.org").unwrap(), "another account's calendar does not count");
}

/// Review: "Contacts screen: contacts are only used for suggestions."
#[test]
fn the_people_list_holds_address_books_and_people_from_mail_once_each() {
    let (store, acc, inbox) = setup();
    let other = store.insert_account(&sample_config("work@example.com")).unwrap();
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store
        .upsert_messages(
            inbox,
            &[
                mail_to(1, ("Shop News", "news@shop.example"), &[("", "me@example.com")]),
                mail_to(2, ("Ann", "Ann.J@example.net"), &[("", "me@example.com"), ("Work me", "work@example.com")]),
            ],
        )
        .unwrap();
    store.upsert_messages(sent, &[mail_to(3, ("Me", "me@example.com"), &[("", "zoe@example.org")])]).unwrap();
    store
        .upsert_contact(acc, "card-1", "e1", "Ann Janssens", &["ann.j@example.net".into(), "ann@home.example".into()])
        .unwrap();
    store.upsert_contact(acc, "card-2", "e1", "", &["bob@example.org".into()]).unwrap();
    // The same person in the address book of the second account.
    store
        .upsert_contact(other, "x-9", "e1", "ann janssens", &["ann@home.example".into(), "ANN.J@example.net".into()])
        .unwrap();

    let people = store.list_people().unwrap();
    let got: Vec<(&str, Vec<&str>, bool, i64)> = people
        .iter()
        .map(|p| (p.label(), p.emails.iter().map(String::as_str).collect(), p.in_book(), p.score))
        .collect();
    assert_eq!(
        got,
        vec![
            // In the book, and she wrote once: the mail counts for her, she is not listed twice.
            ("Ann Janssens", vec!["ann.j@example.net", "ann@home.example"], true, 1),
            // No name in the book: the address is the label.
            ("bob@example.org", vec!["bob@example.org"], true, 0),
            ("Shop News", vec!["news@shop.example"], false, 1),
            // Written to once (3 points), no name known.
            ("zoe@example.org", vec!["zoe@example.org"], false, 3),
        ],
        "sorted by name; your own two addresses are left out"
    );
    assert_eq!((people[0].books.clone(), people[0].entries), (vec![acc, other], 2), "both address books have her");
    assert_eq!((people[2].books.len(), people[2].entries), (0, 0), "the shop is only known from mail");
}

/// Jeroen, Dec 2026: "for the contacts, I see that they are syncing, but I think most of them
/// are duplicates."
#[test]
fn address_book_entries_of_the_same_person_are_joined_and_nothing_is_lost() {
    let (store, acc, inbox) = setup();
    let other = store.insert_account(&sample_config("work@example.com")).unwrap();
    let card = |account, id: &str, name: &str, emails: &[&str]| {
        let emails: Vec<String> = emails.iter().map(|e| e.to_string()).collect();
        store.upsert_contact(account, id, "e1", name, &emails).unwrap();
    };
    // One person, five entries: short name, full name, initial, "last, first" at work, no name.
    card(acc, "a1", "Jan", &["jan@home.example"]);
    card(acc, "a2", "Jan Peeters", &["jan@home.example", "jp@club.example"]);
    card(acc, "a3", "J. Peeters", &["JAN@home.example"]);
    card(other, "b1", "Peeters, Jan", &["jan.peeters@work.example"]);
    card(other, "b2", "", &["jan.peeters@work.example"]);
    // Two colleagues who share one address stay two people.
    card(acc, "a4", "An Maes", &["info@firm.example", "an@firm.example"]);
    card(acc, "a5", "Tom Claes", &["info@firm.example"]);
    // The shared address without a name goes with one of them and does not glue them together.
    card(other, "b4", "", &["info@firm.example"]);
    // One word is too thin to join on: two different Sarahs.
    card(acc, "a6", "Sarah", &["sarah@one.example"]);
    card(other, "b3", "Sarah", &["sarah@two.example"]);
    // Mail from his work address counts for the joined person.
    store
        .upsert_messages(inbox, &[mail_to(1, ("Jan P", "jan.peeters@work.example"), &[("", "me@example.com")])])
        .unwrap();

    let people = store.list_people().unwrap();
    let got: Vec<(&str, Vec<&str>, usize, i64)> =
        people.iter().map(|p| (p.label(), p.emails.iter().map(String::as_str).collect(), p.entries, p.score)).collect();
    assert_eq!(
        got,
        vec![
            ("An Maes", vec!["info@firm.example", "an@firm.example"], 2, 0),
            ("Jan Peeters", vec!["jan@home.example", "jp@club.example", "jan.peeters@work.example"], 5, 1),
            ("Sarah", vec!["sarah@one.example"], 1, 0),
            ("Sarah", vec!["sarah@two.example"], 1, 0),
            ("Tom Claes", vec!["info@firm.example"], 1, 0),
        ]
    );
    assert_eq!(people[1].books, vec![acc, other]);
    // The entries themselves are untouched: this is only how the list is shown.
    assert_eq!(store.contact_count(acc).unwrap() + store.contact_count(other).unwrap(), 10);
}

#[test]
fn sqlcipher_uses_the_aws_lc_provider() {
    let store = Store::open_in_memory_encrypted_for_test();
    let provider: String = store.conn().query_row("PRAGMA cipher_provider", [], |r| r.get(0)).unwrap();
    assert_eq!(provider, "aws-lc");
}

impl Store {
    fn open_in_memory_encrypted_for_test() -> Store {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(&format!("PRAGMA key = {};", test_key().sql_literal().as_str())).unwrap();
        Store::init(conn).unwrap()
    }

    fn open_plain_for_speed_check(path: &Path) -> Store {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        Store::init(conn).unwrap()
    }
}

/// Speed check, plain against encrypted. Run with
/// `cargo test -p rustle-storage --release speed_check -- --ignored --nocapture`.
#[test]
#[ignore]
fn speed_check() {
    use std::time::Instant;
    const N: u32 = 20_000;
    let body = "Hello, here is the agenda for next week. ".repeat(60);
    let run = |store: Store, label: &str| {
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        let f = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let t = Instant::now();
        for chunk in (1..=N).collect::<Vec<_>>().chunks(500) {
            let msgs: Vec<_> = chunk.iter().map(|&u| msg(u, 1_700_000_000 + u as i64, u % 3 == 0)).collect();
            store.upsert_messages(f, &msgs).unwrap();
        }
        let insert = t.elapsed();
        let ids: Vec<MessageId> = store.list_messages(f, 2000, 0).unwrap().iter().map(|m| m.id).collect();
        let t = Instant::now();
        for id in &ids {
            store.index_body_text(*id, &format!("{body} invoice {}", id.0)).unwrap();
        }
        let index = t.elapsed();
        let t = Instant::now();
        for page in 0..50 {
            store.list_messages(f, 100, page * 100).unwrap();
        }
        let list = t.elapsed();
        let t = Instant::now();
        for q in ["agenda", "invoice", "Subject 1999", "nothing-here", "week"] {
            for _ in 0..20 {
                store.search(q, 200).unwrap();
            }
        }
        let search = t.elapsed();
        println!(
            "{label:>9}: insert {N} headers {:>5} ms | index 2000 bodies {:>5} ms | 50 pages of the list {:>4} ms | 100 searches {:>5} ms",
            insert.as_millis(),
            index.as_millis(),
            list.as_millis(),
            search.as_millis()
        );
    };
    let dir = tempfile::tempdir().unwrap();
    run(Store::open_plain_for_speed_check(&dir.path().join("plain.db")), "plain");
    run(Store::open(dir.path().join("enc.db"), &test_key()).unwrap(), "encrypted");
    let t = Instant::now();
    drop(Store::open(dir.path().join("enc.db"), &test_key()).unwrap());
    println!("open encrypted database: {} ms", t.elapsed().as_millis());
}

/// Feature list: "Send later at a set time".
#[test]
fn mail_sent_for_later_waits_for_its_time_and_send_now_cancels_the_wait() {
    let (store, acc, _) = setup();
    let later = rustle_domain::OutgoingDraft { send_at: Some(10_000), ..outgoing("Later") };
    let id = store.outbox_add(acc, &later, None).unwrap();
    let now = store.outbox_add(acc, &outgoing("Now"), None).unwrap();
    assert_eq!(store.outbox_get(id).unwrap().unwrap().send_at, 10_000);
    assert_eq!(store.outbox_due(9_999).unwrap().iter().map(|i| i.id).collect::<Vec<_>>(), [now]);
    assert_eq!(store.outbox_next_due().unwrap(), Some(0));
    assert!(store.outbox_claim(now).unwrap());
    store.outbox_sent(now).unwrap();
    assert_eq!(store.outbox_next_due().unwrap(), Some(10_000), "the worker sleeps until then");

    // A working sync hurries waiting mail, but not mail that was sent for later.
    store.outbox_hurry(acc, true).unwrap();
    assert!(store.outbox_due(9_999).unwrap().is_empty());
    // A failed try after its time waits for the retry, not for the old time.
    assert!(store.outbox_claim(id).unwrap());
    store.outbox_failed(id, rustle_domain::OutboxState::Waiting, "no connection", 20_000).unwrap();
    assert!(store.outbox_due(15_000).unwrap().is_empty());
    assert_eq!(store.outbox_due(20_000).unwrap().len(), 1);

    // "Send now" goes at once.
    store.outbox_failed(id, rustle_domain::OutboxState::Waiting, "no connection", 20_000).unwrap();
    assert!(store.outbox_retry_now(id).unwrap());
    assert_eq!(store.outbox_due(0).unwrap().len(), 1);
}

/// Feature list: "Aliases (send-as addresses)".
#[test]
fn send_as_addresses_are_kept_per_account() {
    let (store, acc, _) = setup();
    assert!(store.aliases(acc).unwrap().is_empty());
    let info = Address { name: Some("Shop".into()), email: "info@example.be".into() };
    store.set_aliases(acc, std::slice::from_ref(&info)).unwrap();
    assert_eq!(store.aliases(acc).unwrap(), [info]);
    store.set_aliases(acc, &[]).unwrap();
    assert!(store.aliases(acc).unwrap().is_empty());
    assert!(store.set_aliases(AccountId(999), &[]).is_err());
}

/// "All inboxes": the newest mail of every inbox together, newest first, no more than asked.
#[test]
fn mail_of_several_folders_comes_together_newest_first() {
    let (store, _, inbox) = setup();
    let other = store.insert_account(&sample_config("other@example.com")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_messages(inbox, &[msg(1, 100, false), msg(2, 300, true), msg(3, 500, false)]).unwrap();
    store.upsert_messages(other_inbox, &[msg(1, 200, false), msg(2, 400, false)]).unwrap();

    let all = store.list_messages_in(&[inbox, other_inbox], &QuickFilter::default(), ListOrder::default(), 10).unwrap();
    let dates: Vec<i64> = all.iter().map(|m| m.date).collect();
    assert_eq!(dates, vec![500, 400, 300, 200, 100]);
    assert_eq!(all[1].folder_id, other_inbox, "each row knows its own folder");

    let first =
        store.list_messages_in(&[inbox, other_inbox], &QuickFilter::default(), ListOrder::default(), 3).unwrap();
    assert_eq!(first.iter().map(|m| m.date).collect::<Vec<_>>(), vec![500, 400, 300]);
    assert!(store.list_messages_in(&[], &QuickFilter::default(), ListOrder::default(), 10).unwrap().is_empty());
}

/// Feature list: "Own replies shown inside conversations".
#[test]
fn sent_answers_of_conversations_are_found() {
    let (store, acc, inbox) = setup();
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    let other = store.upsert_folder(acc, "Archive", Some("/"), None).unwrap();
    store.upsert_messages(inbox, &[linked(1, "Offerte", "<a@x>", &[]), linked(2, "Lunch", "<l@x>", &[])]).unwrap();
    store
        .upsert_messages(sent, &[linked(1, "Re: Offerte", "<b@me>", &["<a@x>"]), linked(2, "Elders", "<e@me>", &[])])
        .unwrap();
    store.upsert_messages(other, &[linked(1, "Re: Offerte", "<c@x>", &["<a@x>"])]).unwrap();
    let offerte = threads(&store, inbox)[0].1;
    let found = store.sent_in_threads(acc, &[offerte, 0]).unwrap();
    assert_eq!(found.len(), 1, "only mail in Sent, only of this conversation");
    assert_eq!((found[0].subject.as_str(), found[0].folder_id), ("Re: Offerte", sent));
    assert!(store.sent_in_threads(acc, &[]).unwrap().is_empty());
    assert!(store.sent_in_threads(AccountId(999), &[offerte]).unwrap().is_empty(), "other accounts are left out");
}

#[test]
fn file_database_uses_wal_with_normal_sync() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("mail.db"), &test_key()).unwrap();
    let conn = store.conn();
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
    let sync: i64 = conn.query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
    assert_eq!(mode, "wal");
    assert_eq!(sync, 1, "1 = NORMAL");
    drop(conn);
    // Review finding: mail that only lives here must not wait for a later flush.
    let seen = store.durable(|c| Ok(c.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0)).unwrap())).unwrap();
    assert_eq!(seen, 2, "2 = FULL while writing outbox or drafts");
    let after: i64 = store.conn().query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
    assert_eq!(after, 1, "and back to NORMAL");
    assert!(store.durable::<()>(|_| Err(StoreError::NotFound("boom".into()))).is_err());
    let after_err: i64 = store.conn().query_row("PRAGMA synchronous", [], |r| r.get(0)).unwrap();
    assert_eq!(after_err, 1, "back to NORMAL even on error");
}

#[test]
fn old_web_pictures_are_forgotten() {
    let store = Store::open_in_memory().unwrap();
    store.save_web_image("https://a.example/old.png", "image/png", b"old").unwrap();
    store.save_web_image("https://a.example/new.png", "image/png", b"new").unwrap();
    store.conn().execute("UPDATE web_images SET fetched_at = 100 WHERE url LIKE '%old%'", []).unwrap();
    assert_eq!(store.web_images_forget_before(1_000).unwrap(), 1);
    assert!(store.web_image("https://a.example/old.png").unwrap().is_none());
    assert!(store.web_image("https://a.example/new.png").unwrap().is_some());
}
