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
    // 36: a window or a running job can still have an id after the row is gone.
    // Use the same allocation rule as accounts and messages in migration 34.
    r#"
    INSERT INTO id_floors (name, last) VALUES
        ('outbox', (SELECT coalesce(max(id), 0) FROM outbox)),
        ('drafts', (SELECT coalesce(max(id), 0) FROM drafts)),
        ('folders', (SELECT coalesce(max(id), 0) FROM folders)),
        ('calendars', (SELECT coalesce(max(id), 0) FROM calendars));
    CREATE TRIGGER outbox_id_floor AFTER DELETE ON outbox BEGIN
        UPDATE id_floors SET last = OLD.id WHERE name = 'outbox' AND last < OLD.id;
    END;
    CREATE TRIGGER drafts_id_floor AFTER DELETE ON drafts BEGIN
        UPDATE id_floors SET last = OLD.id WHERE name = 'drafts' AND last < OLD.id;
    END;
    CREATE TRIGGER folders_id_floor AFTER DELETE ON folders BEGIN
        UPDATE id_floors SET last = OLD.id WHERE name = 'folders' AND last < OLD.id;
    END;
    CREATE TRIGGER calendars_id_floor AFTER DELETE ON calendars BEGIN
        UPDATE id_floors SET last = OLD.id WHERE name = 'calendars' AND last < OLD.id;
    END;

    -- A deleted message could still be referenced in 0.2.0. Include those ids
    -- when upgrading, even if they are higher than every surviving message.
    WITH documents(body) AS (
        SELECT draft FROM outbox UNION ALL SELECT source FROM outbox UNION ALL SELECT data FROM drafts
    )
    UPDATE id_floors SET last = max(last, coalesce((
        SELECT max(field.value) FROM documents,
               json_each(CASE WHEN json_valid(body) THEN body ELSE '{}' END) AS field
        WHERE field.key IN ('attachments_from', 'replying_to') AND field.type = 'integer'
    ), 0)) WHERE name = 'messages';

    -- Rows queued before stable Message-IDs existed get one permanent value.
    UPDATE outbox SET draft = json_set(draft, '$.message_id', '<' || lower(hex(randomblob(16))) || '@rustle.invalid>')
    WHERE CASE WHEN json_valid(draft) THEN json_type(draft) = 'object'
        AND coalesce(json_extract(draft, '$.message_id'), '') = '' ELSE 0 END;

    -- NULL means the old version retained a reference but no attachment bytes.
    ALTER TABLE outbox ADD COLUMN attachment_count INTEGER;
    UPDATE outbox SET attachment_count = 0
    WHERE CASE WHEN json_valid(draft) THEN json_extract(draft, '$.attachments_from') IS NULL
        AND coalesce(json_array_length(draft, '$.files'), 0) = 0 ELSE 0 END;
    UPDATE outbox SET state = 'stopped',
        last_error = 'This older message has no saved attachment copies. Choose Change and check its attachments.'
    WHERE attachment_count IS NULL AND state IN ('waiting', 'sign_in') AND json_valid(draft);
    CREATE TABLE outbox_attachments (
        outbox_id INTEGER NOT NULL REFERENCES outbox(id) ON DELETE CASCADE,
        position  INTEGER NOT NULL,
        filename  TEXT NOT NULL,
        mime      TEXT NOT NULL,
        data      BLOB NOT NULL,
        PRIMARY KEY (outbox_id, position)
    ) WITHOUT ROWID;
    ALTER TABLE outbox ADD COLUMN invite_key TEXT;

    ALTER TABLE folders ADD COLUMN highest_seen_uid INTEGER;
    UPDATE folders SET highest_seen_uid = (SELECT max(uid) FROM messages WHERE folder_id = folders.id);
    "#,
    // 37: Follow local contacts in groups and avoid counting the same mail again after a move.
    r#"
    ALTER TABLE contact_group_members ADD COLUMN contact_id INTEGER REFERENCES own_contacts(id) ON DELETE CASCADE;
    UPDATE contact_group_members AS m SET contact_id = (
        SELECT min(e.contact_id) FROM own_contact_emails e
         WHERE e.email = m.email HAVING count(DISTINCT e.contact_id) = 1
    ) WHERE NOT EXISTS (SELECT 1 FROM contact_emails c WHERE lower(c.email) = m.email)
        AND trim(m.name) <> ''
        AND EXISTS (SELECT 1 FROM own_contacts o JOIN own_contact_emails e ON e.contact_id = o.id
                    WHERE e.email = m.email AND o.name = m.name);
    CREATE INDEX contact_group_members_contact ON contact_group_members(contact_id);

    CREATE TABLE scored_mail (
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        msg_id TEXT NOT NULL,
        sent INTEGER NOT NULL,
        PRIMARY KEY (account_id, msg_id, sent)
    ) WITHOUT ROWID;
    INSERT OR IGNORE INTO scored_mail (account_id, msg_id, sent)
      SELECT f.account_id, m.message_id_header, 0 FROM messages m JOIN folders f ON m.folder_id = f.id
       WHERE trim(m.message_id_header) <> '';
    INSERT OR IGNORE INTO scored_mail (account_id, msg_id, sent)
      SELECT f.account_id, m.message_id_header, 1 FROM messages m JOIN folders f ON m.folder_id = f.id
       WHERE trim(m.message_id_header) <> '' AND f.role = 'sent';
    "#,
    // 38: Hide a move in progress while preserving the original row until the server confirms.
    r#"
    CREATE TABLE pending_moves (
        message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
    );
    "#,
    // 39: A reminder can be snoozed across restarts.
    r#"
    CREATE TABLE reminder_snooze (event TEXT PRIMARY KEY, until_at INTEGER NOT NULL);
    "#,
    // 40: Without UIDPLUS the server keeps old draft copies marked deleted.
    // Hide them in every list, while retaining their UIDs for synchronization.
    r#"
    CREATE INDEX messages_deleted_folder ON messages(folder_id) WHERE (flags & 8) <> 0;
    CREATE VIEW hidden_messages AS
        SELECT message_id FROM pending_moves
        UNION ALL
        SELECT m.id FROM messages m JOIN folders f ON m.folder_id = f.id
         WHERE f.role = 'drafts' AND (m.flags & 8) <> 0;

    -- Each new intent supersedes the last one for this mark. Only acknowledge
    -- its own id, even if a delete raced a server upload on another connection.
    CREATE TABLE server_draft_jobs (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        token TEXT NOT NULL,
        raw BLOB,
        UNIQUE (account_id, token)
    );
    CREATE TRIGGER drafts_queue_delete AFTER DELETE ON drafts
    WHEN json_valid(OLD.data) BEGIN
        INSERT OR REPLACE INTO server_draft_jobs (account_id, token, raw)
        SELECT id, json_extract(OLD.data, '$.server_token'), NULL FROM accounts
         WHERE id = coalesce(json_extract(OLD.data, '$.server_account'), OLD.account_id)
           AND json_type(OLD.data, '$.server_token') = 'text';
    END;
    "#,
    // 41: A snooze that ends offline still needs an unread update on the server.
    r#"
    CREATE TABLE pending_wakes (
        message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
    );
    "#,
    // 42: Only a UIDVALIDITY reset in the same folder can restore a snooze.
    // The old table lacks the source folder and cannot be matched reliably.
    r#"
    DROP TRIGGER messages_keep_snooze;
    DROP TRIGGER messages_snooze_again;
    DROP TRIGGER accounts_drop_kept_snoozes;
    DROP TABLE snoozed_kept;
    CREATE TABLE snoozed_kept (
        folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
        message_id_header TEXT NOT NULL,
        until INTEGER NOT NULL,
        PRIMARY KEY (folder_id, message_id_header)
    ) WITHOUT ROWID;
    CREATE TRIGGER messages_snooze_again AFTER INSERT ON messages
    WHEN NEW.message_id_header IS NOT NULL AND EXISTS (SELECT 1 FROM snoozed_kept) BEGIN
        INSERT INTO snoozed (message_id, until)
        SELECT NEW.id, k.until FROM snoozed_kept k JOIN folders f ON f.id = NEW.folder_id
        WHERE k.folder_id = NEW.folder_id AND k.message_id_header = NEW.message_id_header
            AND k.until > unixepoch() AND f.role IS NOT 'trash' AND f.role IS NOT 'junk'
        ON CONFLICT (message_id) DO NOTHING;
        DELETE FROM snoozed_kept WHERE folder_id = NEW.folder_id AND message_id_header = NEW.message_id_header;
    END;
    "#,
    // 43: Unverified legacy forwards and durable attachment copies for Change and Undo.
    r#"
    -- An old forward may already point at a different message with the same id.
    -- Keep its names for review but never fetch bytes from that id, even on edit.
    UPDATE drafts SET data = json_set(data, '$.attachments_from', NULL,
        '$.attachment_names', json(CASE WHEN json_array_length(data, '$.attachment_names') > 0
            THEN json_extract(data, '$.attachment_names') ELSE '["Forwarded attachment"]' END))
    WHERE CASE WHEN json_valid(data) THEN json_type(data, '$.attachments_from') = 'integer' ELSE 0 END;
    UPDATE outbox SET draft = json_set(draft, '$.attachments_from', NULL)
    WHERE attachment_count IS NULL AND CASE WHEN json_valid(draft)
        THEN json_type(draft, '$.attachments_from') = 'integer' ELSE 0 END;
    UPDATE outbox SET source = json_set(source, '$.attachments_from', NULL)
    WHERE attachment_count IS NULL AND CASE WHEN json_valid(source)
        THEN json_type(source, '$.attachments_from') = 'integer' ELSE 0 END;

    CREATE TABLE draft_attachments (
        draft_id INTEGER NOT NULL REFERENCES drafts(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        filename TEXT NOT NULL,
        mime TEXT NOT NULL,
        data BLOB NOT NULL,
        PRIMARY KEY (draft_id, position)
    ) WITHOUT ROWID;
    "#,
    // 44: Recover a folder deletion interrupted between RENAME and DELETE.
    r#"
    CREATE TABLE pending_folder_renames (
        folder_id INTEGER PRIMARY KEY REFERENCES folders(id) ON DELETE CASCADE,
        temporary TEXT NOT NULL
    );
    CREATE TRIGGER folders_drop_stale_rename AFTER UPDATE OF path, uid_validity ON folders
    WHEN OLD.path IS NOT NEW.path OR OLD.uid_validity IS NOT NEW.uid_validity BEGIN
        DELETE FROM pending_folder_renames WHERE folder_id = OLD.id;
    END;
    "#,
    // 45: A paused move keeps its original path for review after an IMAP server change.
    r#"
    ALTER TABLE rules ADD COLUMN detached_path TEXT;
    "#,
    // 46: Review legacy group members and count each mail once for address suggestions.
    r#"
    -- Older group rows did not record whether the address was typed or chosen
    -- from a card. Even links guessed in migration 37 need confirmation.
    ALTER TABLE contact_group_members ADD COLUMN needs_review INTEGER NOT NULL DEFAULT 0;
    UPDATE contact_group_members SET needs_review = 1, contact_id = NULL;

    -- Rebuild rankings from retained headers in this transaction. Text keys are
    -- Message-IDs, binary keys are header fingerprints when that ID is absent.
    ALTER TABLE scored_mail RENAME TO prior_scored_mail;
    CREATE TABLE scored_mail (
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        msg_id BLOB NOT NULL,
        sent INTEGER NOT NULL,
        PRIMARY KEY (account_id, msg_id, sent)
    ) WITHOUT ROWID;
    UPDATE known_addresses SET score = 0;
    "#,
    // 47: An offline forward may still need the original from IMAP.
    r#"
    ALTER TABLE server_draft_jobs ADD COLUMN pending_forward TEXT;
    CREATE TABLE server_draft_parts (
        job INTEGER NOT NULL REFERENCES server_draft_jobs(id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        filename TEXT NOT NULL,
        mime TEXT NOT NULL,
        data BLOB NOT NULL,
        PRIMARY KEY (job, position)
    ) WITHOUT ROWID;
    "#,
    // 48: A refused EXAMINE leaves both names reserved, without blocking a server change.
    r#"
    ALTER TABLE pending_folder_renames ADD COLUMN retry_later INTEGER NOT NULL DEFAULT 0;
    "#,
    // 49: Recognise mail moved back to the Inbox even when shutdown cancels its refresh.
    r#"
    CREATE TABLE inbox_returns (
        folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
        uid INTEGER,
        signature BLOB,
        after_uid INTEGER,
        UNIQUE (folder_id, uid),
        CHECK ((uid IS NULL) = (signature IS NOT NULL))
    );
    CREATE TRIGGER folders_drop_old_returns AFTER UPDATE OF uid_validity, path, role ON folders
    WHEN OLD.uid_validity IS NOT NEW.uid_validity OR OLD.path IS NOT NEW.path OR OLD.role IS NOT NEW.role BEGIN
        DELETE FROM inbox_returns WHERE folder_id = OLD.id;
    END;
    "#,
    // 50: Keep old snapshots local after an IMAP change and flag incomplete copies in Drafts.
    r#"
    ALTER TABLE drafts ADD COLUMN local_only INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE drafts ADD COLUMN retired_token TEXT;
    ALTER TABLE server_draft_jobs ADD COLUMN retired_for INTEGER REFERENCES drafts(id) ON DELETE CASCADE;
    CREATE VIEW queued_server_drafts AS SELECT * FROM server_draft_jobs WHERE retired_for IS NULL;

    -- A delayed delete command must only wake a durable delete. Record changes of
    -- sender just like discards, in the same transaction as the local save.
    CREATE TRIGGER drafts_move_copy AFTER UPDATE OF data ON drafts
    WHEN CASE WHEN json_valid(OLD.data) AND json_valid(NEW.data) THEN
        coalesce(json_extract(OLD.data, '$.server_account'), OLD.account_id) !=
        coalesce(json_extract(NEW.data, '$.server_account'), NEW.account_id) AND
        json_extract(OLD.data, '$.server_token') = json_extract(NEW.data, '$.server_token')
    ELSE 0 END BEGIN
        DELETE FROM server_draft_jobs
         WHERE account_id = coalesce(json_extract(OLD.data, '$.server_account'), OLD.account_id)
           AND token = json_extract(OLD.data, '$.server_token');
        INSERT INTO server_draft_jobs (account_id, token)
        SELECT id, json_extract(OLD.data, '$.server_token') FROM accounts
         WHERE id = coalesce(json_extract(OLD.data, '$.server_account'), OLD.account_id);
    END;

    -- Only a new, complete local snapshot supersedes the retained copy.
    CREATE TRIGGER drafts_snapshot_ready AFTER INSERT ON server_draft_jobs
    WHEN NEW.raw IS NOT NULL OR NEW.pending_forward IS NOT NULL BEGIN
        UPDATE drafts SET local_only = 0
         WHERE CASE WHEN json_valid(data) THEN
            json_extract(data, '$.server_token') = NEW.token AND
            coalesce(json_extract(data, '$.server_account'), account_id) = NEW.account_id
         ELSE 0 END;
    END;
    CREATE TRIGGER drafts_replace_snapshot AFTER UPDATE OF local_only ON drafts
    WHEN OLD.local_only = 1 AND NEW.local_only = 0 BEGIN
        DELETE FROM server_draft_jobs WHERE retired_for = NEW.id;
    END;
    "#,
    // 51: Only a complete MIME copy can replace a snapshot retained across an IMAP change.
    r#"
    DROP TRIGGER drafts_snapshot_ready;
    CREATE TRIGGER drafts_snapshot_ready AFTER INSERT ON server_draft_jobs
    WHEN NEW.retired_for IS NULL AND (NEW.raw IS NOT NULL OR NEW.pending_forward IS NOT NULL) BEGIN
        UPDATE drafts SET local_only = (NEW.raw IS NULL)
         WHERE CASE WHEN json_valid(data) THEN
            json_extract(data, '$.server_token') = NEW.token AND
            coalesce(json_extract(data, '$.server_account'), account_id) = NEW.account_id
         ELSE 0 END;
    END;
    CREATE TRIGGER drafts_forward_ready AFTER UPDATE OF raw ON server_draft_jobs
    WHEN NEW.retired_for IS NULL AND OLD.raw IS NULL AND NEW.raw IS NOT NULL BEGIN
        UPDATE drafts SET local_only = 0
         WHERE CASE WHEN json_valid(data) THEN
            json_extract(data, '$.server_token') = NEW.token AND
            coalesce(json_extract(data, '$.server_account'), account_id) = NEW.account_id
         ELSE 0 END;
    END;

    -- Earlier versions also cleared the warning when a download was queued.
    UPDATE drafts SET local_only = 1 WHERE CASE WHEN json_valid(data) THEN EXISTS (
        SELECT 1 FROM queued_server_drafts AS j WHERE j.pending_forward IS NOT NULL
            AND j.token = json_extract(drafts.data, '$.server_token')
            AND j.account_id = coalesce(json_extract(drafts.data, '$.server_account'), drafts.account_id)
    ) ELSE 0 END;
    "#,
    // 52: An ambiguous Inbox return can be announced, but must not trigger automatic rules.
    r#"
    CREATE TABLE ambiguous_returns (message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE);
    ALTER TABLE inbox_returns ADD COLUMN uncertain INTEGER NOT NULL DEFAULT 0;
    "#,
    // 53: Bind forwarded files to the attachment selection that produced the MIME.
    r#"
    ALTER TABLE server_draft_jobs ADD COLUMN forward_layout TEXT;

    -- A forward can be queued on a different account from its source. Its
    -- live upload must be free to finish without losing the last local copy.
    CREATE TABLE draft_forward_copies (
        draft_id INTEGER PRIMARY KEY REFERENCES drafts(id) ON DELETE CASCADE,
        raw BLOB NOT NULL,
        forward_layout TEXT
    );
    "#,
    // 54: Preserve explicit group choices and identify consecutive sign-ins to the same servers.
    r#"
    ALTER TABLE contact_group_members ADD COLUMN fixed_address INTEGER NOT NULL DEFAULT 0;
    -- Versions 46-53 stored Keep fixed address and separately typed addresses alike.
    -- Protect both from automatic merges. Pending reviews and contact links stay as they are.
    UPDATE contact_group_members SET fixed_address = 1 WHERE needs_review = 0 AND contact_id IS NULL;

    ALTER TABLE accounts ADD COLUMN credential_revision INTEGER NOT NULL DEFAULT 0;
    "#,
    // 55: Fence late server draft uploads across closes with the same server token.
    r#"
    ALTER TABLE drafts ADD COLUMN upload_revision TEXT;
    -- Once a complete replacement is recorded, never prefer an earlier forward.
    CREATE TRIGGER drafts_release_forward_copy AFTER UPDATE OF local_only ON drafts
    WHEN OLD.local_only = 1 AND NEW.local_only = 0 BEGIN
        DELETE FROM draft_forward_copies WHERE draft_id = NEW.id;
    END;
    "#,
    // 56: Keep queued meeting replies separate from delivered answers.
    r#"
    ALTER TABLE invite_answers ADD COLUMN reply_id INTEGER;

    -- Cancelling or replacing an unsent reply reveals the last confirmed choice.
    CREATE TABLE pending_invite_answers (
        reply_id INTEGER PRIMARY KEY REFERENCES outbox(id) ON DELETE CASCADE,
        account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
        uid TEXT NOT NULL,
        sequence INTEGER NOT NULL,
        answer TEXT NOT NULL,
        answered_at INTEGER NOT NULL,
        UNIQUE (account_id, uid)
    );

    CREATE VIEW current_invite_answers AS
        SELECT account_id, uid, sequence, answer, answered_at, reply_id FROM pending_invite_answers
        UNION ALL
        SELECT account_id, uid, sequence, answer, answered_at, reply_id FROM invite_answers AS a
        WHERE NOT EXISTS (SELECT 1 FROM pending_invite_answers AS p
                          WHERE p.account_id = a.account_id AND p.uid = a.uid);
    "#,
    // 57: Persist calendar work for delivered invitation answers.
    r#"
    ALTER TABLE pending_invite_answers ADD COLUMN calendar_request TEXT;
    ALTER TABLE pending_invite_answers ADD COLUMN calendar_sender TEXT;
    ALTER TABLE invite_answers ADD COLUMN calendar_request TEXT;
    ALTER TABLE invite_answers ADD COLUMN calendar_sender TEXT;
    ALTER TABLE invite_answers ADD COLUMN calendar_started INTEGER NOT NULL DEFAULT 0;
    CREATE INDEX invite_calendar_work ON invite_answers(reply_id) WHERE calendar_request IS NOT NULL;
    "#,
    // 58: A snooze that expired during a UIDVALIDITY reset still needs its unread update and notice.
    r#"
    DROP TRIGGER messages_snooze_again;
    CREATE TRIGGER messages_snooze_again AFTER INSERT ON messages
    WHEN NEW.message_id_header IS NOT NULL AND EXISTS (SELECT 1 FROM snoozed_kept) BEGIN
        INSERT INTO snoozed (message_id, until)
        SELECT NEW.id, k.until FROM snoozed_kept k JOIN folders f ON f.id = NEW.folder_id
        WHERE k.folder_id = NEW.folder_id AND k.message_id_header = NEW.message_id_header
            AND f.role IS NOT 'trash' AND f.role IS NOT 'junk'
        ON CONFLICT (message_id) DO NOTHING;
        DELETE FROM snoozed_kept WHERE folder_id = NEW.folder_id AND message_id_header = NEW.message_id_header;
    END;
    "#,
    // 59: Keep the original LSUB result when a temporary rename survives a restart.
    r#"
    ALTER TABLE pending_folder_renames ADD COLUMN subscribed INTEGER;
    "#,
    // 60: A reused Message-ID cannot give a different delivery a snooze.
    r#"
    DROP TRIGGER messages_snooze_again;
    ALTER TABLE snoozed_kept RENAME TO old_snoozes;
    CREATE TABLE snoozed_kept (
        folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
        message_id_header TEXT NOT NULL,
        headers TEXT NOT NULL,
        until INTEGER NOT NULL,
        PRIMARY KEY (folder_id, message_id_header, headers)
    ) WITHOUT ROWID;
    INSERT INTO snoozed_kept SELECT folder_id, message_id_header, '', until FROM old_snoozes;
    DROP TABLE old_snoozes;

    CREATE TRIGGER messages_snooze_again AFTER INSERT ON messages
    WHEN NEW.message_id_header IS NOT NULL AND EXISTS (SELECT 1 FROM snoozed_kept) BEGIN
        INSERT INTO snoozed (message_id, until)
        SELECT NEW.id, k.until FROM snoozed_kept k JOIN folders f ON f.id = NEW.folder_id
        WHERE k.folder_id = NEW.folder_id AND k.message_id_header = NEW.message_id_header
            AND k.headers = json_array(NEW.subject, NEW.from_name, NEW.from_email, NEW.to_json, NEW.date, NEW.size)
            AND f.role IS NOT 'trash' AND f.role IS NOT 'junk'
        ON CONFLICT (message_id) DO NOTHING;
        DELETE FROM snoozed_kept WHERE folder_id = NEW.folder_id AND message_id_header = NEW.message_id_header
            AND headers = json_array(NEW.subject, NEW.from_name, NEW.from_email, NEW.to_json, NEW.date, NEW.size);
    END;

    -- Pre-upgrade timers lack recipient information. Wait for the complete
    -- refetch and restore only a unique match in the original folder.
    CREATE TRIGGER legacy_snoozes AFTER UPDATE OF last_synced, older_on_server ON folders
    WHEN NEW.last_synced IS NOT NULL AND NEW.older_on_server = 0
        AND EXISTS (SELECT 1 FROM snoozed_kept WHERE folder_id = NEW.id AND headers = '') BEGIN
        INSERT INTO snoozed (message_id, until)
        SELECT min(m.id), k.until FROM snoozed_kept k
        JOIN messages m ON m.folder_id = k.folder_id AND m.message_id_header = k.message_id_header
        WHERE k.folder_id = NEW.id AND k.headers = '' AND NEW.role IS NOT 'trash' AND NEW.role IS NOT 'junk'
        GROUP BY k.message_id_header HAVING count(*) = 1
        ON CONFLICT (message_id) DO NOTHING;
        DELETE FROM snoozed_kept WHERE folder_id = NEW.id AND headers = '';
    END;
    "#,
    // 61: A later folder can interrupt the sync after Inbox headers are committed.
    r#"
    CREATE TABLE pending_inbox_arrivals (
        message_id INTEGER PRIMARY KEY REFERENCES messages(id) ON DELETE CASCADE
    );
    "#,
    // 62: Keep the delivery headers and outstanding local actions across UIDVALIDITY changes.
    r#"
    DROP TRIGGER messages_snooze_again;
    DROP TRIGGER legacy_snoozes;
    -- NULL means the client that fetched the header did not ask for Cc.
    ALTER TABLE messages ADD COLUMN cc_json TEXT;
    ALTER TABLE snoozed ADD COLUMN origins TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE snoozed_kept RENAME TO old_snoozes;
    CREATE TABLE snoozed_kept (
        folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
        message_id_header TEXT NOT NULL,
        headers TEXT NOT NULL,
        until INTEGER,
        origins TEXT NOT NULL DEFAULT '[]',
        wake INTEGER NOT NULL DEFAULT 0,
        arrival INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (folder_id, message_id_header, headers)
    ) WITHOUT ROWID;
    INSERT INTO snoozed_kept (folder_id, message_id_header, headers, until)
        SELECT folder_id, message_id_header, headers, until FROM old_snoozes;
    DROP TABLE old_snoozes;
    UPDATE folders SET sync_mark = NULL WHERE id IN (SELECT folder_id FROM snoozed_kept);
    "#,
    // 63: Keep replacement snoozes tied to their live message during recovery.
    r#"
    CREATE TABLE snooze_replacements (
        message_id INTEGER NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
        folder_id INTEGER NOT NULL,
        message_id_header TEXT NOT NULL,
        headers TEXT NOT NULL,
        PRIMARY KEY (folder_id, message_id_header, headers, message_id),
        FOREIGN KEY (folder_id, message_id_header, headers)
            REFERENCES snoozed_kept(folder_id, message_id_header, headers) ON DELETE CASCADE
    ) WITHOUT ROWID;
    CREATE INDEX snooze_replacements_message ON snooze_replacements(message_id);
    "#,
    // 64: Preserve a recoverable event file while another calendar could still hold a moved copy.
    include_str!("migrations/calendar_pending_removals.sql"),
    // 65: What is left to do after Send survives closing and locking.
    include_str!("migrations/sent_leftovers.sql"),
    // 66: Colour tags a server cannot keep stay on this PC.
    include_str!("migrations/kept_tags.sql"),
    // 67: Which calendar can be changed and which is the server's default one.
    include_str!("migrations/calendar_rights.sql"),
    // 68, 69: An open forward keeps its original. A mail a rule moved, moved back, is not new.
    include_str!("migrations/forward_sources.sql"),
    include_str!("migrations/rule_moved.sql"),
    include_str!("migrations/web_calendar_health.sql"), // 70
];
