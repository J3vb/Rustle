-- A web calendar that stops downloading is told after some days: keep when it last
-- downloaded and how often it failed since. `ctag` keeps the time of the last try.
ALTER TABLE calendars ADD COLUMN web_ok_at INTEGER;
ALTER TABLE calendars ADD COLUMN web_failures INTEGER NOT NULL DEFAULT 0;
-- Which try was the last good one is not known for a calendar added before: take the last.
UPDATE calendars SET web_ok_at = CAST(ctag AS INTEGER) WHERE source = 'web' AND ctag IS NOT NULL;
