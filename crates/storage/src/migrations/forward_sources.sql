-- A forward takes its attachments from the original mail. A move, here or elsewhere,
-- deletes that mail's row and body while the forward is still being written.
CREATE TABLE forward_sources (
    message_id INTEGER PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    -- Filled only when the row goes.
    raw BLOB
);

CREATE TRIGGER messages_keep_forward_source BEFORE DELETE ON messages
WHEN EXISTS (SELECT 1 FROM forward_sources WHERE message_id = OLD.id) BEGIN
    UPDATE forward_sources SET raw = (SELECT raw FROM message_bodies WHERE message_id = OLD.id)
     WHERE message_id = OLD.id;
END;

-- Sent or thrown away: nothing needs the copy any more.
CREATE TRIGGER drafts_release_forward_source AFTER DELETE ON drafts
WHEN (CASE WHEN json_valid(OLD.data) THEN json_type(OLD.data, '$.attachments_from') END) = 'integer' BEGIN
    DELETE FROM forward_sources
     WHERE message_id = json_extract(OLD.data, '$.attachments_from') AND NOT EXISTS (
         SELECT 1 FROM drafts WHERE (CASE WHEN json_valid(data) THEN json_extract(data, '$.attachments_from') END)
            = forward_sources.message_id);
END;
