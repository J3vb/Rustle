//! Mail rules of each account (see `rustle_domain::Rule`), in the order they run.

use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use rustle_domain::{
    AccountId, Folder, FolderId, MessageId, MessageSummary, NewMail, Rule, RuleAction, RuleField, RuleId,
};

use crate::{Result, SUMMARY_COLUMNS, Store, StoreError, summary_row, write_tx};

/// A changed UIDVALIDITY can mean either a rebuild or a different mailbox.
/// Preserve the rule and its old path for review until the user picks a target.
pub(crate) fn detach_moves(tx: &rusqlite::Transaction<'_>, folder: FolderId) -> Result<()> {
    tx.execute(
        "UPDATE rules SET enabled = 0, detached_path = (SELECT path FROM folders WHERE id = ?1),
                folder_id = NULL WHERE action = 'move' AND folder_id = ?1",
        [folder.0],
    )?;
    // Trash rules name a role. Both a sync and a live destination check
    // must pause them if that account's Trash mailbox changes generation.
    tx.execute(
        "UPDATE rules SET enabled = 0 WHERE action = 'trash'
         AND account_id = (SELECT account_id FROM folders WHERE id = ?1 AND role = 'trash')",
        [folder.0],
    )?;
    Ok(())
}

fn action_parts(action: RuleAction) -> Result<(&'static str, Option<i64>)> {
    Ok(match action {
        RuleAction::DetachedMove => return Err(StoreError::InvalidInput("Choose a destination folder first.")),
        RuleAction::Move(f) => ("move", Some(f.0)),
        RuleAction::Trash => ("trash", None),
        RuleAction::MarkRead => ("read", None),
        RuleAction::Flag => ("flag", None),
    })
}

fn action_from(name: &str, folder: Option<i64>) -> Option<RuleAction> {
    Some(match (name, folder) {
        ("move", Some(f)) => RuleAction::Move(FolderId(f)),
        ("move", None) => RuleAction::DetachedMove,
        ("trash", _) => RuleAction::Trash,
        ("read", _) => RuleAction::MarkRead,
        ("flag", _) => RuleAction::Flag,
        _ => return None,
    })
}

/// The watch, full sync and refresh share one engine connection. A temporary
/// claim excludes other consumers without consuming durable work on cancellation.
struct ArrivalClaims {
    store: Store,
    ids: Vec<MessageId>,
}

impl ArrivalClaims {
    fn release(&self) -> Result<()> {
        let conn = self.store.conn();
        let mut release = conn.prepare("DELETE FROM temp.running_rules WHERE message_id = ?1")?;
        for id in &self.ids {
            release.execute([id.0])?;
        }
        Ok(())
    }
}

impl Drop for ArrivalClaims {
    fn drop(&mut self) {
        if let Err(e) = self.release() {
            tracing::warn!(error = %e, "could not release rule claims");
        }
    }
}

impl Store {
    pub(crate) fn prepare_rule_claims(conn: &rusqlite::Connection) -> Result<()> {
        conn.execute_batch("CREATE TEMP TABLE IF NOT EXISTS running_rules (message_id INTEGER PRIMARY KEY)")?;
        Ok(())
    }

