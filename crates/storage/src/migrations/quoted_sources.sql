-- A reply keeps its original's copy too: its draft lets go of it like a forward's does.
DROP TRIGGER drafts_release_forward_source;
CREATE TRIGGER drafts_release_forward_source AFTER DELETE ON drafts
WHEN (CASE WHEN json_valid(OLD.data) THEN
        coalesce(json_extract(OLD.data, '$.attachments_from'), json_extract(OLD.data, '$.quoted')) END) IS NOT NULL
BEGIN
    DELETE FROM forward_sources
     WHERE message_id IN (json_extract(OLD.data, '$.attachments_from'), json_extract(OLD.data, '$.quoted'))
       AND NOT EXISTS (
         SELECT 1 FROM drafts WHERE (CASE WHEN json_valid(data) THEN forward_sources.message_id IN
            (json_extract(data, '$.attachments_from'), json_extract(data, '$.quoted')) ELSE 0 END));
END;
