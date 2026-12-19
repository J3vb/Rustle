//! Changes to an existing account: its name, its servers and the other
//! addresses it can send as.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, Address, ServerConfig};
use tracing::info;

use crate::{Result, Store, StoreError};

impl Store {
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
        self.set_servers_with(id, imap, smtp, || Ok(()))
    }

    /// Keep the old account and all cached mail if saving its new password fails.
    /// The callback writes the OS credential only. It must not re-enter the store.
    pub fn set_servers_with<E: From<crate::StoreError>>(
        &self,
        id: AccountId,
        imap: &ServerConfig,
        smtp: &ServerConfig,
        save_password: impl FnOnce() -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn).map_err(StoreError::from)?;
        let changed = tx
            .query_row(
                "SELECT imap_host != ?2 COLLATE NOCASE OR imap_port != ?3 OR imap_security != ?4
                 FROM accounts WHERE id = ?1",
                params![id.0, imap.host, imap.port, imap.security.as_str()],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .map_err(StoreError::from)?
            .ok_or_else(|| StoreError::NotFound(id.to_string()))?;
        tx.execute(
            "UPDATE accounts SET imap_host = ?2, imap_port = ?3, imap_security = ?4,
                                 smtp_host = ?5, smtp_port = ?6, smtp_security = ?7 WHERE id = ?1",
            params![id.0, imap.host, imap.port, imap.security.as_str(), smtp.host, smtp.port, smtp.security.as_str()],
        )
        .map_err(StoreError::from)?;
        if changed {
            // UIDs, even with matching UIDVALIDITY, are meaningful only on their own server.
            tx.execute("DELETE FROM folders WHERE account_id = ?1", [id.0]).map_err(StoreError::from)?;
            tx.execute("DELETE FROM snoozed_kept WHERE account_id = ?1", [id.0]).map_err(StoreError::from)?;
        }
        save_password()?;
        tx.commit().map_err(StoreError::from)?;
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
