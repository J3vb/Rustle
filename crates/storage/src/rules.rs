//! Mail rules of each account (see `rustle_domain::Rule`), in the order they run.

use rusqlite::params;
use rustle_domain::{AccountId, FolderId, Rule, RuleAction, RuleField, RuleId};

use crate::{Result, Store, StoreError};

fn action_parts(action: RuleAction) -> (&'static str, Option<i64>) {
    match action {
        RuleAction::Move(f) => ("move", Some(f.0)),
        RuleAction::Trash => ("trash", None),
        RuleAction::MarkRead => ("read", None),
        RuleAction::Flag => ("flag", None),
    }
}

fn action_from(name: &str, folder: Option<i64>) -> Option<RuleAction> {
    Some(match (name, folder) {
        ("move", Some(f)) => RuleAction::Move(FolderId(f)),
        ("trash", _) => RuleAction::Trash,
        ("read", _) => RuleAction::MarkRead,
        ("flag", _) => RuleAction::Flag,
        _ => return None,
    })
}

impl Store {
    /// The account's rules, in the order they run.
    pub fn rules(&self, account: AccountId) -> Result<Vec<Rule>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, field, value, action, folder_id, enabled FROM rules
             WHERE account_id = ?1 ORDER BY position, id",
        )?;
        let rows = stmt.query_map([account.0], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<i64>>(4)?,
                r.get::<_, bool>(5)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, field, contains, action, folder, enabled) = row?;
            let field =
                RuleField::from_name(&field).ok_or(StoreError::Corrupt { column: "rules.field", value: field })?;
            let action =
                action_from(&action, folder).ok_or(StoreError::Corrupt { column: "rules.action", value: action })?;
            out.push(Rule { id: Some(RuleId(id)), account, field, contains, action, enabled });
        }
        Ok(out)
    }

    /// Store a rule: a new one goes last, a known one keeps its place. A rule that
    /// moves mail must name a folder of its own account.
    pub fn save_rule(&self, rule: &Rule) -> Result<RuleId> {
        let conn = self.conn();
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
        let (action, folder) = action_parts(rule.action);
        let contains = rule.contains.trim();
        match rule.id {
            Some(id) => {
                let changed = conn.execute(
                    "UPDATE rules SET field = ?2, value = ?3, action = ?4, folder_id = ?5, enabled = ?6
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