    /// A report can be stale by the time its rules run. Only accept pending
    /// deliveries, notices without matching rules, or explicit retries of refused moves.
    pub fn claim_rule_arrivals(
        &self,
        account: AccountId,
        arrivals: &mut Vec<NewMail>,
        retries: &[MessageId],
    ) -> Result<impl Drop + use<>> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        Self::prepare_rule_claims(&tx)?;
        let rules = Self::delivery_rules(&tx, account)?;
        let mut ids = Vec::new();
        {
            // An unqueued row can be a notice that needed no work, or an older
            // report of a rule match already handled by another consumer.
            let mut unqueued = tx.prepare(&format!(
                "SELECT {SUMMARY_COLUMNS} FROM messages WHERE id = ?1
                 AND NOT EXISTS (SELECT 1 FROM pending_inbox_arrivals WHERE message_id = ?1)"
            ))?;
            let mut claim = tx.prepare(
                "INSERT OR IGNORE INTO temp.running_rules (message_id)
                 SELECT m.id FROM messages m JOIN folders f ON m.folder_id = f.id
                 WHERE m.id = ?1 AND f.id = ?2 AND f.account_id = ?3 AND f.role = 'inbox'",
            )?;
            for n in std::mem::take(arrivals) {
                if !rules.is_empty()
                    && !retries.contains(&n.message)
                    && let Some(mail) = unqueued.query_row([n.message.0], summary_row).optional()?
                    && rules.iter().any(|rule| rule.matches(&mail))
                {
                    continue;
                }
                if claim.execute(params![n.message.0, n.folder.0, account.0])? == 1 {
                    ids.push(n.message);
                    arrivals.push(n);
                }
            }
        }
        tx.commit()?;
        Ok(ArrivalClaims { store: self.clone(), ids })
    }

    /// Acknowledge only processed deliveries and non-repeatable MOVE commands.
    pub fn finish_inbox_arrivals(&self, ids: impl IntoIterator<Item = MessageId>) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut finish = tx.prepare("DELETE FROM pending_inbox_arrivals WHERE message_id = ?1")?;
            for id in ids {
                finish.execute([id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Put deliveries back in the queue, so their rule runs again at the next look at
    /// the Inbox. A mail that is gone meanwhile is left out.
    pub fn requeue_inbox_arrivals(&self, ids: impl IntoIterator<Item = MessageId>) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut queue = tx.prepare(
                "INSERT OR IGNORE INTO pending_inbox_arrivals (message_id) SELECT id FROM messages WHERE id = ?1",
            )?;
            for id in ids {
                queue.execute([id.0])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Manual rules walk the visible mail in descending UID order. An offset would
    /// skip rows after an earlier batch moved mail out of this folder.
    pub fn rule_batch(&self, folder: &Folder, through: u32, limit: u32) -> Result<Vec<MessageSummary>> {
        let conn = self.conn();
        // UIDs from another incarnation of this Inbox cannot continue the same run.
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM folders
             WHERE id = ?1 AND account_id = ?2 AND uid_validity IS ?3 AND role = 'inbox')",
            params![folder.id.0, folder.account_id.0, folder.uid_validity],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(StoreError::NotFound("Inbox changed while applying mail rules".into()));
        }
        let mut stmt = conn.prepare(&format!(
            "SELECT {SUMMARY_COLUMNS} FROM messages
             WHERE folder_id = ?1 AND uid <= ?2
               AND id NOT IN (SELECT message_id FROM hidden_messages)
               AND NOT EXISTS (SELECT 1 FROM snoozed s WHERE s.message_id = messages.id)
             ORDER BY uid DESC LIMIT ?3"
        ))?;
        let rows = stmt.query_map(params![folder.id.0, through, limit], summary_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Decide whether to notify after rules have waited for other actions.
    pub fn visible_unread_arrival(&self, account: AccountId, mail: &rustle_domain::NewMail) -> Result<bool> {
        let conn = self.conn();
        let mut stmt = conn.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM messages m JOIN folders f ON m.folder_id = f.id
             WHERE m.id = ?1 AND f.id = ?2 AND f.account_id = ?3 AND f.role = 'inbox'
               AND (m.flags & 9) = 0
               AND NOT EXISTS (SELECT 1 FROM pending_moves WHERE message_id = m.id)
               AND NOT EXISTS (SELECT 1 FROM snoozed WHERE message_id = m.id))",
        )?;
        Ok(stmt.query_row(params![mail.message.0, mail.folder.0, account.0], |r| r.get(0))?)
    }

    /// The account's rules, in the order they run.
    pub fn rules(&self, account: AccountId) -> Result<Vec<Rule>> {
        Ok(self.rules_with_validity(account)?.into_iter().map(|(rule, _)| rule).collect())
    }

    /// Take the destination generation in the same snapshot as the rule. A sync
    /// can detach a rule while a manual batch waits for earlier flag changes.
    pub fn rules_with_validity(&self, account: AccountId) -> Result<Vec<(Rule, Option<u32>)>> {
        Self::read_rules(&self.conn(), account)
    }

    pub(crate) fn delivery_rules(conn: &rusqlite::Connection, account: AccountId) -> Result<Vec<Rule>> {
        let rules = Self::read_rules(conn, account)?;
        Ok(rules.into_iter().map(|(rule, _)| rule).filter(|r| r.enabled).collect())
    }

    fn read_rules(conn: &rusqlite::Connection, account: AccountId) -> Result<Vec<(Rule, Option<u32>)>> {
        let mut stmt = conn.prepare(
            "SELECT r.id, r.field, r.value, r.action, r.folder_id, r.enabled, f.uid_validity
             FROM rules r LEFT JOIN folders f ON r.folder_id = f.id AND r.account_id = f.account_id
             WHERE r.account_id = ?1 ORDER BY r.position, r.id",
        )?;
        let rows = stmt.query_map([account.0], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, bool>(5)?,
                r.get::<_, Option<u32>>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, field, contains, action, folder, enabled, validity) = row?;
            let field =
                RuleField::from_name(&field).ok_or(StoreError::Corrupt { column: "rules.field", value: field })?;
            let action =
                action_from(&action, folder).ok_or(StoreError::Corrupt { column: "rules.action", value: action })?;
            let enabled = enabled && action != RuleAction::DetachedMove;
            let rule = Rule { id: Some(RuleId(id)), account, field, contains, action, enabled };
            out.push((rule, validity));
        }
        Ok(out)
    }

    /// A rule can see a replacement before the next full sync. Only pause the
    /// rules if the cached destination is still the one that was checked.
    pub fn pause_moves_to(&self, dest: &Folder) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1 AND account_id = ?2 AND path = ?3
             AND uid_validity = ?4 AND NOT EXISTS (SELECT 1 FROM pending_folder_renames WHERE folder_id = ?1))",
            params![dest.id.0, dest.account_id.0, dest.path, dest.uid_validity],
            |r| r.get::<_, bool>(0),
        )? {
            detach_moves(&tx, dest.id)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Previous paths are display hints only. New servers may use identical names for unrelated folders.
    pub fn detached_move_paths(&self, account: AccountId) -> Result<HashMap<RuleId, String>> {
        let conn = self.conn();
        let mut stmt =
            conn.prepare("SELECT id, detached_path FROM rules WHERE account_id = ?1 AND detached_path IS NOT NULL")?;
        let rows = stmt.query_map([account.0], |r| Ok((RuleId(r.get(0)?), r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Store a rule: a new one goes last, a known one keeps its place. A rule that
    /// moves mail must name a folder of its own account.
    pub fn save_rule(&self, rule: &Rule) -> Result<RuleId> {
        Self::write_rule(&self.conn(), rule)
    }

    /// Compare the folder shown in the editor and the rule state it opened
    /// under the same writer lock that saves the change.
    pub fn save_rule_as_shown(
        &self,
        rule: &Rule,
        destination: Option<(FolderId, Option<u32>)>,
        original: Option<&Rule>,
    ) -> Result<RuleId> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        let current_destination = match (rule.action, destination) {
            (RuleAction::Move(id), Some((folder, validity))) if id == folder => tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1 AND account_id = ?2
                 AND selectable AND uid_validity IS ?3)",
                params![folder.0, rule.account.0, validity],
                |r| r.get::<_, bool>(0),
            )?,
            (RuleAction::Move(_), _) => false,
            (RuleAction::Trash, Some((folder, validity))) => tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM folders WHERE id = ?1 AND account_id = ?2
                 AND role = 'trash' AND selectable AND uid_validity IS ?3)",
                params![folder.0, rule.account.0, validity],
                |r| r.get::<_, bool>(0),
            )?,
            (RuleAction::Trash, None) => tx.query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM folders WHERE account_id = ?1 AND role = 'trash' AND selectable)",
                [rule.account.0],
                |r| r.get::<_, bool>(0),
            )?,
            _ => true,
        };
        if !current_destination {
            return Err(StoreError::InvalidInput("Destination changed. Reopen Mail rules and choose a folder."));
        }
        let was_detached = original.is_some_and(|r| r.action == RuleAction::DetachedMove);
        let was_trash_enabled = original.filter(|r| r.action == RuleAction::Trash).map(|r| r.enabled);
        if let Some(id) = rule.id
            && !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM rules WHERE id = ?1 AND account_id = ?2
                 AND (action = 'move' AND folder_id IS NULL) = ?3
                 AND (?4 IS NULL OR (action = 'trash' AND enabled = ?4)))",
                params![id.0, rule.account.0, was_detached, was_trash_enabled],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(StoreError::InvalidInput("Rule changed. Reopen Mail rules and review the destination."));
        }
        let id = Self::write_rule(&tx, rule)?;
        tx.commit()?;
        Ok(id)
    }

    fn write_rule(conn: &rusqlite::Connection, rule: &Rule) -> Result<RuleId> {
        if let RuleAction::Move(folder) = rule.action {
            let owner: Option<i64> = rusqlite::OptionalExtension::optional(conn.query_row(
                "SELECT account_id FROM folders WHERE id = ?1",
                [folder.0],
                |r| r.get(0),
            ))?;
            if owner != Some(rule.account.0) {
                return Err(StoreError::NotFound("that folder in this account".into()));
            }
        }
        let (action, folder) = action_parts(rule.action)?;
        let contains = rule.contains.trim();
        match rule.id {
            Some(id) => {
                let changed = conn.execute(
                    "UPDATE rules SET field = ?2, value = ?3, action = ?4, folder_id = ?5, enabled = ?6,
                                      detached_path = NULL
                     WHERE id = ?1 AND account_id = ?7",
                    params![id.0, rule.field.name(), contains, action, folder, rule.enabled, rule.account.0],
                )?;
                if changed == 0 {
                    return Err(StoreError::NotFound(format!("rule {}", id.0)));
                }
                Ok(id)
            }
            None => {
                conn.execute(
                    "INSERT INTO rules (account_id, field, value, action, folder_id, enabled, position)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                             (SELECT coalesce(max(position), 0) + 1 FROM rules WHERE account_id = ?1))",
                    params![rule.account.0, rule.field.name(), contains, action, folder, rule.enabled],
                )?;
                Ok(RuleId(conn.last_insert_rowid()))
            }
        }
    }

    pub fn delete_rule(&self, id: RuleId) -> Result<()> {
        self.conn().execute("DELETE FROM rules WHERE id = ?1", [id.0])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use rustle_domain::{Rule, RuleAction, RuleField};

    #[test]
    fn a_manual_rule_batch_stops_if_the_inbox_was_renumbered() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(rustle_domain::FolderRole::Inbox)).unwrap();
        store.set_uid_validity(inbox, 1).unwrap();
        let folder = store.folder(inbox).unwrap();
        assert!(store.rule_batch(&folder, u32::MAX, 10).unwrap().is_empty());
        store.set_uid_validity(inbox, 2).unwrap();
        assert!(store.rule_batch(&folder, u32::MAX, 10).is_err());
    }

    #[test]
    fn rules_keep_their_order_change_in_place_and_go_with_their_folder() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        let news = store.upsert_folder(acc, "News", Some("/"), None).unwrap();
        let rule = |field, contains: &str, action| Rule {
            id: None,
            account: acc,
            field,
            contains: contains.into(),
            action,
            enabled: true,
        };
        let a = store.save_rule(&rule(RuleField::From, " shop.example ", RuleAction::Move(news))).unwrap();
        let b = store.save_rule(&rule(RuleField::Subject, "invoice", RuleAction::Flag)).unwrap();
        let rules = store.rules(acc).unwrap();
        assert_eq!(rules.iter().map(|r| r.id).collect::<Vec<_>>(), [Some(a), Some(b)]);
        assert_eq!(rules[0].contains, "shop.example", "trimmed");

        let changed = Rule { id: Some(a), enabled: false, action: RuleAction::Trash, ..rules[0].clone() };
        store.save_rule(&changed).unwrap();
        let rules = store.rules(acc).unwrap();
        assert_eq!(rules[0], changed, "changed where it stood");

        store.save_rule(&Rule { id: Some(a), action: RuleAction::Move(news), ..changed }).unwrap();
        store.remove_folder(news).unwrap();
        assert_eq!(store.rules(acc).unwrap().iter().map(|r| r.id).collect::<Vec<_>>(), [Some(b)]);
        store.delete_rule(b).unwrap();
        assert!(store.rules(acc).unwrap().is_empty());
    }

    #[test]
    fn a_folder_that_is_gone_from_the_server_leaves_its_move_rules_switched_off() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.com")).unwrap();
        let work = store.upsert_folder(account, "Work", Some("/"), None).unwrap();
        let rule = Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        };
        store.save_rule(&rule).unwrap();
        // The answer to a rename got lost: the next listing only has the new name.
        let account_now = store.get_account(account).unwrap();
        store.apply_folder_listing(&account_now, [("Projects", Some("/"), None, true)].into_iter()).unwrap();
        let rules = store.rules(account).unwrap();
        assert_eq!(rules.len(), 1, "the rule is kept");
        assert!(!rules[0].enabled);
        assert_eq!(rules[0].action, RuleAction::DetachedMove);
    }

    #[test]
    fn only_a_reviewed_destination_can_reattach_a_move_after_sync() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.com")).unwrap();
        let work = store.upsert_folder(account, "Work", Some("/"), None).unwrap();
        store.set_uid_validity(work, 7).unwrap();
        let mut rule = Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        };
        let id = store.save_rule_as_shown(&rule, Some((work, Some(7))), None).unwrap();
        rule.id = Some(id);
        let original = rule.clone();
        rule.contains = "new plan".into();
        store.pause_moves_to(&store.folder(work).unwrap()).unwrap();
        assert!(store.save_rule_as_shown(&rule, Some((work, Some(7))), Some(&original)).is_err());
        store.set_uid_validity(work, 8).unwrap();
        let paused = &store.rules(account).unwrap()[0];
        assert!(store.save_rule_as_shown(&rule, Some((work, Some(7))), Some(paused)).is_err());
        assert!(!paused.enabled);
        assert_eq!(paused.action, RuleAction::DetachedMove);
        assert_eq!(paused.contains, "plan");
        assert_eq!(store.detached_move_paths(account).unwrap()[&id], "Work");
        assert_eq!(store.save_rule_as_shown(&rule, Some((work, Some(8))), Some(paused)).unwrap(), id);
        assert_eq!(store.rules(account).unwrap(), [rule]);
    }

    #[test]
    fn only_a_reviewed_trash_rule_can_be_reenabled_after_renumbering() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.com")).unwrap();
        let trash = store.upsert_folder(account, "Trash", Some("/"), Some(rustle_domain::FolderRole::Trash)).unwrap();
        store.set_uid_validity(trash, 7).unwrap();
        let mut rule = Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "offer".into(),
            action: RuleAction::Trash,
            enabled: true,
        };
        let id = store.save_rule_as_shown(&rule, Some((trash, Some(7))), None).unwrap();
        rule.id = Some(id);
        store.pause_moves_to(&store.folder(trash).unwrap()).unwrap();
        assert!(store.save_rule_as_shown(&rule, Some((trash, Some(7))), Some(&rule)).is_err());
        store.set_uid_validity(trash, 8).unwrap();
        assert!(store.save_rule_as_shown(&rule, Some((trash, Some(7))), Some(&rule)).is_err());
        let paused = &store.rules(account).unwrap()[0];
        assert!(!paused.enabled);
        assert_eq!(store.save_rule_as_shown(&rule, Some((trash, Some(8))), Some(paused)).unwrap(), id);
        assert_eq!(store.rules(account).unwrap(), [rule]);
    }

    #[test]
    fn a_rule_cannot_move_mail_to_another_accounts_folder() {
        let store = Store::open_in_memory().unwrap();
        let mine = store.insert_account(&sample_config("me@example.com")).unwrap();
        let other = store.insert_account(&sample_config("other@example.com")).unwrap();
        let theirs = store.upsert_folder(other, "News", Some("/"), None).unwrap();
        let rule = Rule {
            id: None,
            account: mine,
            field: RuleField::From,
            contains: "x".into(),
            action: RuleAction::Move(theirs),
            enabled: true,
        };
        assert!(store.save_rule(&rule).is_err());
        assert!(store.rules(mine).unwrap().is_empty());
    }
}
