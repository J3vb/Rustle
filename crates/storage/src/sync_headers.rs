//! Store a batch of IMAP headers and its high-water mark together.

mod recovery;
mod returns;

pub(crate) use recovery::supersede_snooze;

use rusqlite::{OptionalExtension, params};
use rustle_domain::{Account, AccountId, Folder, FolderId, FolderRole, MessageHeaders, MessageId};

use crate::contacts::{Scores, score_key};
use crate::{LOCAL_FLAGS_WIN, Result, Store, StoreError, threads, write_tx};

/// Check under the same writer lock as any change that could erase the recovery marker.
pub(crate) fn recovering_folder(tx: &rusqlite::Transaction<'_>, account: AccountId) -> Result<bool> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pending_folder_renames p
         JOIN folders f ON f.id = p.folder_id WHERE f.account_id = ?1 AND NOT p.retry_later)",
        [account.0],
        |r| r.get(0),
    )?)
}

/// During a network operation the mail is hidden, but its original row, body,
/// and references remain available until the server confirms the change.
struct PendingMove {
    store: Store,
    ids: Vec<i64>,
}

impl PendingMove {
    fn release(&self) -> Result<()> {
        let mut conn = self.store.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut clear = tx.prepare("DELETE FROM pending_moves WHERE message_id = ?1")?;
            for id in &self.ids {
                clear.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

impl Drop for PendingMove {
    fn drop(&mut self) {
        if let Err(e) = self.release() {
            tracing::warn!(error = %e, "could not clear the markers for a move");
        }
    }
}

// Hold the writer lock between checking the mailbox and mutating its cache.
fn check_folder(tx: &rusqlite::Transaction<'_>, f: &Folder, validity: Option<u32>) -> Result<()> {
    if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM folders
         WHERE id = ?1 AND account_id = ?2 AND path = ?3 AND (?4 IS NULL OR uid_validity = ?4))",
        params![f.id.0, f.account_id.0, f.path, validity],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(StoreError::NotFound("folder changed during sync".into()));
    }
    Ok(())
}

impl Store {
    /// Record the server's UIDVALIDITY. If it changed, every cached UID is
    /// meaningless, so the folder's messages are dropped. Returns true if they were.
    #[tracing::instrument(skip(self))]
    pub fn set_uid_validity(&self, folder: FolderId, uid_validity: u32) -> Result<bool> {
        self.record_validity(folder, None, uid_validity)
    }

    /// Reject a late EXAMINE for a path that no longer names this local folder.
    pub fn set_sync_validity(&self, expected: &Folder, uid_validity: u32) -> Result<bool> {
        self.record_validity(expected.id, Some(expected), uid_validity)
    }

