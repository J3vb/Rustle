-- Copies still to be put in Sent: the mail went out, the copy did not get there yet.
CREATE TABLE sent_copies (
    id          INTEGER PRIMARY KEY,
    account_id  INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    raw         BLOB NOT NULL,
    refused     INTEGER NOT NULL DEFAULT 0,
    next_try_at INTEGER NOT NULL DEFAULT 0,
    created_at  INTEGER NOT NULL DEFAULT (unixepoch())
);
-- Drafts whose message was put in the outbox. The window normally removes them itself.
CREATE TABLE sent_drafts (
    draft_id INTEGER PRIMARY KEY REFERENCES drafts(id) ON DELETE CASCADE,
    data     TEXT NOT NULL
);
