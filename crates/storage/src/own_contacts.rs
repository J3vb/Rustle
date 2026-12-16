//! Contacts and groups made in Rustle. They live on this PC only: the address
//! books of Google, Outlook and CardDAV servers stay read-only.

use rusqlite::{OptionalExtension, params};
use tracing::{info, instrument};

use crate::{Result, Store};

/// Longest name kept for a contact or a group.
pub const MAX_NAME: usize = 200;
/// Most addresses one contact keeps, and most members of one group.
pub const MAX_EMAILS: usize = 20;
pub const MAX_MEMBERS: usize = 500;

/// A group: a name and the addresses in it, sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: i64,
    pub name: String,
    /// (name, address), the address in lower case.
    pub members: Vec<(String, String)>,
}

/// A name as stored: one line, no control characters, trimmed, at most `MAX_NAME` characters.
pub fn clean_name(name: &str) -> String {
    let one_line: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    one_line.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_NAME).collect()
}

/// A mail address as stored, in lower case, or `None` when it is not one: one `@`
/// with text on both sides and a dot in the domain, nothing a mail header could
/// misread (spaces, quotes, brackets, commas), at most 254 characters.
pub fn clean_email(email: &str) -> Option<String> {
    let email = email.trim().to_lowercase();
    if email.len() > 254 || email.chars().any(|c| c.is_whitespace() || c.is_control() || "<>()[],;:\"\\".contains(c)) {
        return None;
    }
    let (local, domain) = email.split_once('@')?;
    let ok = !local.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..");
    ok.then_some(email)
}