    fn record_validity(&self, folder: FolderId, expected: Option<&Folder>, uid_validity: u32) -> Result<bool> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if let Some(f) = expected {
            check_folder(&tx, f, None)?;
        }
        // A targeted refresh can bypass LIST. A reused name must not reset
        // the cached mailbox before its temporary name has been checked.
        let (old, pending): (Option<i64>, bool) = tx.query_row(
            "SELECT uid_validity, EXISTS(SELECT 1 FROM pending_folder_renames WHERE folder_id = ?1)
             FROM folders WHERE id = ?1",
            [folder.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if pending {
            return Err(StoreError::InvalidInput("Folder recovery pending. Sync and try again."));
        }
        let reset = matches!(old, Some(v) if v as u32 != uid_validity);
        if reset {
            crate::rules::detach_moves(&tx, folder)?;
            recovery::preserve(&tx, folder)?;
            let n = tx.execute("DELETE FROM messages WHERE folder_id = ?1", [folder.0])?;
            tx.execute(
                "UPDATE folders SET uid_validity = ?2, highest_seen_uid = NULL, last_synced = NULL,
                    sync_mark = NULL, older_on_server = 0 WHERE id = ?1",
                params![folder.0, uid_validity as i64],
            )?;
            tracing::info!(old = ?old, new = uid_validity, dropped = n, "UIDVALIDITY changed, folder cache reset");
        } else {
            tx.execute("UPDATE folders SET uid_validity = ?2 WHERE id = ?1", params![folder.0, uid_validity as i64])?;
        }
        tx.commit()?;
        Ok(reset)
    }

    pub fn delete_uids(&self, folder: FolderId, uids: &[u32]) -> Result<usize> {
        self.remove_uids(folder, None, uids)
    }

    /// A UID list is authoritative only for the mailbox and generation we examined.
    pub fn delete_sync_uids(&self, expected: &Folder, validity: u32, uids: &[u32]) -> Result<usize> {
        self.remove_uids(expected.id, Some((expected, validity)), uids)
    }

    fn remove_uids(&self, folder: FolderId, expected: Option<(&Folder, u32)>, uids: &[u32]) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if let Some((f, validity)) = expected {
            check_folder(&tx, f, Some(validity))?;
        }
        let mut n = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            for uid in uids {
                n += stmt.execute(params![folder.0, *uid as i64])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// The engine calls this once on startup, in case the previous run ended mid-move.
    pub fn clear_pending_moves(&self) -> Result<()> {
        self.conn().execute("DELETE FROM pending_moves", [])?;
        Ok(())
    }

    /// Hide only the selected UIDs in this generation, and say which ones were hidden
    /// here. A mail that is gone, or that another move or delete already holds, is
    /// left out: it belongs to that one. Dropping the guard restores the rows hidden
    /// here that are still present, also on cancellation or after a failed first batch.
    pub fn hide_for_move(
        &self,
        folder: FolderId,
        validity: Option<u32>,
        uids: &[u32],
    ) -> Result<(impl Drop + use<>, Vec<u32>)> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let (mut ids, mut hidden) = (Vec::with_capacity(uids.len()), Vec::with_capacity(uids.len()));
        {
            let mut hide = tx.prepare(
                "INSERT OR IGNORE INTO pending_moves (message_id)
                 SELECT m.id FROM messages m JOIN folders f ON m.folder_id = f.id
                 WHERE f.id = ?1 AND m.uid = ?2 AND f.uid_validity IS ?3 RETURNING message_id",
            )?;
            for &uid in uids {
                if let Some(id) = hide.query_row(params![folder.0, uid, validity], |r| r.get(0)).optional()? {
                    ids.push(id);
                    hidden.push(uid);
                }
            }
        }
        tx.commit()?;
        Ok((PendingMove { store: self.clone(), ids }, hidden))
    }

    /// A manual rule batch can wait behind other actions. Claim just the mail still
    /// available in this Inbox, checking and hiding it under the same writer lock.
    pub fn claim_rule_moves(
        &self,
        folder: &Folder,
        ids: &[MessageId],
    ) -> Result<(impl Drop + use<>, Vec<(u32, MessageId)>)> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let mut messages = Vec::with_capacity(ids.len());
        {
            let mut available = tx.prepare(
                "SELECT m.uid FROM messages m JOIN folders f ON m.folder_id = f.id
                 WHERE m.id = ?1 AND f.id = ?2 AND f.uid_validity IS ?3 AND f.role = 'inbox'
                   AND NOT EXISTS (SELECT 1 FROM pending_moves WHERE message_id = m.id)
                   AND NOT EXISTS (SELECT 1 FROM snoozed WHERE message_id = m.id)",
            )?;
            let mut hide = tx.prepare("INSERT INTO pending_moves (message_id) VALUES (?1)")?;
            for &id in ids {
                let args = params![id.0, folder.id.0, folder.uid_validity];
                if let Some(uid) = available.query_row(args, |r| r.get::<_, u32>(0)).optional()? {
                    hide.execute([id.0])?;
                    messages.push((uid, id));
                }
            }
        }
        tx.commit()?;
        messages.sort_unstable_by_key(|m| m.0);
        let ids = messages.iter().map(|(_, id)| id.0).collect();
        Ok((PendingMove { store: self.clone(), ids }, messages))
    }

