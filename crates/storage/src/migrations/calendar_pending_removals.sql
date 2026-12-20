ALTER TABLE calendars ADD COLUMN has_snapshot INTEGER NOT NULL DEFAULT 0;
UPDATE calendars SET has_snapshot = 1 WHERE source = 'dav' AND ctag IS NOT NULL;

CREATE TABLE calendar_pending_removals (
    calendar_id INTEGER NOT NULL REFERENCES calendars(id) ON DELETE CASCADE,
    url         TEXT NOT NULL,
    etag        TEXT NOT NULL,
    ics         TEXT NOT NULL,
    PRIMARY KEY (calendar_id, url, etag)
) WITHOUT ROWID;
