-- Colour tags a server cannot keep (Exchange), by mail: see `kept_tags.rs`.
CREATE TABLE kept_tags (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    mail       TEXT NOT NULL,
    flags      INTEGER NOT NULL,
    PRIMARY KEY (account_id, mail)
) WITHOUT ROWID;