    /// Used when reconciling the undo timer with rows already excluded from folder counts.
    pub fn visible_mail_ids(&self, folder: FolderId) -> Result<Vec<(u32, MessageId)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT uid, id FROM messages WHERE folder_id = ?1 AND id NOT IN (SELECT message_id FROM hidden_messages)",
        )?;
        let rows = stmt.query_map([folder.0], |r| Ok((r.get(0)?, MessageId(r.get(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Record the exact temporary name before sending RENAME. The marker belongs
    /// to this path and generation only, and is dropped if either changes.
    pub fn begin_folder_rename(&self, source: &Folder, temporary: &str) -> Result<()> {
        self.begin_folder_rename_with_subscription(source, temporary, None)
    }

    /// Keep a known subscription (including an explicit no) with the recovery marker.
    pub fn begin_folder_rename_with_subscription(
        &self,
        source: &Folder,
        temporary: &str,
        subscribed: Option<bool>,
    ) -> Result<()> {
        let added = self.conn().execute(
            "INSERT INTO pending_folder_renames (folder_id, temporary, subscribed)
             SELECT id, ?1, ?6 FROM folders WHERE id = ?2 AND account_id = ?3 AND path = ?4
               AND uid_validity = ?5 AND selectable AND role IS NULL
             ON CONFLICT(folder_id) DO NOTHING",
            params![temporary, source.id.0, source.account_id.0, source.path, source.uid_validity, subscribed],
        )?;
        if added == 0 {
            return Err(StoreError::InvalidInput("Folder changed or awaiting recovery. Sync and try again."));
        }
        Ok(())
    }

    /// NULL means the initial LSUB failed or the job predates the subscription column.
    pub fn rename_subscription(&self, id: FolderId, temporary: &str) -> Result<Option<bool>> {
        Ok(self.conn().query_row(
            "SELECT subscribed FROM pending_folder_renames WHERE folder_id = ?1 AND temporary = ?2",
            params![id.0, temporary],
            |r| r.get(0),
        )?)
    }

    pub fn pending_folder_renames(&self, account: AccountId) -> Result<Vec<(FolderId, String)>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT f.id, p.temporary FROM pending_folder_renames p
             JOIN folders f ON f.id = p.folder_id WHERE f.account_id = ?1",
        )?;
        let rows = stmt.query_map([account.0], |r| Ok((FolderId(r.get(0)?), r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// A refusal to inspect a mailbox is safe to retry later. Reclaim the
    /// marker before sending a restoring RENAME, in case the server changed.
    pub fn set_rename_deferred(&self, id: FolderId, temporary: &str, defer: bool) -> Result<()> {
        let changed = self.conn().execute(
            "UPDATE pending_folder_renames SET retry_later = ?3 WHERE folder_id = ?1 AND temporary = ?2",
            params![id.0, temporary, defer],
        )?;
        if changed == 0 {
            return Err(StoreError::InvalidInput("Folder recovery changed. Sync and try again."));
        }
        Ok(())
    }

    /// A refused DELETE was rolled back with two complete COPYUID receipts.
    /// Keep each cached row and its local actions. Never infer an identity from
    /// Message-ID, message order, or the UIDs assigned to nearby deliveries.
    pub fn restore_folder_uids(
        &self,
        source: &Folder,
        temporary: &str,
        trash: &Folder,
        restored: &[(u32, u32)],
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        check_folder(&tx, source, source.uid_validity)?;
        check_folder(&tx, trash, trash.uid_validity)?;
        if source.account_id != trash.account_id
            || source.id == trash.id
            || source.uid_validity.unwrap_or(0) == 0
            || trash.uid_validity.unwrap_or(0) == 0
            || !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pending_folder_renames p JOIN folders f ON f.id = p.folder_id
                 JOIN folders t ON t.id = ?3 AND t.role = 'trash' AND t.selectable
                 WHERE p.folder_id = ?1 AND p.temporary = ?2 AND NOT p.retry_later
                   AND f.role IS NULL AND f.selectable)",
                params![source.id.0, temporary, trash.id.0],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(StoreError::InvalidInput("Folder recovery changed. Sync and try again."));
        }
        let highest: u32 = tx.query_row(
            "SELECT max(coalesce(highest_seen_uid, 0), coalesce((SELECT max(uid) FROM messages
             WHERE folder_id = ?1), 0)) FROM folders WHERE id = ?1",
            [source.id.0],
            |r| r.get(0),
        )?;
        let floor = restored.iter().map(|&(old, _)| old).max().unwrap_or(0).max(highest);
        let mut originals = std::collections::HashSet::new();
        let mut returned = std::collections::HashSet::new();
        let mut newest = highest;
        {
            let mut update = tx.prepare("UPDATE messages SET uid = ?3 WHERE folder_id = ?1 AND uid = ?2")?;
            for &(old, new) in restored {
                if old == 0 || new <= floor || !originals.insert(old) || !returned.insert(new) {
                    return Err(StoreError::InvalidInput("Inconsistent COPYUID while restoring the folder."));
                }
                // Messages outside the local window have no cached row to update.
                if update.execute(params![source.id.0, old, new])? != 0 {
                    newest = newest.max(new);
                }
            }
        }
        if newest > highest {
            tx.execute(
                "UPDATE folders SET highest_seen_uid = ?2, sync_mark = NULL WHERE id = ?1",
                params![source.id.0, newest],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// If another mailbox now owns the original name, follow the verified
    /// mailbox locally. Changing its path also clears the marker via trigger.
    pub fn finish_folder_rename(&self, id: FolderId, temporary: &str, keep_temporary: bool) -> Result<()> {
        let sql = if keep_temporary {
            "UPDATE folders SET path = ?2 WHERE id = ?1 AND EXISTS
             (SELECT 1 FROM pending_folder_renames WHERE folder_id = ?1 AND temporary = ?2)"
        } else {
            "DELETE FROM pending_folder_renames WHERE folder_id = ?1 AND temporary = ?2"
        };
        self.conn().execute(sql, params![id.0, temporary])?;
        Ok(())
    }

    /// Neither name still identifies this mailbox. Retire its id before LIST
    /// can assign it to a replacement. Preserve the rules for the user to edit.
    pub fn retire_folder_rename(&self, id: FolderId, temporary: &str) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let removed = tx.execute(
            "DELETE FROM pending_folder_renames WHERE folder_id = ?1 AND temporary = ?2",
            params![id.0, temporary],
        )?;
        if removed == 0 {
            return Err(StoreError::InvalidInput("Folder recovery changed. Sync and try again."));
        }
        crate::rules::detach_moves(&tx, id)?;
        tx.execute("DELETE FROM folders WHERE id = ?1", [id.0])?;
        tx.commit()?;
        Ok(())
    }

    /// Reject LIST responses from an old host under the same lock as the cache update.
    pub fn apply_folder_listing<'a>(
        &self,
        account: &Account,
        folders: impl Iterator<Item = (&'a str, Option<&'a str>, Option<FolderRole>, bool)>,
    ) -> Result<usize> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let imap = &account.config.imap;
        let id = account.id.0;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM accounts
             WHERE id = ?1 AND imap_host = ?2 AND imap_port = ?3 AND imap_security = ?4)",
            params![id, imap.host, imap.port, imap.security.as_str()],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(StoreError::NotFound("incoming server changed during sync".into()));
        }
        // A different session may still be between RENAME and DELETE. Applying
        // LIST at that point would discard the original id and its rules.
        if recovering_folder(&tx, account.id)? {
            return Ok(0);
        }
        // A refused EXAMINE proves nothing about either name. Keep the
        // original row and its rules even if someone reused the old name.
        let mut reserved = std::collections::HashSet::new();
        let mut pending = tx.prepare(
            "SELECT f.path, p.temporary FROM pending_folder_renames p
             JOIN folders f ON f.id = p.folder_id WHERE f.account_id = ?1",
        )?;
        for pair in pending.query_map([id], |r| Ok([r.get::<_, String>(0)?, r.get::<_, String>(1)?]))? {
            reserved.extend(pair?);
        }
        drop(pending);
        let mut old = tx
            .prepare("SELECT path, id FROM folders WHERE account_id = ?1")?
            .query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;
        for path in &reserved {
            old.remove(path);
        }
        for (path, delimiter, role, selectable) in folders {
            if reserved.contains(path) {
                continue;
            }
            old.remove(path);
            tx.execute(
                "INSERT INTO folders (id, account_id, path, delimiter, role, selectable)
                 VALUES ((SELECT max(coalesce((SELECT max(id) FROM folders), 0), last) + 1
                     FROM id_floors WHERE name = 'folders'), ?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT (account_id, path) DO UPDATE SET delimiter = excluded.delimiter,
                     role = excluded.role, selectable = excluded.selectable",
                params![id, path, delimiter, role.map(|r| r.as_str()), selectable],
            )?;
        }
        for folder in old.values() {
            // Renamed or removed somewhere else (or our rename's answer was lost): the rules
            // that move mail there are kept, switched off, for the user to point again.
            crate::rules::detach_moves(&tx, FolderId(*folder))?;
            tx.execute("DELETE FROM folders WHERE id = ?1", [folder])?;
        }
        tx.commit()?;
        Ok(old.len())
    }

    /// A server acknowledgement can arrive after UIDVALIDITY changed locally.
    pub fn remove_moved_uids(&self, folder: FolderId, validity: Option<u32>, uids: &[u32]) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut stmt = tx.prepare(
                "DELETE FROM messages WHERE folder_id = ?1 AND uid = ?2
                 AND EXISTS(SELECT 1 FROM folders WHERE id = ?1 AND uid_validity IS ?3)",
            )?;
            for uid in uids {
                stmt.execute(params![folder.0, uid, validity])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// This survives moving away the newest message, or even the entire cached window.
    pub fn highest_seen_uid(&self, folder: FolderId) -> Result<Option<u32>> {
        Ok(self.conn().query_row("SELECT highest_seen_uid FROM folders WHERE id = ?1", [folder.0], |r| r.get(0))?)
    }

    /// The folder must still belong to the same account and mailbox when this batch commits.
    /// Returned Inbox messages are stored but excluded from the new arrivals.
    pub fn save_sync_headers(
        &self,
        expected: &Folder,
        validity: u32,
        msgs: &[MessageHeaders],
    ) -> Result<Vec<(u32, MessageId)>> {
        self.write_headers(expected.id, Some((expected, validity)), msgs, u32::MAX)
    }

    /// Save a normal sync's headers and queue deliveries in the same transaction.
    /// The caller sets the boundary above all UIDs for a first sync or a rebuild.
    pub fn save_sync_batch(
        &self,
        expected: &Folder,
        validity: u32,
        msgs: &[MessageHeaders],
        newest_before: u32,
    ) -> Result<()> {
        self.write_headers(expected.id, Some((expected, validity)), msgs, newest_before)?;
        Ok(())
    }

    /// A report consumes ordinary notices. Only deliveries matching a rule
    /// need to stay queued until processing, even across a restart.
    pub fn take_inbox_arrivals(&self, inboxes: &[FolderId]) -> Result<Vec<rustle_domain::MessageSummary>> {
        let mut mail = Vec::new();
        let pending = "SELECT EXISTS(SELECT 1 FROM pending_inbox_arrivals)";
        if inboxes.is_empty() || !self.conn().query_row(pending, [], |row| row.get::<_, bool>(0))? {
            return Ok(mail);
        }
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            Self::prepare_rule_claims(&tx)?;
            let mut pending = tx.prepare(
                "SELECT p.message_id FROM pending_inbox_arrivals p
                 JOIN messages m ON m.id = p.message_id WHERE m.folder_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM temp.running_rules WHERE message_id = p.message_id)
                 ORDER BY p.message_id",
            )?;
            let mut owner = tx.prepare("SELECT account_id FROM folders WHERE id = ?1")?;
            let mut finish = tx.prepare("DELETE FROM pending_inbox_arrivals WHERE message_id = ?1")?;
            let mut find = tx.prepare(&format!(
                "SELECT {} FROM messages WHERE id = ?1 AND (flags & 8) = 0
                 AND folder_id IN (SELECT id FROM folders WHERE role = 'inbox')
                 AND id NOT IN (SELECT message_id FROM hidden_messages)
                 AND id NOT IN (SELECT message_id FROM snoozed)",
                crate::SUMMARY_COLUMNS
            ))?;
            for folder in inboxes {
                let Some(account) = owner.query_row([folder.0], |r| r.get(0).map(AccountId)).optional()? else {
                    continue;
                };
                let rules = Self::delivery_rules(&tx, account)?;
                let rows = pending.query_map([folder.0], |row| row.get::<_, i64>(0))?;
                for id in rows.collect::<rusqlite::Result<Vec<_>>>()? {
                    if let Some(summary) = find.query_row([id], crate::summary_row).optional()? {
                        let matched = rules.iter().any(|rule| rule.matches(&summary));
                        mail.push(summary);
                        if matched {
                            continue;
                        }
                    }
                    finish.execute([id])?;
                }
            }
        }
        tx.commit()?;
        Ok(mail)
    }

