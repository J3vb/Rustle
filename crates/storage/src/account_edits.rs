//! Adding accounts and changing their names, servers and send-as addresses.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountConfig, AccountId, Address, ServerConfig};
use tracing::info;

use crate::{Result, Store, StoreError};

impl Store {
    /// Insert once and save the credential before another reader can see the new account.
    /// The callback must not re-enter this store. It returns an undo operation for a failed commit.
    pub fn insert_account_once_with<E, Undo>(
        &self,
        cfg: &AccountConfig,
        save: impl FnOnce(AccountId) -> std::result::Result<Undo, E>,
    ) -> std::result::Result<Option<AccountId>, E>
    where
        E: From<StoreError>,
        Undo: FnOnce() -> std::result::Result<(), E>,
    {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        let wanted = cfg.email.trim().to_lowercase();
        {
            let mut stmt = tx.prepare("SELECT email FROM accounts").map_err(StoreError::from)?;
            for row in stmt.query_map([], |row| row.get::<_, String>(0)).map_err(StoreError::from)? {
                if row.map_err(StoreError::from)?.trim().to_lowercase() == wanted {
                    return Ok(None);
                }
            }
        }
        let id = Self::insert_account_on(&tx, cfg)?;
        let undo = save(id)?;
        if let Err(error) = tx.commit() {
            tracing::warn!(%id, "account commit failed, restoring the previous credential");
            undo()?;
            return Err(StoreError::from(error).into());
        }
        Ok(Some(id))
    }

