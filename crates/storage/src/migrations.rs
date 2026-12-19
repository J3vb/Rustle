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
    // 3: full-text search over headers and the text of downloaded messages
    r#"
    CREATE VIRTUAL TABLE message_search USING fts5(
        subject, sender, recipients, body,
        tokenize = 'unicode61 remove_diacritics 2'
    );

    INSERT INTO message_search (rowid, subject, sender, recipients, body)
        SELECT id, subject, coalesce(from_name, '') || ' ' || coalesce(from_email, ''), to_json, ''
        FROM messages;

    CREATE TRIGGER message_search_insert AFTER INSERT ON messages BEGIN
        INSERT INTO message_search (rowid, subject, sender, recipients, body)
        VALUES (new.id, new.subject, coalesce(new.from_name, '') || ' ' || coalesce(new.from_email, ''), new.to_json, '');
    END;

    CREATE TRIGGER message_search_update AFTER UPDATE OF subject, from_name, from_email, to_json ON messages
    WHEN old.subject IS NOT new.subject OR old.from_name IS NOT new.from_name
      OR old.from_email IS NOT new.from_email OR old.to_json IS NOT new.to_json
    BEGIN
        UPDATE message_search SET
            subject = new.subject,
            sender = coalesce(new.from_name, '') || ' ' || coalesce(new.from_email, ''),
            recipients = new.to_json
        WHERE rowid = new.id;
    END;

    CREATE TRIGGER message_search_delete AFTER DELETE ON messages BEGIN
        DELETE FROM message_search WHERE rowid = old.id;
    END;

    ALTER TABLE message_bodies ADD COLUMN indexed INTEGER NOT NULL DEFAULT 0;
    "#,
    // 4: pictures from the web shown inside mail, downloaded once
    r#"
    CREATE TABLE web_images (
        url         TEXT PRIMARY KEY,
        mime        TEXT NOT NULL,
        data        BLOB NOT NULL,
        fetched_at  INTEGER NOT NULL DEFAULT (unixepoch())
    );
    "#,
    // 5: folders that only hold other folders (IMAP \Noselect) can't hold mail
    r#"
    ALTER TABLE folders ADD COLUMN selectable INTEGER NOT NULL DEFAULT 1;
    "#,
    // 6: calendars (CalDAV) and the event files in them
    r#"
    CREATE TABLE calendars (
        id          INTEGER PRIMARY KEY,
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        url         TEXT NOT NULL,
        name        TEXT NOT NULL,
        color       TEXT,
        ctag        TEXT,
        UNIQUE (account_id, url)
    );

    CREATE TABLE calendar_objects (
        id           INTEGER PRIMARY KEY,
        calendar_id  INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
        url          TEXT NOT NULL,
        etag         TEXT NOT NULL,
        ics          TEXT NOT NULL,
        UNIQUE (calendar_id, url)
    );

    -- Where an account's calendar (or later contacts) server is. url NULL means
    -- "looked, found none"; checked_at says when, so it is retried later.
    CREATE TABLE dav_endpoints (
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        kind        TEXT NOT NULL,
        url         TEXT,
        checked_at  INTEGER NOT NULL,
        PRIMARY KEY (account_id, kind)
    );
    "#,
    // 7: contacts from the account's address book, for address suggestions
    r#"
    CREATE TABLE contacts (
        id          INTEGER PRIMARY KEY,
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        source      TEXT NOT NULL,
        etag        TEXT NOT NULL,
        name        TEXT NOT NULL,
        UNIQUE (account_id, source)
    );

    CREATE TABLE contact_emails (
        contact_id  INTEGER NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
        email       TEXT NOT NULL
    );

    CREATE INDEX contact_emails_contact ON contact_emails(contact_id);
    "#,
    // 8: indexes for two lookups that read every mail row before
    r#"
    -- Other copies of the same mail (Gmail labels), found by Message-ID.
    CREATE INDEX messages_message_id ON messages(message_id_header) WHERE message_id_header IS NOT NULL;

    -- Unread and total counts per folder, without reading the mail rows.
    CREATE INDEX messages_folder_flags ON messages(folder_id, flags);
    "#,
    // 9: how many older messages the server holds that were not downloaded yet
    r#"
    ALTER TABLE folders ADD COLUMN older_on_server INTEGER NOT NULL DEFAULT 0;
    "#,
    // 10: the text put under new messages, per account
    r#"
    ALTER TABLE accounts ADD COLUMN signature TEXT NOT NULL DEFAULT '';
    "#,
    // 11: messages still being written (kept on this computer only); data is JSON
    r#"
    CREATE TABLE drafts (
        id          INTEGER PRIMARY KEY,
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        data        TEXT NOT NULL,
        updated_at  INTEGER NOT NULL
    );
    "#,
    // 12: sync_mark = what the server said about the folder when it was last
    // synced in full. Any change to the folder's mail here clears it, so the
    // next sync looks at the folder again.
    r#"
    ALTER TABLE folders ADD COLUMN sync_mark TEXT;

    CREATE TRIGGER messages_changed_insert AFTER INSERT ON messages BEGIN
        UPDATE folders SET sync_mark = NULL WHERE id = new.folder_id AND sync_mark IS NOT NULL;
    END;

    CREATE TRIGGER messages_changed_update AFTER UPDATE ON messages BEGIN
        UPDATE folders SET sync_mark = NULL WHERE id IN (old.folder_id, new.folder_id) AND sync_mark IS NOT NULL;
    END;

    CREATE TRIGGER messages_changed_delete AFTER DELETE ON messages BEGIN
        UPDATE folders SET sync_mark = NULL WHERE id = old.folder_id AND sync_mark IS NOT NULL;
    END;
    "#,
    // 13: paperclip in the message list, and senders whose web pictures are always shown.
    // `attachments_checked`: the mail stored before this version got its paperclip marks.
    // The update trigger now only fires for changes the server also knows (place and flags),
    // so setting a paperclip mark does not make the next sync compare the whole folder.
    r#"
    ALTER TABLE messages ADD COLUMN has_attachments INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE folders ADD COLUMN attachments_checked INTEGER NOT NULL DEFAULT 0;

    DROP TRIGGER messages_changed_update;
    CREATE TRIGGER messages_changed_update AFTER UPDATE OF folder_id, uid, flags ON messages BEGIN
        UPDATE folders SET sync_mark = NULL WHERE id IN (old.folder_id, new.folder_id) AND sync_mark IS NOT NULL;
    END;

    CREATE TABLE picture_senders (
        email TEXT PRIMARY KEY COLLATE NOCASE
    ) WITHOUT ROWID;
    "#,
    // 14: the people you had mail with, one row per address, for suggestions while
    // typing a recipient. Before this every key press read the To line of every mail.
    // score: 3 for each mail you sent them, 1 for each mail they sent.
    r#"
    CREATE TABLE known_addresses (
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        email      TEXT NOT NULL,
        name       TEXT,
        score      INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (account_id, email)
    ) WITHOUT ROWID;

    INSERT INTO known_addresses (account_id, email, name, score)
    SELECT account_id, lower(email), MAX(name), SUM(weight) FROM (
        SELECT f.account_id AS account_id, j.value ->> 'name' AS name, j.value ->> 'email' AS email, 3 AS weight
          FROM messages m JOIN folders f ON f.id = m.folder_id, json_each(m.to_json) j
         WHERE f.role = 'sent'
        UNION ALL
        SELECT f.account_id, m.from_name, m.from_email, 1
          FROM messages m JOIN folders f ON f.id = m.folder_id
         WHERE m.from_email IS NOT NULL
    )
    WHERE email LIKE '%@%'
    GROUP BY account_id, lower(email);
    "#,
    // 15: conversations. `messages.thread` is the same number for mail that answers
    // each other; `thread_ids` says which Message-ID belongs to which conversation.
    // Stored mail starts as its own conversation; `threads_checked` says its folder
    // was linked up from the headers (done once, at the next sync).
    r#"
    ALTER TABLE messages ADD COLUMN thread INTEGER NOT NULL DEFAULT 0;
    UPDATE messages SET thread = id;
    CREATE INDEX messages_thread ON messages(thread);

    CREATE TABLE thread_ids (
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        msg_id     TEXT NOT NULL,
        thread     INTEGER NOT NULL,
        PRIMARY KEY (account_id, msg_id)
    ) WITHOUT ROWID;
    CREATE INDEX thread_ids_thread ON thread_ids(thread);

    ALTER TABLE folders ADD COLUMN threads_checked INTEGER NOT NULL DEFAULT 0;
    "#,
    // 16: the outbox. A message stays here from Send until the mail server took
    // it, so it survives a lost connection and closing the program.
    r#"
    CREATE TABLE outbox (
        id          INTEGER PRIMARY KEY,
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        draft       TEXT NOT NULL,
        source      TEXT,
        state       TEXT NOT NULL DEFAULT 'waiting',
        attempts    INTEGER NOT NULL DEFAULT 0,
        last_error  TEXT,
        next_try_at INTEGER NOT NULL DEFAULT 0,
        created_at  INTEGER NOT NULL DEFAULT (unixepoch())
    );
    "#,
    // 17: calendar reminders the user dismissed, so they do not come back after a restart.
    r#"
    CREATE TABLE reminders_done (
        key     TEXT PRIMARY KEY,
        done_at INTEGER NOT NULL
    ) WITHOUT ROWID;
    "#,
    // 18: what the user answered to a meeting invitation, so the mail shows it next time.
    r#"
    CREATE TABLE invite_answers (
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        uid         TEXT NOT NULL,
        sequence    INTEGER NOT NULL DEFAULT 0,
        answer      TEXT NOT NULL,
        answered_at INTEGER NOT NULL,
        PRIMARY KEY (account_id, uid)
    ) WITHOUT ROWID;
    "#,
    // 19: reply templates, short texts to put in a mail with one click.
    r#"
    CREATE TABLE templates (
        id         INTEGER PRIMARY KEY,
        name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
        body       TEXT NOT NULL,
        updated_at INTEGER NOT NULL DEFAULT (unixepoch())
    );
    "#,
    // 20: when the user last changed a message's flags here, so a sync that read the
    // server's flags before the change reached the server does not flip them back.
    r#"
    ALTER TABLE messages ADD COLUMN flags_changed_at INTEGER NOT NULL DEFAULT 0;
    "#,
    // 21: snoozed mail, hidden from its folder until `until` (Unix seconds).
    r#"
    CREATE TABLE snoozed (
        message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE,
        until      INTEGER NOT NULL
    );
    CREATE INDEX snoozed_until ON snoozed(until);
    "#,
    // 22: send later: a message in the outbox waits until this time (Unix ms; 0 = now).
    // Kept apart from next_try_at, which a working sync resets to "now".
    r#"
    ALTER TABLE outbox ADD COLUMN send_at INTEGER NOT NULL DEFAULT 0;
    "#,
    // 23: other addresses an account can send as (aliases), as a JSON list of {name, email}.
    r#"
    ALTER TABLE accounts ADD COLUMN aliases TEXT NOT NULL DEFAULT '[]';
    "#,
    // 24: how the window was arranged, where that names mail addresses or folders
    // (closed folders, own order, the folder that was open), so it is encrypted too.
    r#"
    CREATE TABLE ui_state (
        name  TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    "#,
    // 25: web calendars the user subscribed to (an .ics link). Read-only; for
    // them `ctag` holds when the feed was last downloaded (unix seconds).
    r#"
    ALTER TABLE calendars ADD COLUMN source TEXT NOT NULL DEFAULT 'dav';
    "#,
    // 26: mail rules.
    // A rule goes away with its account, and with the folder it moves mail to.
    r#"
    CREATE TABLE rules (
        id          INTEGER PRIMARY KEY,
        account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        field       TEXT NOT NULL,
        value       TEXT NOT NULL,
        action      TEXT NOT NULL,
        folder_id   INTEGER REFERENCES folders(id) ON DELETE CASCADE,
        enabled     INTEGER NOT NULL DEFAULT 1,
        position    INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX rules_account ON rules(account_id, position);
    "#,
    // 27: the task list (to-dos), kept on this computer only.
    r#"
    CREATE TABLE tasks (
        id          INTEGER PRIMARY KEY,
        title       TEXT NOT NULL,
        due         TEXT,
        done_at     INTEGER,
        created_at  INTEGER NOT NULL
    );
    "#,
    // 28: saved searches, search texts kept in the folder list.
    r#"
    CREATE TABLE saved_searches (
        id    INTEGER PRIMARY KEY,
        query TEXT NOT NULL UNIQUE COLLATE NOCASE
    );
    "#,
    // 29: contacts and groups made in Rustle, kept on this PC only.
    r#"
    CREATE TABLE own_contacts (
        id          INTEGER PRIMARY KEY,
        name        TEXT NOT NULL,
        created_at  INTEGER NOT NULL
    );

    CREATE TABLE own_contact_emails (
        contact_id  INTEGER NOT NULL REFERENCES own_contacts(id) ON DELETE CASCADE,
        email       TEXT NOT NULL
    );

    CREATE INDEX own_contact_emails_contact ON own_contact_emails(contact_id);

    CREATE TABLE contact_groups (
        id          INTEGER PRIMARY KEY,
        name        TEXT NOT NULL UNIQUE COLLATE NOCASE
    );

    CREATE TABLE contact_group_members (
        group_id    INTEGER NOT NULL REFERENCES contact_groups(id) ON DELETE CASCADE,
        email       TEXT NOT NULL,
        name        TEXT NOT NULL DEFAULT '',
        PRIMARY KEY (group_id, email)
    ) WITHOUT ROWID;
    "#,
    // 30: recent searches, shown under the search box. Text only, on this PC.
    r#"
    CREATE TABLE recent_searches (
        query    TEXT PRIMARY KEY COLLATE NOCASE,
        used_at  INTEGER NOT NULL
    );
    "#,
    // 31: secondary indexes for background cleanups, indexing, contacts, outbox, and drafts.
    r#"
    CREATE INDEX message_bodies_unindexed ON message_bodies(message_id) WHERE indexed = 0;
    CREATE INDEX web_images_fetched_at ON web_images(fetched_at);
    CREATE INDEX contact_emails_lower_email ON contact_emails(lower(email));
    CREATE INDEX outbox_state ON outbox(state);
    CREATE INDEX drafts_account ON drafts(account_id);
    "#,
    // 32: index plain recipient names/emails in FTS5 (not raw to_json keys), plus folder sort,
    // recent local flag changes, and local-contact lookup indexes.
    r#"
    DROP TRIGGER IF EXISTS message_search_insert;
    DROP TRIGGER IF EXISTS message_search_update;

    CREATE TRIGGER message_search_insert AFTER INSERT ON messages BEGIN
        INSERT INTO message_search (rowid, subject, sender, recipients, body)
        VALUES (
            new.id,
            new.subject,
            coalesce(new.from_name, '') || ' ' || coalesce(new.from_email, ''),
            coalesce(
                (SELECT group_concat(
                    trim(coalesce(json_extract(value, '$.name'), '') || ' ' || coalesce(json_extract(value, '$.email'), '')),
                    ' '
                ) FROM json_each(CASE WHEN json_valid(new.to_json) AND json_type(new.to_json) = 'array' THEN new.to_json ELSE '[]' END)),
                ''
            ),
            ''
        );
    END;

    CREATE TRIGGER message_search_update AFTER UPDATE OF subject, from_name, from_email, to_json ON messages
    WHEN old.subject IS NOT new.subject OR old.from_name IS NOT new.from_name
      OR old.from_email IS NOT new.from_email OR old.to_json IS NOT new.to_json
    BEGIN
        UPDATE message_search SET
            subject = new.subject,
            sender = coalesce(new.from_name, '') || ' ' || coalesce(new.from_email, ''),
            recipients = coalesce(
                (SELECT group_concat(
                    trim(coalesce(json_extract(value, '$.name'), '') || ' ' || coalesce(json_extract(value, '$.email'), '')),
                    ' '
                ) FROM json_each(CASE WHEN json_valid(new.to_json) AND json_type(new.to_json) = 'array' THEN new.to_json ELSE '[]' END)),
                ''
            )
        WHERE rowid = new.id;
    END;

    UPDATE message_search SET recipients = coalesce(
        (SELECT group_concat(
            trim(coalesce(json_extract(j.value, '$.name'), '') || ' ' || coalesce(json_extract(j.value, '$.email'), '')),
            ' '
        ) FROM messages m, json_each(CASE WHEN json_valid(m.to_json) AND json_type(m.to_json) = 'array' THEN m.to_json ELSE '[]' END) j
          WHERE m.id = message_search.rowid),
        ''
    );

    CREATE INDEX messages_folder_date_uid_id ON messages(folder_id, date DESC, uid DESC, id DESC);
    CREATE INDEX messages_folder_flags_changed ON messages(folder_id, flags_changed_at) WHERE flags_changed_at > 0;
    CREATE INDEX own_contact_emails_lower_email ON own_contact_emails(lower(email));
    "#,
    // 33: index calendar object UIDs (so opening invite emails never scans/unfolds every .ics),
    // add partial covering index for tagged_uids, and drop the redundant messages_folder_date index.
    r#"
    ALTER TABLE calendar_objects ADD COLUMN uid TEXT;
    CREATE INDEX calendar_objects_cal_uid ON calendar_objects(calendar_id, uid) WHERE uid IS NOT NULL;
    CREATE INDEX messages_folder_tagged_uid ON messages(folder_id, uid) WHERE ((flags >> 8) & 511) != 0;
    DROP INDEX IF EXISTS messages_folder_date;
    "#,
    // 34: ids of deleted mail and accounts are never given out again. SQLite hands the
    // highest id back after a delete, and a forward in the outbox, a draft or a sync still
    // running for a removed account could then reach the new mail or account under it.
    r#"
    CREATE TABLE id_floors (name TEXT PRIMARY KEY, last INTEGER NOT NULL) WITHOUT ROWID;
    INSERT INTO id_floors (name, last) VALUES
        ('messages', (SELECT coalesce(max(id), 0) FROM messages)),
        ('accounts', (SELECT coalesce(max(id), 0) FROM accounts));
    CREATE TRIGGER messages_id_floor AFTER DELETE ON messages BEGIN
        UPDATE id_floors SET last = OLD.id WHERE name = 'messages' AND last < OLD.id;
    END;
    CREATE TRIGGER accounts_id_floor AFTER DELETE ON accounts BEGIN
        UPDATE id_floors SET last = OLD.id WHERE name = 'accounts' AND last < OLD.id;
    END;
    "#,
    // 35: a snooze outlives its mail's row. A server that renumbers a folder (UIDVALIDITY),
    // a move that fails after the mail left the list, or a move by another program takes
    // the row away; when the same mail (by Message-ID) comes back in this account, it is
    // snoozed again. Not in Trash or Junk: a deleted mail should not come back from there.
    r#"
    CREATE TABLE snoozed_kept (
        account_id        INTEGER NOT NULL,
        message_id_header TEXT NOT NULL,
        until             INTEGER NOT NULL,
        PRIMARY KEY (account_id, message_id_header)
    ) WITHOUT ROWID;
    CREATE TRIGGER messages_keep_snooze BEFORE DELETE ON messages
    WHEN OLD.message_id_header IS NOT NULL BEGIN
        INSERT INTO snoozed_kept (account_id, message_id_header, until)
        SELECT f.account_id, OLD.message_id_header, s.until
        FROM snoozed s JOIN folders f ON f.id = OLD.folder_id
        WHERE s.message_id = OLD.id
        ON CONFLICT (account_id, message_id_header) DO UPDATE SET until = excluded.until;
    END;
    CREATE TRIGGER messages_snooze_again AFTER INSERT ON messages
    WHEN NEW.message_id_header IS NOT NULL AND EXISTS (SELECT 1 FROM snoozed_kept) BEGIN
        INSERT INTO snoozed (message_id, until)
        SELECT NEW.id, k.until
        FROM snoozed_kept k JOIN folders f ON f.id = NEW.folder_id
        WHERE k.account_id = f.account_id AND k.message_id_header = NEW.message_id_header
            AND k.until > unixepoch() AND f.role IS NOT 'trash' AND f.role IS NOT 'junk'
        ON CONFLICT (message_id) DO NOTHING;
        DELETE FROM snoozed_kept
        WHERE message_id_header = NEW.message_id_header
            AND account_id = (SELECT account_id FROM folders WHERE id = NEW.folder_id);
    END;
    CREATE TRIGGER accounts_drop_kept_snoozes AFTER DELETE ON accounts BEGIN
        DELETE FROM snoozed_kept WHERE account_id = OLD.id;
    END;
    -- Event UIDs are read again (by Store::open): a reminder's own UID no longer counts.
    UPDATE calendar_objects SET uid = NULL WHERE uid = char(0);
    "#,
];
