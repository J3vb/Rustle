//! Contacts from address books, and address suggestions for writing mail.

use std::collections::HashMap;

use rusqlite::params;
use rustle_domain::{AccountId, Address};
use tracing::instrument;

use crate::{Result, Store};

/// Someone for the contacts screen: from an address book, or only seen in mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Lower case, in the order the address book gives them.
    pub emails: Vec<String>,
    /// The account whose address book has this person. `None`: only seen in mail.
    pub book: Option<AccountId>,
    /// How much mail went back and forth: 3 per mail you sent them, 1 per mail they sent.
    pub score: i64,
}

impl Person {
    /// The name, or the first address when there is no name.
    pub fn label(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() { self.emails.first().map(String::as_str).unwrap_or("") } else { name }
    }
}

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

    /// Everybody Rustle knows, sorted by name: the address books of all accounts,
    /// then people only seen in mail. Someone in two address books with the same
    /// name and addresses is listed once.
    #[instrument(skip_all)]
    pub fn list_people(&self) -> Result<Vec<Person>> {
        let conn = self.conn();
        let mut people: Vec<Person> = Vec::new();
        {
            let mut stmt = conn.prepare(
                "SELECT c.id, c.account_id, c.name, lower(e.email) FROM contacts c
                 JOIN contact_emails e ON e.contact_id = c.id ORDER BY c.id, e.rowid",
            )?;
            let mut rows = stmt.query([])?;
            let mut last: Option<i64> = None;
            while let Some(r) = rows.next()? {
                let (id, account, name, email): (i64, i64, String, String) =
                    (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?);
                match people.last_mut() {
                    Some(p) if last == Some(id) => {
                        if !p.emails.contains(&email) {
                            p.emails.push(email);
                        }
                    }
                    _ => people.push(Person { name, emails: vec![email], book: Some(AccountId(account)), score: 0 }),
                }
                last = Some(id);
            }
        }
        let mut seen: std::collections::HashSet<(String, Vec<String>)> = Default::default();
        people.retain(|p| {
            let mut emails = p.emails.clone();
            emails.sort();
            seen.insert((p.name.trim().to_lowercase(), emails))
        });
        // Address → place in `people`, to add the mail score and to skip them below.
        let mut by_email: HashMap<String, usize> = HashMap::new();
        for (ix, p) in people.iter().enumerate() {
            for e in &p.emails {
                by_email.entry(e.clone()).or_insert(ix);
            }
        }
        let mut stmt = conn.prepare(
            "SELECT lower(email), COALESCE(MAX(name), ''), SUM(score) FROM known_addresses
              WHERE email LIKE '%@%' AND lower(email) NOT IN (SELECT lower(email) FROM accounts)
              GROUP BY lower(email)",
        )?;
        let known = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (email, name, score) in known {
            match by_email.get(&email) {
                Some(ix) => people[*ix].score += score,
                None => people.push(Person { name, emails: vec![email], book: None, score }),
            }
        }
        people.sort_by_cached_key(|p| (p.label().to_lowercase(), p.emails.first().cloned().unwrap_or_default()));
        Ok(people)
    }

    pub fn contact_count(&self, account: AccountId) -> Result<usize> {
        let n: i64 =
            self.conn().query_row("SELECT COUNT(*) FROM contacts WHERE account_id = ?1", [account.0], |r| r.get(0))?;
        Ok(n as usize)
    }

    /// Addresses whose name or address contains `query`: address-book
    /// contacts first, then people you wrote to or got mail from, most
    /// frequent first. One entry per address. The user's own accounts are left out.
    /// People from mail come from `known_addresses`, which `upsert_messages` keeps up
    /// to date, so this never reads the mail itself.
    #[instrument(skip(self, query), fields(len = query.len()))]
    pub fn suggest_addresses(&self, query: &str) -> Result<Vec<Address>> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let like = format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "WITH seen(name, email, weight, book) AS (
                 SELECT c.name, lower(e.email), 1000000, 1
                   FROM contacts c JOIN contact_emails e ON e.contact_id = c.id
                 UNION ALL
                 SELECT name, email, score, 0 FROM known_addresses
             )
             SELECT MAX(CASE WHEN book = 1 THEN name END), MAX(name), email, SUM(weight) AS score
               FROM seen
              WHERE email LIKE '%@%'
                AND (email LIKE ?1 ESCAPE '\\' OR lower(name) LIKE ?1 ESCAPE '\\')
                AND email NOT IN (SELECT lower(email) FROM accounts)
              GROUP BY email
              ORDER BY score DESC, email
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
