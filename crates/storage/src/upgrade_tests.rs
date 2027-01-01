//! A database as each release left it, with a row of every kind the user made,
//! upgraded to this version.

use rusqlite::Connection;
use rustle_domain::AccountId;

use crate::{MIGRATIONS, Store, apply_migration};

/// Each release and the number of migrations it shipped with.
const RELEASES: [(&str, usize); 6] =
    [("0.1.0", 30), ("0.2.0", 31), ("0.3.0", 35), ("0.3.2", 64), ("0.4.0", 65), ("0.7.0", 70)];

/// Only columns that 0.1.0 already had, with the JSON as it wrote it.
const ROWS: &str = r#"
INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
    imap_security, smtp_host, smtp_port, smtp_security, signature, aliases)
VALUES (1, 'Ann', 'ann@example.test', 'custom', 'ann', 'password', 'imap.example.test', 993,
    'tls', 'smtp.example.test', 587, 'starttls', 'Greetings, Ann', '[{"name":"Sales","email":"sales@example.test"}]');
INSERT INTO folders (id, account_id, path, delimiter, role, uid_validity, last_synced)
VALUES (1, 1, 'INBOX', '/', 'inbox', 7, 100), (2, 1, 'Invoices', '/', NULL, 8, 100);
INSERT INTO messages (id, folder_id, uid, subject, from_name, from_email, to_json, date, flags, size, message_id_header)
VALUES (1, 1, 11, 'Quarterly figures', 'Bob', 'bob@example.test',
    '[{"name":"Ann","email":"ann@example.test"}]', 1000, 1, 500, '<figures@example.test>');
INSERT INTO message_bodies (message_id, raw) VALUES (1, X'48656C6C6F');
INSERT INTO calendars (id, account_id, url, name, color, source)
VALUES (1, 1, 'https://dav.example.test/work/', 'Work', '#3A87AD', 'dav');
INSERT INTO calendar_objects (calendar_id, url, etag, ics)
VALUES (1, 'a.ics', 'e1', 'BEGIN:VCALENDAR' || char(13, 10) || 'BEGIN:VEVENT' || char(13, 10) ||
    'UID:event-1' || char(13, 10) || 'END:VEVENT' || char(13, 10) || 'END:VCALENDAR');
INSERT INTO dav_endpoints (account_id, kind, url, checked_at) VALUES (1, 'caldav', 'https://dav.example.test/', 100);
INSERT INTO contacts (id, account_id, source, etag, name) VALUES (1, 1, 'c.vcf', 'e1', 'Carol');
INSERT INTO contact_emails (contact_id, email) VALUES (1, 'carol@example.test');
INSERT INTO own_contacts (id, name, created_at) VALUES (1, 'Dirk', 100);
INSERT INTO own_contact_emails (contact_id, email) VALUES (1, 'dirk@example.test');
INSERT INTO contact_groups (id, name) VALUES (1, 'Team');
INSERT INTO contact_group_members (group_id, email, name) VALUES (1, 'dirk@example.test', 'Dirk');
INSERT INTO drafts (id, account_id, data, updated_at)
VALUES (1, 1, '{"kind":"new","to":"bob@example.test","subject":"Half written","body":"Dear Bob"}', 100);
INSERT INTO outbox (id, account_id, draft, source, state, next_try_at, send_at)
VALUES (1, 1, '{"to":["bob@example.test"],"cc":[],"bcc":[],"subject":"Not sent yet","body":"See you"}',
    NULL, 'waiting', 0, 4000000000000);
INSERT INTO invite_answers (account_id, uid, sequence, answer, answered_at) VALUES (1, 'event-1', 0, 'accepted', 100);
INSERT INTO templates (name, body) VALUES ('Thanks', 'Thank you for your mail.');
INSERT INTO snoozed (message_id, until) VALUES (1, 4000000000);
INSERT INTO rules (account_id, field, value, action, folder_id, position) VALUES (1, 'from', 'bob', 'move', 2, 0);
INSERT INTO tasks (title, due, created_at) VALUES ('Send the figures', '2030-01-31', 100);
INSERT INTO saved_searches (query) VALUES ('from:bob');
INSERT INTO recent_searches (query, used_at) VALUES ('figures', 100);
INSERT INTO reminders_done (key, done_at) VALUES ('event-1@100', 100);
INSERT INTO ui_state (name, value) VALUES ('folders', '["Invoices"]');
INSERT INTO picture_senders (email) VALUES ('bob@example.test');
"#;