    /// Insert or update message headers in one transaction.
    /// Returns the messages that were not in the folder before, as (UID, id).
    pub fn upsert_messages(&self, folder: FolderId, msgs: &[MessageHeaders]) -> Result<Vec<(u32, MessageId)>> {
        self.write_headers(folder, None, msgs, u32::MAX)
    }

    fn write_headers(
        &self,
        folder: FolderId,
        expected: Option<(&Folder, u32)>,
        msgs: &[MessageHeaders],
        newest_before: u32,
    ) -> Result<Vec<(u32, MessageId)>> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if let Some((f, validity)) = expected {
            check_folder(&tx, f, Some(validity))?;
        }
        let mut added = Vec::new();
        {
            let (account, sent): (i64, bool) = tx
                .query_row("SELECT account_id, role IS 'sent' FROM folders WHERE id = ?1", [folder.0], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
                .ok_or_else(|| StoreError::NotFound(folder.to_string()))?;
            let mut scores = Scores::new(&tx)?;
            let mut known = tx.prepare("SELECT 1 FROM messages WHERE folder_id = ?1 AND uid = ?2")?;
            let mut stmt = tx.prepare(
                // Never the id of a deleted mail (migration 34).
                "INSERT INTO messages (id, folder_id, uid, subject, from_name, from_email, to_json, date, flags, size,
                    message_id_header, has_attachments, cc_json)
                 VALUES ((SELECT max(coalesce((SELECT max(id) FROM messages), 0), last) + 1 FROM id_floors WHERE name = 'messages'),
                    ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?13)
                 ON CONFLICT (folder_id, uid) DO UPDATE SET
                    subject = excluded.subject, from_name = excluded.from_name,
                    from_email = excluded.from_email, to_json = excluded.to_json,
                    cc_json = excluded.cc_json, date = excluded.date,
                    flags = CASE
                        WHEN messages.flags_changed_at > unixepoch() - ?12 THEN messages.flags
                        WHEN messages.id IN (SELECT message_id FROM pending_wakes) THEN excluded.flags & ~1
                        ELSE excluded.flags END,
                    size = excluded.size,
                    message_id_header = excluded.message_id_header,
                    -- Once the message was downloaded the mark is exact; headers are only a guess.
                    has_attachments = CASE
                        WHEN EXISTS (SELECT 1 FROM message_bodies b WHERE b.message_id = messages.id)
                        THEN messages.has_attachments ELSE excluded.has_attachments END",
            )?;
            for m in msgs {
                let is_new = !known.exists(params![folder.0, m.uid as i64])?;
                let to_json = serde_json::to_string(&m.to).unwrap_or_else(|_| "[]".into());
                stmt.execute(params![
                    folder.0,
                    m.uid as i64,
                    m.subject,
                    m.from.as_ref().and_then(|a| a.name.clone()),
                    m.from.as_ref().map(|a| a.email.clone()),
                    to_json,
                    m.date,
                    m.flags.to_bits(),
                    m.size as i64,
                    m.message_id_header,
                    m.has_attachments,
                    LOCAL_FLAGS_WIN,
                    serde_json::to_string(&m.cc).unwrap_or_else(|_| "[]".into()),
                ])?;
                if is_new {
                    let row = tx.last_insert_rowid();
                    added.push((m.uid, MessageId(row)));
                    threads::join_thread(&tx, account, row, &m.subject, m.message_id_header.as_deref(), &m.references)?;
                    let key = score_key(
                        m.message_id_header.as_deref(),
                        &m.subject,
                        m.from.as_ref(),
                        &to_json,
                        m.date,
                        m.size as i64,
                    );
                    scores.count(account, &key, sent, m.from.as_ref(), &m.to)?;
                }
            }
        }
        // Also after a move here or a folder read again: tags the server cannot keep.
        crate::kept_tags::give_back(&tx, folder)?;
        if let Some(last) = msgs.iter().map(|m| m.uid).max() {
            if expected.is_some_and(|(f, _)| f.role == Some(FolderRole::Inbox)) {
                returns::exclude(&tx, folder, last, msgs, &mut added)?;
                if last > newest_before {
                    let mut queue = tx.prepare("INSERT INTO pending_inbox_arrivals (message_id) VALUES (?1)")?;
                    for &(uid, id) in &added {
                        if uid > newest_before {
                            queue.execute([id.0])?;
                        }
                    }
                    returns::protect_rule_moved(&tx, folder, msgs, &added)?;
                }
            }
            tx.execute(
                "UPDATE folders SET highest_seen_uid = max(coalesce(highest_seen_uid, 0), ?2) WHERE id = ?1",
                params![folder.0, last],
            )?;
        }
        tx.commit()?;
        Ok(added)
    }
}
