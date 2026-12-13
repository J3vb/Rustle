//! Contacts from address books, and address suggestions for writing mail.

use std::collections::HashMap;

use rusqlite::params;
use rustle_domain::{AccountId, Address};
use tracing::instrument;

use crate::{Result, Store};

/// Most suggestions shown under a recipient field.
pub const MAX_SUGGESTIONS: usize = 8;

impl Store {
    /// Contact id at the server (card URL or provider id) → version tag.
    pub fn contact_etags(&self, account: AccountId) -> Result<HashMap<String, String>> {
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT source, etag FROM contacts WHERE account_id = ?1")?;
        let rows = stmt.query_map([account.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn upsert_contact(
        &self,
        account: AccountId,
        source: &str,
        etag: &str,
        name: &str,
        emails: &[String],
    ) -> Result<()> {
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        tx.execute(
            "INSERT INTO contacts (account_id, source, etag, name) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (account_id, source) DO UPDATE SET etag = excluded.etag, name = excluded.name",
            params![account.0, source, etag, name],
        )?;
        let id: i64 = tx.query_row(
            "SELECT id FROM contacts WHERE account_id = ?1 AND source = ?2",
            params![account.0, source],
            |r| r.get(0),
        )?;
        tx.execute("DELETE FROM contact_emails WHERE contact_id = ?1", [id])?;
        for email in emails {
            let email = email.trim();
            if email.contains('@') {
                tx.execute("INSERT INTO contact_emails (contact_id, email) VALUES (?1, ?2)", params![id, email])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_contacts(&self, account: AccountId, sources: &[String]) -> Result<usize> {
        let conn = self.conn();
        let mut n = 0;
        for s in sources {
            n += conn.execute("DELETE FROM contacts WHERE account_id = ?1 AND source = ?2", params![account.0, s])?;
        }
        Ok(n)
    }

    pub fn contact_count(&self, account: AccountId) -> Result<usize> {
        let n: i64 =
            self.conn().query_row("SELECT COUNT(*) FROM contacts WHERE account_id = ?1", [account.0], |r| r.get(0))?;
        Ok(n as usize)
    }

    /// Addresses whose name or address contains `query`: address-book
    /// contacts first, then people you wrote to or got mail from, most
    /// frequent first. One entry per address. The user's own accounts are left out.
    #[instrument(skip(self, query), fields(len = query.len()))]
    pub fn suggest_addresses(&self, query: &str) -> Result<Vec<Address>> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "WITH seen(name, email, weight) AS (
                 SELECT c.name, e.email, 1000000 FROM contacts c JOIN contact_emails e ON e.contact_id = c.id
                 UNION ALL
                 SELECT j.value ->> 'name', j.value ->> 'email', 3
                   FROM messages m JOIN folders f ON f.id = m.folder_id, json_each(m.to_json) j
                  WHERE f.role = 'sent'
                 UNION ALL
                 SELECT from_name, from_email, 1 FROM messages WHERE from_email IS NOT NULL
             )
             SELECT MAX(CASE WHEN weight = 1000000 THEN name END), MAX(name), lower(email), SUM(weight) AS score
               FROM seen
              WHERE email LIKE '%@%'
                AND (lower(email) LIKE ?1 ESCAPE '\\' OR lower(name) LIKE ?1 ESCAPE '\\')
                AND lower(email) NOT IN (SELECT lower(email) FROM accounts)
              GROUP BY lower(email)
              ORDER BY score DESC, lower(email)
              LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![like, MAX_SUGGESTIONS as i64], |r| {
                let book: Option<String> = r.get(0)?;
                let any: Option<String> = r.get(1)?;
                Ok(Address {
                    name: book.or(any).map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
                    email: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}
