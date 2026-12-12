//! Schema migrations. Each entry runs once, in order; `PRAGMA user_version`
//! records how many have run. Never edit a migration that has shipped: add a new one.

pub const MIGRATIONS: &[&str] = &[
    // 1: initial schema
    r#"
    CREATE TABLE accounts (
        id            INTEGER PRIMARY KEY,
        display_name  TEXT NOT NULL,
        email         TEXT NOT NULL,
        provider      TEXT NOT NULL,
        username      TEXT NOT NULL,
        auth          TEXT NOT NULL,
        imap_host     TEXT NOT NULL,
        imap_port     INTEGER NOT NULL,
        imap_security TEXT NOT NULL,
        smtp_host     TEXT NOT NULL,
        smtp_port     INTEGER NOT NULL,
        smtp_security TEXT NOT NULL,
        created_at    INTEGER NOT NULL DEFAULT (unixepoch())
    );

    CREATE TABLE folders (
        id            INTEGER PRIMARY KEY,
        account_id    INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        path          TEXT NOT NULL,
        delimiter     TEXT,
        role          TEXT,
        uid_validity  INTEGER,
        last_synced   INTEGER,
        UNIQUE (account_id, path)
    );

    CREATE TABLE messages (
        id            INTEGER PRIMARY KEY,
        folder_id     INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
        uid           INTEGER NOT NULL,
        subject       TEXT NOT NULL,
        from_name     TEXT,
        from_email    TEXT,
        to_json       TEXT NOT NULL DEFAULT '[]',
        date          INTEGER NOT NULL,
        flags         INTEGER NOT NULL DEFAULT 0,
        size          INTEGER NOT NULL DEFAULT 0,
        message_id_header TEXT,
        UNIQUE (folder_id, uid)
    );

    CREATE INDEX messages_folder_date ON messages(folder_id, date DESC);
    "#,
    // 2: cached full message source, fetched when a message is opened
    r#"
    CREATE TABLE message_bodies (
        message_id  INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
        raw         BLOB NOT NULL,
        fetched_at  INTEGER NOT NULL DEFAULT (unixepoch())
    );
    "#,
];
