-- What the server allows (Outlook says both): see `set_calendar_rights`.
ALTER TABLE calendars ADD COLUMN can_edit INTEGER NOT NULL DEFAULT 1;
ALTER TABLE calendars ADD COLUMN is_default INTEGER NOT NULL DEFAULT 0;