/// Every table the user's own things are in, and the columns a newer version
/// changes on purpose.
const KEPT: [(&str, &[&str]); 25] = [
    ("accounts", &[]),
    // A cache: the next sync looks at the folder again.
    ("folders", &["sync_mark"]),
    ("messages", &[]),
    ("message_bodies", &["indexed"]),
    ("calendars", &[]),
    // Read from the event file when the database is opened.
    ("calendar_objects", &["uid"]),
    ("dav_endpoints", &[]),
    ("contacts", &[]),
    ("contact_emails", &[]),
    ("own_contacts", &[]),
    ("own_contact_emails", &[]),
    ("contact_groups", &[]),
    // Migration 46 asks the user to confirm old members again.
    ("contact_group_members", &["contact_id"]),
    ("drafts", &[]),
    // Migration 36 gives a queued message its Message-ID.
    ("outbox", &["draft"]),
    ("invite_answers", &[]),
    ("templates", &[]),
    ("snoozed", &[]),
    ("rules", &[]),
    ("tasks", &[]),
    ("saved_searches", &[]),
    ("recent_searches", &[]),
    ("reminders_done", &[]),
    ("ui_state", &[]),
    ("picture_senders", &[]),
];

fn release(migrations: usize) -> Connection {
    let mut conn = Connection::open_in_memory().unwrap();
    let tx = conn.transaction().unwrap();
    for (i, sql) in MIGRATIONS[..migrations].iter().enumerate() {
        apply_migration(&tx, i as u32 + 1, sql).unwrap();
    }
    tx.pragma_update(None, "user_version", migrations as u32).unwrap();
    tx.commit().unwrap();
    conn.execute_batch(ROWS).unwrap();
    conn
}

fn strings(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |r| r.get(0)).unwrap();
    rows.collect::<rusqlite::Result<_>>().unwrap()
}

/// The named columns of every row, as SQL literals.
fn rows(conn: &Connection, table: &str, columns: &[String]) -> Vec<String> {
    let cells: Vec<String> = columns.iter().map(|c| format!("quote(\"{c}\")")).collect();
    strings(conn, &format!("SELECT {} FROM {table} ORDER BY 1", cells.join(" || ', ' || ")))
}

fn schema(conn: &Connection) -> Vec<String> {
    strings(conn, "SELECT type || ' ' || name || ': ' || coalesce(sql, '') FROM sqlite_master ORDER BY type, name")
}

#[test]
fn an_upgrade_from_every_release_keeps_what_the_user_made() {
    let fresh = schema(&Store::open_in_memory().unwrap().conn());
    for (version, migrations) in RELEASES {
        let conn = release(migrations);
        let before: Vec<(&str, Vec<String>, Vec<String>)> = KEPT
            .iter()
            .map(|(table, changed)| {
                let mut columns =
                    strings(&conn, &format!("SELECT name FROM pragma_table_info('{table}') ORDER BY cid"));
                columns.retain(|c| !changed.contains(&c.as_str()));
                let kept = rows(&conn, table, &columns);
                assert!(!kept.is_empty(), "{version}: the fixture has no row in {table}");
                (*table, columns, kept)
            })
            .collect();

        let store = Store::init(conn).unwrap();

        {
            let conn = store.conn();
            for (table, columns, kept) in &before {
                assert_eq!(&rows(&conn, table, columns), kept, "{version}: {table}");
            }
            assert_eq!(schema(&conn), fresh, "{version}: not the schema of a new database");
            assert_eq!(strings(&conn, "SELECT \"table\" FROM pragma_foreign_key_check"), Vec::<String>::new());
            assert_eq!(strings(&conn, "PRAGMA integrity_check"), vec!["ok".to_owned()]);
        }

        let account = AccountId(1);
        assert_eq!(store.list_drafts().unwrap()[0].content.subject, "Half written", "{version}");
        let waiting = store.outbox_list().unwrap();
        assert_eq!(waiting[0].draft.subject, "Not sent yet", "{version}");
        assert_eq!(waiting[0].draft.to, ["bob@example.test"], "{version}");
        assert_eq!(store.rules(account).unwrap()[0].contains, "bob", "{version}");
        assert_eq!(store.tasks().unwrap()[0].title, "Send the figures", "{version}");
        assert_eq!(store.groups().unwrap()[0].members.len(), 1, "{version}");
        assert_eq!(store.snoozed().unwrap()[0].1, 4_000_000_000, "{version}");
        assert_eq!(store.list_calendars(account).unwrap()[0].name, "Work", "{version}");
        assert!(!store.people_in(None).unwrap().is_empty(), "{version}");
    }
}

#[test]
fn an_upgraded_web_calendar_counts_from_its_last_try() {
    const HEALTH: usize = 69;
    let mut conn = release(HEALTH);
    conn.execute_batch(
        "INSERT INTO calendars (id, account_id, url, name, color, source, ctag)
         VALUES (2, 1, 'https://club.example.org/a.ics', 'Football', '#3A87AD', 'web', '1000')",
    )
    .unwrap();
    let tx = conn.transaction().unwrap();
    apply_migration(&tx, HEALTH as u32 + 1, MIGRATIONS[HEALTH]).unwrap();
    tx.commit().unwrap();
    let ok_at: Option<i64> = conn.query_row("SELECT web_ok_at FROM calendars WHERE id = 2", [], |r| r.get(0)).unwrap();
    assert_eq!(ok_at, Some(1000));
}
