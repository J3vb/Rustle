//! Changes to an existing account: its name, its servers and the other
//! addresses it can send as.

use rusqlite::{OptionalExtension, params};
use rustle_domain::{AccountId, Address, ServerConfig};
use tracing::info;

use crate::{Result, Store, StoreError};

impl Store {
    /// The name put in front of the address in mail from this account.
    pub fn set_display_name(&self, id: AccountId, name: &str) -> Result<()> {
        let n =
            self.conn().execute("UPDATE accounts SET display_name = ?2 WHERE id = ?1", params![id.0, name.trim()])?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
        info!("account name changed");
        Ok(())
    }

    /// Move an account to other servers. The engine calls this only after a sign-in there worked.
    pub fn set_servers(&self, id: AccountId, imap: &ServerConfig, smtp: &ServerConfig) -> Result<()> {
        let n = self.conn().execute(
            "UPDATE accounts SET imap_host = ?2, imap_port = ?3, imap_security = ?4,
                                 smtp_host = ?5, smtp_port = ?6, smtp_security = ?7 WHERE id = ?1",
            params![id.0, imap.host, imap.port, imap.security.as_str(), smtp.host, smtp.port, smtp.security.as_str()],
        )?;
        if n == 0 {
            return Err(StoreError::NotFound(id.to_string()));
        }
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
