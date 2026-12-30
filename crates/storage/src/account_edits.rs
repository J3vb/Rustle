//! Adding accounts and changing their names, servers and send-as addresses.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountConfig, AccountId, Address, ServerConfig};
use tracing::info;

use crate::{Result, Store, StoreError};

/// The other process may have changed the connection or claimed a restored id.
fn check_account(tx: &rusqlite::Transaction<'_>, id: AccountId, expected: &AccountConfig) -> Result<()> {
    let current = tx
        .query_row(
            "SELECT id, display_name, email, provider, username, auth,
                    imap_host, imap_port, imap_security, smtp_host, smtp_port, smtp_security
             FROM accounts WHERE id = ?1",
            [id.0],
            crate::read_account_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(id.to_string()))??
        .config;
    if current.email != expected.email
        || current.provider != expected.provider
        || current.username != expected.username
        || current.auth != expected.auth
        || current.imap != expected.imap
        || current.smtp != expected.smtp
    {
        return Err(StoreError::InvalidInput("The account changed. Open it again before continuing."));
    }
    Ok(())
}

/// SQLite may release its writer lock before a failed COMMIT returns. Serialize
/// credential changes and ID creation/removal across that gap, including the CLI.
/// The OS drops the lock on close or exit. Leave the empty file in place so every
/// process locks the same file. Never wait here while holding a SQLite transaction.
pub(super) fn lock_account_edits(conn: &rusqlite::Connection) -> Result<Option<std::fs::File>> {
    let sql = "SELECT coalesce(file, '') FROM pragma_database_list WHERE name = 'main'";
    let path: String = conn.query_row(sql, [], |row| row.get(0))?;
    if path.is_empty() {
        return Ok(None); // A private in-memory store already holds its connection mutex.
    }
    let file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(format!("{path}.accounts.lock"))
        .map_err(|e| StoreError::Io(format!("could not open the account lock: {e}")))?;
    file.try_lock().map_err(|e| StoreError::Io(format!("could not lock account changes: {e}")))?;
    Ok(Some(file))
}

/// Hold the account lock from the first credential write through any compensation.
fn stage_and_commit<E, Undo>(
    tx: rusqlite::Transaction<'_>,
    id: AccountId,
    previous: Option<(&AccountConfig, i64)>,
    apply: impl FnOnce() -> std::result::Result<Undo, E>,
) -> std::result::Result<(), E>
where
    E: From<StoreError>,
    Undo: FnOnce() -> std::result::Result<(), E>,
{
    let _guard = lock_account_edits(&tx)?;
    let undo = apply()?;
    commit_with_credential(tx, id, previous, undo)
}