impl Store {
    /// Adds a contact (`id` None) or replaces its name and addresses. Addresses that
    /// are not mail addresses are left out; the caller checks them first.
    #[instrument(skip_all, fields(new = id.is_none()))]
    pub fn save_own_contact(&self, id: Option<i64>, name: &str, emails: &[String], now: i64) -> Result<i64> {
        let name = clean_name(name);
        let mut kept: Vec<String> = Vec::new();
        for e in emails.iter().filter_map(|e| clean_email(e)) {
            if !kept.contains(&e) && kept.len() < MAX_EMAILS {
                kept.push(e);
            }
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let id = match id {
            Some(id) => {
                let n = tx.execute("UPDATE own_contacts SET name = ?1 WHERE id = ?2", params![name, id])?;
                if n == 0 {
                    return Err(crate::StoreError::NotFound(format!("contact#{id}")));
                }
                tx.execute("DELETE FROM own_contact_emails WHERE contact_id = ?1", [id])?;
                id
            }
            None => {
                tx.execute("INSERT INTO own_contacts (name, created_at) VALUES (?1, ?2)", params![name, now])?;
                tx.last_insert_rowid()
            }
        };
        for e in &kept {
            tx.execute("INSERT INTO own_contact_emails (contact_id, email) VALUES (?1, ?2)", params![id, e])?;
        }
        tx.commit()?;
        info!(addresses = kept.len(), "own contact saved");
        Ok(id)
    }

    /// Name and addresses of a contact made in Rustle.
    pub fn own_contact(&self, id: i64) -> Result<Option<(String, Vec<String>)>> {
        let conn = self.conn();
        let Some(name) = conn
            .query_row("SELECT name FROM own_contacts WHERE id = ?1", [id], |r| r.get::<_, String>(0))
            .optional()?
        else {
            return Ok(None);
        };
        let mut stmt = conn.prepare("SELECT email FROM own_contact_emails WHERE contact_id = ?1 ORDER BY rowid")?;
        let emails = stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(Some((name, emails)))
    }

    pub fn delete_own_contact(&self, id: i64) -> Result<()> {
        self.conn().execute("DELETE FROM own_contacts WHERE id = ?1", [id])?;
        info!("own contact removed");
        Ok(())
    }

    /// Every group with its members, by name.
    pub fn groups(&self) -> Result<Vec<Group>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT g.id, g.name, m.name, m.email FROM contact_groups g
               LEFT JOIN contact_group_members m ON m.group_id = g.id
              ORDER BY g.name COLLATE NOCASE, g.id, m.email",
        )?;
        let mut rows = stmt.query([])?;
        let mut groups: Vec<Group> = Vec::new();
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            if groups.last().is_none_or(|g| g.id != id) {
                groups.push(Group { id, name: r.get(1)?, members: Vec::new() });
            }
            if let (Some(name), Some(email)) = (r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?) {
                groups.last_mut().expect("pushed above").members.push((name, email));
            }
        }
        Ok(groups)
    }

    /// Makes a group. `None` when the name is empty or another group already has it.
    pub fn add_group(&self, name: &str) -> Result<Option<i64>> {
        let name = clean_name(name);
        if name.is_empty() {
            return Ok(None);
        }
        let conn = self.conn();
        let n = conn.execute("INSERT OR IGNORE INTO contact_groups (name) VALUES (?1)", [&name])?;
        if n == 0 {
            return Ok(None);
        }
        info!("group made");
        Ok(Some(conn.last_insert_rowid()))
    }

    /// Renames a group. `false` when the name is empty or taken by another group.
    pub fn rename_group(&self, id: i64, name: &str) -> Result<bool> {
        let name = clean_name(name);
        if name.is_empty() {
            return Ok(false);
        }
        let n = self.conn().execute(
            "UPDATE OR IGNORE contact_groups SET name = ?1 WHERE id = ?2 AND NOT EXISTS
                 (SELECT 1 FROM contact_groups WHERE name = ?1 AND id <> ?2)",
            params![name, id],
        )?;
        Ok(n > 0)
    }

    pub fn delete_group(&self, id: i64) -> Result<()> {
        self.conn().execute("DELETE FROM contact_groups WHERE id = ?1", [id])?;
        info!("group removed");
        Ok(())
    }

    /// Puts an address in a group (again: the name is updated). `false` when it is
    /// not a mail address or the group is full.
    pub fn add_to_group(&self, group: i64, name: &str, email: &str) -> Result<bool> {
        let Some(email) = clean_email(email) else { return Ok(false) };
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let count: i64 =
            tx.query_row("SELECT COUNT(*) FROM contact_group_members WHERE group_id = ?1", [group], |r| r.get(0))?;
        let there: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM contact_group_members WHERE group_id = ?1 AND email = ?2)",
            params![group, email],
            |r| r.get(0),
        )?;
        if !there && count as usize >= MAX_MEMBERS {
            return Ok(false);
        }
        let n = tx.execute(
            "INSERT INTO contact_group_members (group_id, email, name)
             SELECT id, ?2, ?3 FROM contact_groups WHERE id = ?1
             ON CONFLICT (group_id, email) DO UPDATE SET name = excluded.name",
            params![group, email, clean_name(name)],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn remove_from_group(&self, group: i64, email: &str) -> Result<()> {
        self.conn().execute(
            "DELETE FROM contact_group_members WHERE group_id = ?1 AND email = ?2",
            params![group, email.trim().to_lowercase()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_addresses_are_kept() {
        assert_eq!(clean_email("  Ann@Example.ORG "), Some("ann@example.org".into()));
        for bad in [
            "",
            "ann",
            "ann@",
            "@example.org",
            "ann@localhost",
            "a@b@example.org",
            "ann @example.org",
            "Ann <ann@example.org>",
            "ann@example.org,bob@example.org",
            "ann@example..org",
            "ann@example.org.",
            "ann\r\nBcc: x@example.org",
        ] {
            assert_eq!(clean_email(bad), None, "{bad:?}");
        }
        assert_eq!(clean_name("  Ann \r\n Janssens\t"), "Ann Janssens");
        assert_eq!(clean_name(&"x".repeat(500)).chars().count(), MAX_NAME);
    }

    #[test]
    fn own_contacts_are_saved_changed_and_removed() {
        let s = Store::open_in_memory().unwrap();
        let emails =
            vec!["Ann@Example.org".to_string(), "nope".into(), "ann@example.org".into(), "a2@example.org".into()];
        let id = s.save_own_contact(None, " Ann ", &emails, 1).unwrap();
        assert_eq!(
            s.own_contact(id).unwrap(),
            Some(("Ann".into(), vec!["ann@example.org".into(), "a2@example.org".into()]))
        );
        s.save_own_contact(Some(id), "Ann J", &["a3@example.org".into()], 2).unwrap();
        assert_eq!(s.own_contact(id).unwrap(), Some(("Ann J".into(), vec!["a3@example.org".into()])));
        assert!(s.save_own_contact(Some(id + 5), "x", &[], 3).is_err(), "a contact that is gone is not made again");
        s.delete_own_contact(id).unwrap();
        assert_eq!(s.own_contact(id).unwrap(), None);
    }

    #[test]
    fn own_contacts_are_listed_and_suggested() {
        let s = Store::open_in_memory().unwrap();
        let id =
            s.save_own_contact(None, "Zoe Peeters", &["zoe@example.org".into(), "z2@example.org".into()], 1).unwrap();
        let people = s.list_people().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].own, Some(id));
        assert!(people[0].in_book());
        assert!(people[0].books.is_empty(), "not in an account's address book");
        assert_eq!(people[0].emails, vec!["zoe@example.org".to_string(), "z2@example.org".into()]);
        let found = s.suggest_addresses("zoe").unwrap();
        assert_eq!(found.len(), 2, "both addresses fit the name");
        assert!(found.iter().all(|a| a.name.as_deref() == Some("Zoe Peeters")));
    }

    #[test]
    fn groups_keep_unique_names_and_valid_members() {
        let s = Store::open_in_memory().unwrap();
        let family = s.add_group("Family").unwrap().unwrap();
        assert_eq!(s.add_group("family").unwrap(), None, "names are unique, whatever the case");
        assert_eq!(s.add_group("  ").unwrap(), None);
        let work = s.add_group("Work").unwrap().unwrap();
        assert!(!s.rename_group(work, "FAMILY").unwrap());
        assert!(s.rename_group(work, "Colleagues").unwrap());

        assert!(s.add_to_group(family, "Ann", "Ann@example.org").unwrap());
        assert!(s.add_to_group(family, "Ann Janssens", "ann@example.org").unwrap(), "again updates the name");
        assert!(s.add_to_group(family, "", "bob@example.org").unwrap());
        assert!(!s.add_to_group(family, "x", "not an address").unwrap());
        assert!(!s.add_to_group(family + 99, "x", "x@example.org").unwrap(), "no such group");
        let groups = s.groups().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Colleagues");
        assert!(groups[0].members.is_empty());
        assert_eq!(
            groups[1].members,
            vec![("Ann Janssens".into(), "ann@example.org".into()), ("".into(), "bob@example.org".into())]
        );
        s.remove_from_group(family, "BOB@example.org").unwrap();
        assert_eq!(s.groups().unwrap()[1].members.len(), 1);
        s.delete_group(family).unwrap();
        assert_eq!(s.groups().unwrap().len(), 1);
    }

    #[test]
    fn a_group_stops_at_its_limit() {
        let s = Store::open_in_memory().unwrap();
        let g = s.add_group("Big").unwrap().unwrap();
        for i in 0..MAX_MEMBERS {
            assert!(s.add_to_group(g, "", &format!("p{i}@example.org")).unwrap());
        }
        assert!(!s.add_to_group(g, "", "one-more@example.org").unwrap());
        assert!(s.add_to_group(g, "Renamed", "p0@example.org").unwrap(), "a member already in can still be renamed");
    }
}
