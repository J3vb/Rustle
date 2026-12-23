-- Rules act on new mail. A mail a rule moved can come back to the Inbox, moved there on
-- the phone or in webmail: that is not new mail. Remember what it looked like.
CREATE TABLE rule_moved (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    signature BLOB NOT NULL,
    PRIMARY KEY (account_id, signature)
) WITHOUT ROWID;