/// The caller holds the account lock. Keep SQLite's transaction alive through
/// undo too, since rusqlite's consuming commit releases its writer lock on error.
fn commit_with_credential<E: From<StoreError>>(
    tx: rusqlite::Transaction<'_>,
    id: AccountId,
    previous: Option<(&AccountConfig, i64)>,
    undo: impl FnOnce() -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    let Err(error) = tx.execute_batch("COMMIT") else { return Ok(()) };
    if tx.is_autocommit() {
        // Prefer a writer transaction. If a mail writer outlasts the busy timeout,
        // WAL still permits a consistent read. The caller's account lock excludes ID
        // reuse and other credential writes until the undo finishes in either case.
        if let Err(retry) = tx.execute_batch("BEGIN IMMEDIATE") {
            if retry.sqlite_error_code() != Some(rusqlite::ErrorCode::DatabaseBusy) {
                return Err(StoreError::from(retry).into());
            }
            tx.execute_batch("BEGIN DEFERRED").map_err(StoreError::from)?;
        }
        let current: Option<i64> = tx
            .query_row("SELECT credential_revision FROM accounts WHERE id = ?1", [id.0], |row| row.get(0))
            .optional()
            .map_err(StoreError::from)?;
        let changed = match previous {
            None => current.is_some(),
            Some((cfg, revision)) => current != Some(revision) || check_account(&tx, id, cfg).is_err(),
        };
        if changed {
            tracing::warn!(%id, "account changed after failed commit, keeping its current credential");
            return Err(StoreError::from(error).into());
        }
    }
    tracing::warn!(%id, "account commit failed, restoring the previous credential");
    undo()?;
    Err(StoreError::from(error).into())
}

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
        stage_and_commit(tx, id, None, || save(id))?;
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
        self.set_servers_with(id, &self.get_account(id)?.config, imap, smtp, &[], || Ok(|| Ok(())))
    }

    /// Check the settings used for sign-in under the database writer lock, even across processes.
    /// The credential callback must not re-enter the store.
    /// The vault write returns its undo operation. Keep the writer lock through compensation.
    /// `forget_endpoints` names the calendar and contacts addresses (`dav_endpoints` kinds) that
    /// belonged to the old servers: they go in the same step, so none is ever used with the new login.
    pub fn set_servers_with<E, Undo>(
        &self,
        id: AccountId,
        expected: &AccountConfig,
        imap: &ServerConfig,
        smtp: &ServerConfig,
        forget_endpoints: &[&str],
        save_credential: impl FnOnce() -> std::result::Result<Undo, E>,
    ) -> std::result::Result<(), E>
    where
        E: From<StoreError>,
        Undo: FnOnce() -> std::result::Result<(), E>,
    {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        check_account(&tx, id, expected)?;
        for kind in forget_endpoints {
            tx.execute("DELETE FROM dav_endpoints WHERE account_id = ?1 AND kind = ?2", params![id.0, kind])
                .map_err(StoreError::from)?;
        }
        let changed = !expected.imap.host.eq_ignore_ascii_case(&imap.host)
            || expected.imap.port != imap.port
            || expected.imap.security != imap.security;
        if changed && crate::sync_headers::recovering_folder(&tx, id)? {
            let message = "Sync to recover the interrupted folder change before switching IMAP servers.";
            return Err(StoreError::InvalidInput(message).into());
        }
        // A password-only sign-in must also invalidate an older undo operation.
        let previous_revision = tx
            .query_row(
                "UPDATE accounts SET imap_host = ?2, imap_port = ?3, imap_security = ?4,
                                     smtp_host = ?5, smtp_port = ?6, smtp_security = ?7,
                                     credential_revision = credential_revision + 1
                  WHERE id = ?1 RETURNING credential_revision - 1",
                params![
                    id.0,
                    imap.host,
                    imap.port,
                    imap.security.as_str(),
                    smtp.host,
                    smtp.port,
                    smtp.security.as_str(),
                ],
                |row| row.get(0),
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
        stage_and_commit(tx, id, Some((expected, previous_revision)), save_credential)?;
        info!(reset_mail_cache = changed, "servers saved");
        Ok(())
    }

    /// Keep a Gmail account, its cached folders and its ID when switching away from
    /// an app password. Failed token storage or COMMIT rolls back the change.
    pub fn enable_google_with<E, Undo>(
        &self,
        id: AccountId,
        expected: &AccountConfig,
        save_token: impl FnOnce() -> std::result::Result<Undo, E>,
    ) -> std::result::Result<(), E>
    where
        E: From<StoreError>,
        Undo: FnOnce() -> std::result::Result<(), E>,
    {
        use rustle_domain::{AuthKind, Provider};
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        check_account(&tx, id, expected)?;
        let previous_revision = tx
            .query_row(
                "UPDATE accounts SET auth = ?2, credential_revision = credential_revision + 1
                  WHERE id = ?1 AND provider = ?3 AND auth = ?4 RETURNING credential_revision - 1",
                params![id.0, AuthKind::OAuth2.as_str(), Provider::Gmail.as_str(), AuthKind::Password.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(StoreError::from)?
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        stage_and_commit(tx, id, Some((expected, previous_revision)), save_token)
    }

    /// The DELETE must succeed under the writer lock before the keyring is touched.
    pub fn delete_account_with<E, Undo>(
        &self,
        id: AccountId,
        expected: &AccountConfig,
        remove_secrets: impl FnOnce() -> std::result::Result<Undo, E>,
    ) -> std::result::Result<(), E>
    where
        E: From<StoreError>,
        Undo: FnOnce() -> std::result::Result<(), E>,
    {
        self.delete_account_after_check(id, expected, || Ok(()), remove_secrets)
    }

    /// Check for mail under the same writer lock as DELETE. Even unreadable rows need
    /// confirmation. Neither callback may re-enter the store or wait for user input.
    pub fn delete_account_after_check<E, Undo>(
        &self,
        id: AccountId,
        expected: &AccountConfig,
        confirm_loss: impl FnOnce() -> std::result::Result<(), E>,
        remove_secrets: impl FnOnce() -> std::result::Result<Undo, E>,
    ) -> std::result::Result<(), E>
    where
        E: From<StoreError>,
        Undo: FnOnce() -> std::result::Result<(), E>,
    {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        check_account(&tx, id, expected)?;
        let has_mail: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM drafts WHERE account_id = ?1)
                     OR EXISTS(SELECT 1 FROM outbox WHERE account_id = ?1)",
                [id.0],
                |row| row.get(0),
            )
            .map_err(StoreError::from)?;
        if has_mail {
            confirm_loss()?;
        }
        let previous_revision = tx
            .query_row("DELETE FROM accounts WHERE id = ?1 RETURNING credential_revision", [id.0], |row| row.get(0))
            .optional()
            .map_err(StoreError::from)?
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        stage_and_commit(tx, id, Some((expected, previous_revision)), remove_secrets)?;
        crate::update_backup::forget(&conn);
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
    fn a_failed_google_commit_restores_the_app_password_login_and_previous_token() {
        let store = Store::open_in_memory().unwrap();
        let mut cfg = sample_config("me@example.org");
        cfg.provider = rustle_domain::Provider::Gmail;
        let id = store.insert_account(&cfg).unwrap();
        let fail = "CREATE TABLE reject_commit (id INTEGER REFERENCES accounts(id) DEFERRABLE INITIALLY DEFERRED);
                    CREATE TRIGGER reject_google AFTER UPDATE OF auth ON accounts BEGIN
                        INSERT INTO reject_commit VALUES (-1);
                    END;";
        store.conn().execute_batch(fail).unwrap();
        for previous in [None, Some("previous")] {
            let token = &std::cell::Cell::new(previous);
            let written = std::cell::Cell::new(false);
            let result: Result<()> = store.enable_google_with(id, &cfg, || {
                written.set(true);
                let old = token.replace(Some("new"));
                Ok(move || {
                    assert_eq!(token.replace(old), Some("new"));
                    Ok(())
                })
            });
            assert!(matches!(result, Err(StoreError::Sqlite(_))));
            assert!(written.get());
            assert_eq!(token.get(), previous);
            assert_eq!(store.get_account(id).unwrap().config, cfg);
        }
    }

    #[test]
    fn unreadable_local_mail_still_requires_confirmation_before_deletion() {
        let store = Store::open_in_memory().unwrap();
        let cfg = sample_config("first@example.org");
        let id = store.insert_account(&cfg).unwrap();
        let draft = "INSERT INTO drafts (account_id, data, updated_at) VALUES (?1, '{', 0)";
        let outbox = "INSERT INTO outbox (account_id, draft) VALUES (?1, '{')";
        for sql in [draft, outbox] {
            store.conn().execute(sql, [id.0]).unwrap();
            let refused = || Err(StoreError::InvalidInput("not confirmed"));
            let result: Result<()> = store.delete_account_after_check(id, &cfg, refused, || Ok(|| Ok(())));
            assert!(matches!(result, Err(StoreError::InvalidInput("not confirmed"))));
            assert_eq!(store.get_account(id).unwrap().config, cfg);
            store.conn().execute("DELETE FROM drafts WHERE account_id = ?1", [id.0]).unwrap();
        }
        assert_eq!(store.outbox_count().unwrap(), 1);
    }

    #[test]
    fn a_failed_delete_preserves_the_account_and_its_credentials() {
        let store = Store::open_in_memory().unwrap();
        let cfg = sample_config("me@example.org");
        let id = store.insert_account(&cfg).unwrap();
        let writes = &std::cell::Cell::new(0);
        let remove = || -> Result<()> {
            store.delete_account_with(id, &cfg, || {
                writes.set(1);
                Ok(|| {
                    writes.set(2);
                    Ok(())
                })
            })
        };
        let fail = "CREATE TRIGGER reject_delete BEFORE DELETE ON accounts BEGIN
                        SELECT RAISE(ABORT, 'busy');
                    END;";
        store.conn().execute_batch(fail).unwrap();
        assert!(matches!(remove(), Err(StoreError::Sqlite(_))));
        assert_eq!(writes.get(), 0, "a rejected DELETE never reaches the keyring");
        assert_eq!(store.get_account(id).unwrap().config, cfg);

        let fail_later = "DROP TRIGGER reject_delete;
                          CREATE TABLE keep_account (id INTEGER REFERENCES accounts(id) DEFERRABLE INITIALLY DEFERRED);
                          INSERT INTO keep_account SELECT id FROM accounts;";
        store.conn().execute_batch(fail_later).unwrap();
        assert!(matches!(remove(), Err(StoreError::Sqlite(_))));
        assert_eq!(writes.get(), 2, "a rejected COMMIT restores the credentials");
        assert_eq!(store.get_account(id).unwrap().config, cfg);
    }

    #[test]
    fn a_failed_commit_keeps_the_writer_lock_through_credential_undo() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let app = Store::open(&db, &key).unwrap();
        let cli = Store::open(&db, &key).unwrap();
        cli.conn().busy_timeout(std::time::Duration::ZERO).unwrap();
        let fail = "CREATE TABLE reject_commit (id INTEGER REFERENCES accounts(id) DEFERRABLE INITIALLY DEFERRED);
                    CREATE TEMP TRIGGER reject_account AFTER INSERT ON main.accounts BEGIN
                        INSERT INTO reject_commit VALUES (-1);
                    END;";
        app.conn().execute_batch(fail).unwrap();
        let mut cfg = sample_config("me@example.org");
        cfg.provider = rustle_domain::Provider::Custom;
        let credential = std::cell::Cell::new("untouched");
        let add_from_cli = || -> Result<Option<AccountId>> {
            cli.insert_account_once_with(&cfg, |_| {
                credential.set("cli");
                Ok(|| Ok(()))
            })
        };
        let result: Result<_> = app.insert_account_once_with(&cfg, |_| {
            credential.set("app");
            Ok(|| {
                let err = add_from_cli().unwrap_err();
                let StoreError::Sqlite(error) = err else { panic!("expected a busy database") };
                assert_eq!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy));
                credential.set("old");
                Ok(())
            })
        });
        assert!(matches!(result, Err(StoreError::Sqlite(_))));
        assert_eq!(credential.get(), "old");
        let id = add_from_cli().unwrap().unwrap();
        assert_eq!(credential.get(), "cli");

        // A busy writer must block removal before it can delete any secret.
        let mut conn = app.conn();
        let _writer = crate::write_tx(&mut conn).unwrap();
        let removal: Result<()> = cli.delete_account_with(id, &cfg, || {
            credential.set("deleted");
            Ok(|| Ok(()))
        });
        let StoreError::Sqlite(error) = removal.unwrap_err() else { panic!("expected a busy database") };
        assert_eq!(error.sqlite_error_code(), Some(rusqlite::ErrorCode::DatabaseBusy));
        assert_eq!(credential.get(), "cli");
        assert!(cli.get_account(id).is_ok());
    }

    #[test]
    fn a_rolled_back_removal_restores_credentials_while_an_unrelated_writer_is_busy() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let app = Store::open(&db, &key).unwrap();
        let cli = Store::open(&db, &key).unwrap();
        let cfg = sample_config("first@example.org");
        let id = app.insert_account(&cfg).unwrap();
        let other = app.insert_account(&sample_config("second@example.org")).unwrap();
        let original = std::collections::HashMap::from([(id, "first"), (other, "second")]);
        let mut credentials = original.clone();

        let mut conn = app.conn();
        conn.busy_timeout(std::time::Duration::from_millis(5)).unwrap();
        let tx = crate::write_tx(&mut conn).unwrap();
        let sql = "DELETE FROM accounts WHERE id = ?1 RETURNING credential_revision";
        let revision = tx.query_row(sql, [id.0], |row| row.get(0)).unwrap();
        let guard = lock_account_edits(&tx).unwrap();
        let old = credentials.remove(&id).unwrap();
        // Model SQLite ending the transaction before COMMIT reports the error.
        tx.execute_batch("ROLLBACK").unwrap();

        let mut second = cli.conn();
        let writer = crate::write_tx(&mut second).unwrap();
        writer.execute("UPDATE accounts SET display_name = 'Updated' WHERE id = ?1", [other.0]).unwrap();
        let undo = || {
            assert!(!writer.is_autocommit());
            assert!(lock_account_edits(&writer).is_err(), "the credential lock must survive rollback");
            assert!(credentials.insert(id, old).is_none());
            Ok(())
        };
        let result: Result<()> = commit_with_credential(tx, id, Some((&cfg, revision)), undo);
        assert!(matches!(result, Err(StoreError::Sqlite(_))));
        drop(guard);
        writer.commit().unwrap();
        drop(conn);
        assert_eq!(credentials, original);
        assert_eq!(app.get_account(id).unwrap().config, cfg);
        assert_eq!(app.get_account(other).unwrap().config.display_name, "Updated");
    }

    #[test]
    fn the_account_lock_stops_a_second_sign_in_or_id_change_after_sqlite_unlocks() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let app = Store::open(&db, &key).unwrap();
        let cli = Store::open(&db, &key).unwrap();
        let cfg = sample_config("me@example.org");
        let id = app.insert_account(&cfg).unwrap();
        let guard = lock_account_edits(&app.conn()).unwrap();
        let password = std::cell::Cell::new("old");
        let sign_in = || -> Result<()> {
            cli.set_servers_with(id, &cfg, &cfg.imap, &cfg.smtp, &[], || {
                password.set("new");
                Ok(|| Ok(()))
            })
        };
        assert!(matches!(sign_in(), Err(StoreError::Io(_))));
        assert_eq!(password.get(), "old");
        assert!(cli.delete_account(id).is_err());
        assert!(cli.insert_account(&sample_config("other@example.org")).is_err());
        assert_eq!(cli.list_accounts().unwrap().len(), 1);
        drop(guard);
        sign_in().unwrap();
        assert_eq!(password.get(), "new");
    }

    #[test]
    fn a_late_undo_cannot_overwrite_a_reused_id_or_a_new_password() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let key = crate::DbKey::generate().unwrap();
        let app = Store::open(&db, &key).unwrap();
        let cli = Store::open(&db, &key).unwrap();
        let mut cfg = sample_config("me@example.org");
        cfg.provider = rustle_domain::Provider::Custom;
        let credential = std::cell::Cell::new("app");
        let undo = || -> Result<()> {
            credential.set("old");
            Ok(())
        };

        // Model a failure where SQLite has already ended the transaction.
        // If nobody claimed the ID we can still restore the old credential.
        let mut conn = app.conn();
        let tx = crate::write_tx(&mut conn).unwrap();
        let id = Store::insert_account_on(&tx, &cfg).unwrap();
        tx.execute_batch("ROLLBACK").unwrap();
        assert!(commit_with_credential(tx, id, None, undo).is_err());
        assert_eq!(credential.get(), "old");

        // Now let the second connection finish before the first can observe the lost lock.
        let tx = crate::write_tx(&mut conn).unwrap();
        assert_eq!(Store::insert_account_on(&tx, &cfg).unwrap(), id);
        credential.set("app");
        tx.execute_batch("ROLLBACK").unwrap();
        let added: Result<_> = cli.insert_account_once_with(&cfg, |_| {
            credential.set("cli");
            Ok(|| Ok(()))
        });
        assert_eq!(added.unwrap(), Some(id));
        assert!(commit_with_credential(tx, id, None, undo).is_err());
        assert_eq!(credential.get(), "cli");

        // A restored database can have a different identity with the same revision.
        let mut stale = cfg.clone();
        stale.email = "previous@example.org".into();
        let tx = crate::write_tx(&mut conn).unwrap();
        tx.execute_batch("ROLLBACK").unwrap();
        assert!(commit_with_credential(tx, id, Some((&stale, 0)), undo).is_err());
        assert_eq!(credential.get(), "cli");
        let result: Result<()> = cli.delete_account_with(id, &stale, || {
            credential.set("deleted");
            Ok(|| Ok(()))
        });
        assert!(matches!(result, Err(StoreError::InvalidInput(_))));
        assert_eq!(credential.get(), "cli");

        // A password-only change keeps every visible field identical.
        let tx = crate::write_tx(&mut conn).unwrap();
        credential.set("app");
        tx.execute_batch("ROLLBACK").unwrap();
        let changed: Result<()> = cli.set_servers_with(id, &cfg, &cfg.imap, &cfg.smtp, &[], || {
            credential.set("new");
            Ok(|| Ok(()))
        });
        changed.unwrap();
        assert!(commit_with_credential(tx, id, Some((&cfg, 0)), undo).is_err());
        assert_eq!(credential.get(), "new");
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
            let result: Result<()> = cli.set_servers_with(id, &stale, &stale.imap, &stale.smtp, &[], || {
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
        // A calendar address that goes with the servers comes back with them too.
        store.set_dav_endpoint(account, "caldav-manual", Some("https://dav.example.org/"), 1).unwrap();
        let forget = ["caldav-manual"];
        let result: Result<()> = store.set_servers_with(account, &before_change, &cfg.imap, &cfg.smtp, &forget, || {
            writes.set(1);
            Ok(move || {
                writes.set(2);
                Ok(())
            })
        });
        assert!(matches!(result, Err(StoreError::Sqlite(_))));
        assert_eq!(writes.get(), 2);
        assert!(store.dav_endpoint(account, "caldav-manual").unwrap().is_some_and(|e| e.url.is_some()));
        assert_ne!(store.get_account(account).unwrap().config.imap, cfg.imap);
        assert_eq!(store.rules(account).unwrap(), before);
        assert!(store.folder(folder).is_ok());
    }
}