    /// The name put in front of the address in mail from this account.
    pub fn set_display_name(&self, id: AccountId, name: &str) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE accounts SET display_name = coalesce(nullif(?2, ''), email) WHERE id = ?1",
            params![id.0, name.trim()],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!("account name changed");
        Ok(())
    }

    /// Move an account to other servers. The engine calls this only after a sign-in there worked.
    pub fn set_servers(&self, id: AccountId, imap: &ServerConfig, smtp: &ServerConfig) -> Result<()> {
        self.set_servers_with(id, &self.get_account(id)?.config, imap, smtp, || Ok(|| Ok(())))
    }

    /// Check the settings used for sign-in under the database writer lock, even across processes.
    /// The credential callback must not re-enter the store.
    /// The vault write returns its undo operation. Keep the writer lock through compensation.
    pub fn set_servers_with<E, Undo>(
        &self,
        id: AccountId,
        expected: &AccountConfig,
        imap: &ServerConfig,
        smtp: &ServerConfig,
        save_password: impl FnOnce() -> std::result::Result<Undo, E>,
    ) -> std::result::Result<(), E>
    where
        E: From<StoreError>,
        Undo: FnOnce() -> std::result::Result<(), E>,
    {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        let current = tx
            .query_row(
                "SELECT id, display_name, email, provider, username, auth,
                        imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security
                 FROM accounts WHERE id = ?1",
                [id.0],
                crate::read_account_row,
            )
            .optional()
            .map_err(StoreError::from)?
            .ok_or_else(|| StoreError::NotFound(id.to_string()))??
            .config;
        if current.auth != expected.auth || current.imap != expected.imap || current.smtp != expected.smtp {
            let message = "The account changed. Open it again before signing in.";
            return Err(StoreError::InvalidInput(message).into());
        }
        let changed = !current.imap.host.eq_ignore_ascii_case(&imap.host)
            || current.imap.port != imap.port
            || current.imap.security != imap.security;
        if changed && crate::sync_headers::recovering_folder(&tx, id)? {
            let message = "Sync to recover the interrupted folder change before switching IMAP servers.";
            return Err(StoreError::InvalidInput(message).into());
        }
        tx.execute(
            "UPDATE accounts SET imap_host = ?2, imap_port = ?3, imap_security = ?4,
                                 smtp_host = ?5, smtp_port = ?6, smtp_security = ?7 WHERE id = ?1",
            params![id.0, imap.host, imap.port, imap.security.as_str(), smtp.host, smtp.port, smtp.security.as_str()],
        )
        .map_err(StoreError::from)?;
        if changed {
            crate::drafts::detach_server_drafts(&tx, id)?;
            // UIDs, even with matching UIDVALIDITY, are meaningful only on their own server.
            // Preserve the local rule, never the live destination or a server-specific snooze.
            tx.execute(
                "UPDATE rules SET enabled = 0,
                        detached_path = (SELECT path FROM folders WHERE id = rules.folder_id AND account_id = ?1),
                        folder_id = NULL
                 WHERE account_id = ?1 AND action = 'move' AND folder_id IS NOT NULL",
                [id.0],
            )
            .map_err(StoreError::from)?;
            tx.execute("DELETE FROM folders WHERE account_id = ?1", [id.0]).map_err(StoreError::from)?;
        }
        let undo = save_password()?;
        if let Err(error) = tx.commit() {
            tracing::warn!(%id, "server commit failed, restoring the previous credential");
            undo()?;
            return Err(StoreError::from(error).into());
        }
        info!(reset_mail_cache = changed, "servers saved");
        Ok(())
    }

    /// Keep a Gmail account, its cached folders and its ID when switching away from
    /// an app password. Failed token storage rolls back the auth change.
    pub fn enable_google_with<E: From<StoreError>>(
        &self,
        id: AccountId,
        save_token: impl FnOnce() -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        use rustle_domain::{AuthKind, Provider};
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        let changed = tx
            .execute(
                "UPDATE accounts SET auth = ?2 WHERE id = ?1 AND provider = ?3 AND auth = ?4",
                params![id.0, AuthKind::OAuth2.as_str(), Provider::Gmail.as_str(), AuthKind::Password.as_str()],
            )
            .map_err(StoreError::from)?;
        if changed != 1 {
            return Err(StoreError::NotFound(id.to_string()).into());
        }
        save_token()?;
        tx.commit().map_err(StoreError::from)?;
        Ok(())
    }

    /// Other addresses this account can send as.
    pub fn aliases(&self, id: AccountId) -> Result<Vec<Address>> {
        let json: Option<String> =
            self.conn().query_row("SELECT aliases FROM accounts WHERE id = ?1", [id.0], |r| r.get(0)).optional()?;
        let json = json.unwrap_or_default();
        if json.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_str(&json).map_err(|_| StoreError::Corrupt { column: "aliases", value: String::new() })
    }

    pub fn set_aliases(&self, id: AccountId, aliases: &[Address]) -> Result<()> {
        let json = serde_json::to_string(aliases)
            .map_err(|e| StoreError::Corrupt { column: "aliases", value: e.to_string() })?;
        let n = self.conn().execute("UPDATE accounts SET aliases = ?2 WHERE id = ?1", params![id.0, json])?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!(count = aliases.len(), "send-as addresses saved");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use rustle_domain::{Rule, RuleAction, RuleField};

    #[test]
    fn a_failed_account_commit_undoes_the_credential_write() {
        let store = Store::open_in_memory().unwrap();
        let fail = "CREATE TABLE reject_commit (id INTEGER REFERENCES accounts(id) DEFERRABLE INITIALLY DEFERRED);
                    CREATE TRIGGER reject_account AFTER INSERT ON accounts BEGIN
                        INSERT INTO reject_commit VALUES (-1);
                    END;";
        store.conn().execute_batch(fail).unwrap();
        let writes = &std::cell::Cell::new(0);
        let cfg = sample_config("me@example.org");
        let result: Result<_> = store.insert_account_once_with(&cfg, |_| {
            writes.set(1);
            Ok(move || {
                writes.set(2);
                Ok(())
            })
        });
        assert!(matches!(result, Err(StoreError::Sqlite(_))));
        assert_eq!(writes.get(), 2);
        assert!(store.list_accounts().unwrap().is_empty());
    }

    #[test]
    fn stale_sign_in_cannot_restore_servers_or_reset_the_cache_from_another_connection() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let app = Store::open(&db, &key).unwrap();
        let cli = Store::open(&db, &key).unwrap();
        let id = app.insert_account(&sample_config("me@example.org")).unwrap();
        for incoming in [true, false] {
            let stale = cli.get_account(id).unwrap().config;
            let mut fresh = stale.clone();
            if incoming {
                fresh.imap.port += 1;
            } else {
                fresh.smtp.port += 1;
            }
            app.set_servers(id, &fresh.imap, &fresh.smtp).unwrap();
            let folder = app.upsert_folder(id, "Work", None, None).unwrap();
            let written = std::cell::Cell::new(false);
            let result: Result<()> = cli.set_servers_with(id, &stale, &stale.imap, &stale.smtp, || {
                written.set(true);
                Ok(|| Ok(()))
            });
            assert!(!written.get(), "a stale login must never touch the keyring");
            assert!(matches!(result, Err(StoreError::InvalidInput(_))));
            let current = cli.get_account(id).unwrap().config;
            assert_eq!((current.imap, current.smtp), (fresh.imap, fresh.smtp));
            assert!(cli.folder(folder).is_ok());
        }
    }

    #[test]
    fn only_a_switch_of_the_affected_incoming_server_must_wait_for_folder_recovery() {
        let store = Store::open_in_memory().unwrap();
        let mut cfg = sample_config("me@example.org");
        let account = store.insert_account(&cfg).unwrap();
        let other = store.insert_account(&sample_config("other@example.org")).unwrap();
        let folder = store.upsert_folder(account, "Work", None, None).unwrap();
        store.set_uid_validity(folder, 12).unwrap();
        let source = store.list_folders(account).unwrap().remove(0);
        store.begin_folder_rename(&source, "temporary").unwrap();

        cfg.imap.host.make_ascii_uppercase();
        cfg.smtp.port = 465;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        let before = cfg.imap.port;
        cfg.imap.port = 1993;
        store.set_servers(other, &cfg.imap, &cfg.smtp).unwrap();
        assert!(store.set_servers(account, &cfg.imap, &cfg.smtp).is_err());
        assert_eq!(store.get_account(account).unwrap().config.imap.port, before);
        assert_eq!(store.pending_folder_renames(account).unwrap(), [(folder, "temporary".into())]);
        store.finish_folder_rename(folder, "temporary", false).unwrap();
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
    }

    #[test]
    fn changing_imap_detaches_moves_until_the_user_picks_a_destination() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let store = Store::open(&db, &key).unwrap();
        let mut cfg = sample_config("me@example.org");
        let account = store.insert_account(&cfg).unwrap();
        let other = store.insert_account(&sample_config("other@example.org")).unwrap();
        let old = store.upsert_folder(account, "A/News", Some("/"), None).unwrap();
        let theirs = store.upsert_folder(other, "A/News", Some("/"), None).unwrap();
        let rule = Rule {
            account,
            id: None,
            field: RuleField::From,
            contains: "shop".into(),
            action: RuleAction::Move(old),
            enabled: true,
        };
        let id = store.save_rule(&rule).unwrap();
        let flag = store.save_rule(&Rule { action: RuleAction::Flag, ..rule.clone() }).unwrap();
        store.save_rule(&Rule { account: other, action: RuleAction::Move(theirs), ..rule }).unwrap();

        cfg.imap.host.make_ascii_uppercase();
        cfg.smtp.port = 465;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        assert_eq!(store.rules(account).unwrap()[0].action, RuleAction::Move(old));
        cfg.imap.port = 1993;
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        assert!(store.list_folders(account).unwrap().is_empty());
        cfg.imap.host = "alias.example.org".into();
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        drop(store);

        let store = Store::open(&db, &key).unwrap();
        let new = store.upsert_folder(account, "A/News", Some("/"), None).unwrap();
        assert_ne!(new, old);
        let rules = store.rules(account).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].id, Some(id));
        assert_eq!(rules[0].contains, "shop");
        assert_eq!(rules[0].action, RuleAction::DetachedMove);
        assert!(!rules[0].enabled);
        assert_eq!(store.detached_move_paths(account).unwrap()[&id], "A/News");
        assert!(rules[1].enabled && rules[1].id == Some(flag));
        assert!(store.rules(other).unwrap()[0].enabled);

        let mut reviewed = Rule { enabled: true, ..rules[0].clone() };
        assert!(store.save_rule(&reviewed).is_err());
        reviewed.action = RuleAction::Move(theirs);
        assert!(store.save_rule(&reviewed).is_err());
        reviewed.action = RuleAction::Move(new);
        store.save_rule(&reviewed).unwrap();
        assert_eq!(store.rules(account).unwrap()[0], reviewed);
        assert!(store.detached_move_paths(account).unwrap().is_empty());
    }

    #[test]
    fn deferred_constraint_failure_undoes_the_secret_and_the_cache_reset() {
        let store = Store::open_in_memory().unwrap();
        let mut cfg = sample_config("me@example.org");
        let account = store.insert_account(&cfg).unwrap();
        let folder = store.upsert_folder(account, "News", Some("/"), None).unwrap();
        let rule = Rule {
            account,
            id: None,
            field: RuleField::Subject,
            contains: "daily".into(),
            action: RuleAction::Move(folder),
            enabled: true,
        };
        store.save_rule(&rule).unwrap();
        let before = store.rules(account).unwrap();
        // Deferred foreign keys let UPDATE and the credential write succeed, then reject COMMIT.
        let fail = "CREATE TABLE reject_commit (id INTEGER REFERENCES accounts(id) DEFERRABLE INITIALLY DEFERRED);
                    CREATE TRIGGER reject_servers AFTER UPDATE OF imap_host ON accounts BEGIN
                        INSERT INTO reject_commit VALUES (-1);
                    END;";
        store.conn().execute_batch(fail).unwrap();
        let writes = &std::cell::Cell::new(0);
        let before_change = cfg.clone();
        cfg.imap.host = "alias.example.org".into();
        let result: Result<()> = store.set_servers_with(account, &before_change, &cfg.imap, &cfg.smtp, || {
            writes.set(1);
            Ok(move || {
                writes.set(2);
                Ok(())
            })
        });
        assert!(matches!(result, Err(StoreError::Sqlite(_))));
        assert_eq!(writes.get(), 2);
        assert_ne!(store.get_account(account).unwrap().config.imap, cfg.imap);
        assert_eq!(store.rules(account).unwrap(), before);
        assert!(store.folder(folder).is_ok());
    }
}
