//! Contacts and groups made in Rustle. They live on this PC only: the address
//! books of Google, Outlook and CardDAV servers stay read-only.

use std::collections::HashMap;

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
    /// (name, address) with the exact spelling stored in older groups.
    pub members: Vec<(String, String)>,
    /// Addresses linked to a local card, keyed by their stored spelling.
    pub linked: HashMap<String, i64>,
    /// Addresses carried over from versions that could guess the wrong contact.
    pub unconfirmed: Vec<String>,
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

/// Update a linked address only for an unambiguous one-for-one replacement.
/// Standalone addresses and contacts with the same name are independent.
fn update_memberships(tx: &rusqlite::Transaction<'_>, id: i64, name: &str, kept: &[String]) -> Result<()> {
    let n = tx.execute("UPDATE contact_group_members SET name = ?1 WHERE contact_id = ?2", params![name, id])?;
    if n == 0 {
        return Ok(());
    }
    let mut stmt = tx.prepare("SELECT DISTINCT rustle_lower(email) FROM own_contact_emails WHERE contact_id = ?1")?;
    let old = stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
    let added: Vec<_> = kept.iter().filter(|e| !old.contains(e)).collect();
    let removed: Vec<_> = old.iter().filter(|e| !kept.contains(e)).collect();
    for email in &removed {
        let linked: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM contact_group_members WHERE contact_id = ?1 AND rustle_lower(email) = ?2)",
            params![id, email],
            |r| r.get(0),
        )?;
        if !linked {
            continue;
        }
        if added.is_empty() {
            tx.execute(
                "DELETE FROM contact_group_members WHERE contact_id = ?1 AND rustle_lower(email) = ?2",
                params![id, email],
            )?;
        } else if removed.len() == 1 && added.len() == 1 {
            // A linked contact can catch up with an address already typed into the same group.
            // Never take over a fixed address, another card or a pending review.
            let conflict: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM contact_group_members
                 WHERE email = ?3 AND (contact_id IS NOT NULL OR needs_review != 0 OR fixed_address != 0)
                   AND group_id IN (SELECT group_id FROM contact_group_members
                                  WHERE contact_id = ?1 AND rustle_lower(email) = ?2))",
                params![id, email, added[0]],
                |r| r.get(0),
            )?;
            if conflict {
                return Err(crate::StoreError::InvalidInput(
                    "The new address is fixed, linked or awaiting review. Check it in Groups first.",
                ));
            }
            tx.execute(
                "DELETE FROM contact_group_members WHERE email = ?3
                   AND contact_id IS NULL AND needs_review = 0 AND fixed_address = 0
                   AND group_id IN (SELECT group_id FROM contact_group_members
                                  WHERE contact_id = ?1 AND rustle_lower(email) = ?2)",
                params![id, email, added[0]],
            )?;
            // An upgraded group can contain several spellings following this same card.
            // Keep one of those rows per group before moving it to the new address.
            tx.execute(
                "DELETE FROM contact_group_members WHERE contact_id = ?1 AND rustle_lower(email) = ?2
                   AND (group_id, email) NOT IN (
                       SELECT group_id, MIN(email) FROM contact_group_members
                       WHERE contact_id = ?1 AND rustle_lower(email) = ?2 GROUP BY group_id
                   )",
                params![id, email],
            )?;
            tx.execute(
                "UPDATE contact_group_members SET email = ?3 WHERE contact_id = ?1 AND rustle_lower(email) = ?2",
                params![id, email, added[0]],
            )?;
        } else {
            return Err(crate::StoreError::InvalidInput("Change grouped addresses one at a time."));
        }
    }
    Ok(())
}

fn group_name_taken(tx: &rusqlite::Transaction<'_>, name: &str, except: Option<i64>) -> Result<bool> {
    let name = name.to_lowercase();
    let mut stmt = tx.prepare("SELECT name FROM contact_groups WHERE id IS NOT ?1")?;
    let mut rows = stmt.query([except])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(0)?.to_lowercase() == name {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Store {
    /// Adds a contact (`id` None) or replaces its name and addresses. Addresses that
    /// are not mail addresses are left out; the caller checks them first.
    #[instrument(skip_all, fields(new = id.is_none()))]
    pub fn save_own_contact(&self, id: Option<i64>, name: &str, emails: &[String], now: i64) -> Result<i64> {
        if name.trim().chars().count() > MAX_NAME {
            return Err(crate::StoreError::InvalidInput("Use at most 200 characters for the contact name."));
        }
        let name = clean_name(name);
        let mut kept: Vec<String> = Vec::new();
        for e in emails.iter().filter_map(|e| clean_email(e)) {
            if !kept.contains(&e) {
                if kept.len() == MAX_EMAILS {
                    return Err(crate::StoreError::InvalidInput("Use at most 20 addresses per contact."));
                }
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
                update_memberships(&tx, id, &name, &kept)?;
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
            "SELECT g.id, g.name, m.name, m.email, m.needs_review, m.contact_id FROM contact_groups g
               LEFT JOIN contact_group_members m ON m.group_id = g.id
              ORDER BY g.name COLLATE NOCASE, g.id, m.email",
        )?;
        let mut rows = stmt.query([])?;
        let mut groups: Vec<Group> = Vec::new();
        while let Some(r) = rows.next()? {
            let id: i64 = r.get(0)?;
            if groups.last().is_none_or(|g| g.id != id) {
                groups.push(Group {
                    id,
                    name: r.get(1)?,
                    members: Vec::new(),
                    linked: HashMap::new(),
                    unconfirmed: Vec::new(),
                });
            }
            if let (Some(name), Some(email)) = (r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?) {
                let group = groups.last_mut().expect("pushed above");
                if r.get::<_, bool>(4)? {
                    group.unconfirmed.push(email.clone());
                }
                if let Some(contact) = r.get::<_, Option<i64>>(5)? {
                    group.linked.insert(email.clone(), contact);
                }
                group.members.push((name, email));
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
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        if group_name_taken(&tx, &name, None)? {
            return Ok(None);
        }
        tx.execute("INSERT INTO contact_groups (name) VALUES (?1)", [&name])?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        info!("group made");
        Ok(Some(id))
    }

    /// Renames a group. `false` when the name is empty or taken by another group.
    pub fn rename_group(&self, id: i64, name: &str) -> Result<bool> {
        let name = clean_name(name);
        if name.is_empty() {
            return Ok(false);
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        if group_name_taken(&tx, &name, Some(id))? {
            return Ok(false);
        }
        let n = tx.execute("UPDATE contact_groups SET name = ?1 WHERE id = ?2", params![name, id])?;
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn delete_group(&self, id: i64) -> Result<()> {
        self.conn().execute("DELETE FROM contact_groups WHERE id = ?1", [id])?;
        info!("group removed");
        Ok(())
    }

    /// A repeated address updates an independent name. A linked member must
    /// be removed explicitly before the same address can be used independently.
    pub fn add_to_group(&self, group: i64, name: &str, email: &str) -> Result<bool> {
        self.put_member(group, None, name, email)
    }

    pub fn add_contact_to_group(&self, group: i64, contact: i64, email: &str) -> Result<bool> {
        self.put_member(group, Some(contact), "", email)
    }

    fn put_member(&self, group: i64, contact: Option<i64>, name: &str, email: &str) -> Result<bool> {
        let Some(normalized) = clean_email(email) else { return Ok(false) };
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let count: i64 =
            tx.query_row("SELECT COUNT(*) FROM contact_group_members WHERE group_id = ?1", [group], |r| r.get(0))?;
        // A legacy spelling may coexist with its lowercase form. Review the
        // exact row the user chose without changing the other address.
        let existing: Option<(String, Option<i64>, bool)> = tx
            .query_row(
                "SELECT email, contact_id, fixed_address FROM contact_group_members
                  WHERE group_id = ?1 AND email IN (?2, ?3) ORDER BY email = ?2 DESC LIMIT 1",
                params![group, email.trim(), normalized],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if contact.is_some() && matches!(existing, Some((_, _, true))) {
            return Err(crate::StoreError::InvalidInput(
                "This address is fixed. Remove it from the group first to follow a contact.",
            ));
        }
        if let Some((_, Some(owner), _)) = existing
            && contact != Some(owner)
        {
            return Err(crate::StoreError::InvalidInput(
                "This address follows a contact. Remove it from the group first to change the link.",
            ));
        }
        if existing.is_none() && count as usize >= MAX_MEMBERS {
            return Ok(false);
        }
        let name = match contact {
            Some(id) => tx.query_row(
                "SELECT c.name FROM own_contacts c JOIN own_contact_emails e ON e.contact_id = c.id
                 WHERE c.id = ?1 AND rustle_lower(e.email) = ?2",
                params![id, normalized],
                |r| r.get::<_, String>(0),
            )?,
            None => clean_name(name),
        };
        let email = existing.map_or(normalized, |(stored, _, _)| stored);
        let n = tx.execute(
            "INSERT INTO contact_group_members (group_id, email, name, contact_id)
             SELECT id, ?2, ?3, ?4 FROM contact_groups WHERE id = ?1
             ON CONFLICT (group_id, email) DO UPDATE SET
                 name = excluded.name, contact_id = excluded.contact_id, needs_review = 0",
            params![group, email, name, contact],
        )?;
        tx.commit()?;
        Ok(n > 0)
    }

    /// Keep a legacy entry independent. A stale click must never detach a newly linked contact.
    pub fn keep_group_address(&self, group: i64, email: &str) -> Result<()> {
        self.conn().execute(
            "UPDATE contact_group_members SET needs_review = 0, fixed_address = 1
              WHERE group_id = ?1 AND email = ?2 AND needs_review = 1 AND contact_id IS NULL",
            params![group, email],
        )?;
        Ok(())
    }

    /// Prefer the exact stored address. A legacy spelling and a normalized address may coexist.
    pub fn remove_from_group(&self, group: i64, email: &str) -> Result<()> {
        let email = email.trim();
        let (stored, contact) = self.conn().query_row(
            "SELECT email, contact_id FROM contact_group_members
              WHERE group_id = ?1 AND email IN (?2, ?3) ORDER BY email = ?2 DESC LIMIT 1",
            params![group, email, email.to_lowercase()],
            |r| Ok((r.get::<_, String>(0)?, r.get(1)?)),
        )?;
        self.remove_group_member(group, &stored, contact)
    }

    /// The button belongs to the exact address and card displayed when it was drawn.
    pub fn remove_group_member(&self, group: i64, email: &str, contact: Option<i64>) -> Result<()> {
        let removed = self.conn().execute(
            "DELETE FROM contact_group_members WHERE group_id = ?1 AND email = ?2 AND contact_id IS ?3",
            params![group, email, contact],
        )?;
        if removed == 0 {
            return Err(crate::StoreError::InvalidInput("The group changed. Check this address again."));
        }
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
    fn saving_too_many_addresses_or_a_long_name_keeps_the_old_contact() {
        let s = Store::open_in_memory().unwrap();
        let old = vec!["ann@example.org".to_string()];
        let id = s.save_own_contact(None, "Ann", &old, 1).unwrap();
        let many: Vec<_> = (0..=MAX_EMAILS).map(|i| format!("p{i}@example.org")).collect();
        assert!(s.save_own_contact(Some(id), "New", &many, 2).is_err());
        assert!(s.save_own_contact(Some(id), &"é".repeat(MAX_NAME + 1), &old, 3).is_err());
        assert_eq!(s.own_contact(id).unwrap(), Some(("Ann".into(), old)));
    }

    #[test]
    fn upgrading_preserves_group_addresses_until_the_owner_confirms_each_link() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for migration in &crate::MIGRATIONS[..36] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "PRAGMA user_version = 36;
             INSERT INTO own_contacts (id, name, created_at) VALUES (1, 'Ann', 1), (2, 'Bob', 1), (3, 'Chris', 1);
             INSERT INTO own_contact_emails (contact_id, email) VALUES
                (1, 'ann@example.org'), (2, 'team@example.org'), (3, 'team@example.org');
             INSERT INTO contact_groups (id, name) VALUES (1, 'Family'), (2, 'Friends');
             INSERT INTO contact_group_members (group_id, email, name) VALUES
                (1, 'ann@example.org', 'Ann'), (1, 'team@example.org', ''), (2, 'team@example.org', 'Bob');",
        )
        .unwrap();
        let store = Store::init(conn).unwrap();
        let groups = store.groups().unwrap();
        assert_eq!(groups[0].unconfirmed, ["ann@example.org", "team@example.org"]);
        assert_eq!(groups[1].unconfirmed, ["team@example.org"]);

        // Even a perfect name/address match may have been typed independently.
        store.save_own_contact(Some(1), "Anna", &["other@example.org".into()], 2).unwrap();
        store.delete_own_contact(1).unwrap();
        assert_eq!(store.groups().unwrap(), groups);
        store.keep_group_address(1, "ann@example.org").unwrap();
        assert!(store.add_contact_to_group(1, 3, "team@example.org").unwrap());
        store.save_own_contact(Some(3), "Chris", &["new@example.org".into()], 2).unwrap();
        let after = store.groups().unwrap();
        assert!(after[0].unconfirmed.is_empty());
        assert_eq!(after[0].members[0], ("Ann".to_string(), "ann@example.org".to_string()));
        assert_eq!(after[0].members[1], ("Chris".to_string(), "new@example.org".to_string()));
        assert_eq!(after[1], groups[1], "the other group still needs its own decision");
    }

    #[test]
    fn a_fixed_address_survives_a_collision_with_a_followed_contact() {
        // Review after upgrading from 45, or upgrade a choice already saved in 53.
        for version in [45, 53] {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            for migration in &crate::MIGRATIONS[..version] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", version as u32).unwrap();
            conn.execute_batch(
                "INSERT INTO own_contacts (id, name, created_at) VALUES (1, 'Ann', 1), (2, 'Bob', 1);
                 INSERT INTO own_contact_emails (contact_id, email) VALUES
                    (1, 'ann@example.org'), (2, 'team@example.org');
                 INSERT INTO contact_groups (id, name) VALUES (1, 'Family');
                 INSERT INTO contact_group_members (group_id, email, name, contact_id) VALUES
                    (1, 'ann@example.org', 'Ann', 1), (1, 'team@example.org', 'Team', NULL);",
            )
            .unwrap();
            let store = Store::init(conn).unwrap();
            if version == 45 {
                assert!(store.add_contact_to_group(1, 1, "ann@example.org").unwrap());
                store.keep_group_address(1, "team@example.org").unwrap();
            }
            let before = store.groups().unwrap();
            assert!(before[0].unconfirmed.is_empty());
            assert!(store.add_contact_to_group(1, 2, "team@example.org").is_err(), "stale Follow");
            let result = store.save_own_contact(Some(1), "Anna", &["team@example.org".into()], 2);
            assert!(matches!(result, Err(crate::StoreError::InvalidInput(_))));
            assert_eq!(store.groups().unwrap(), before);
            assert_eq!(store.own_contact(1).unwrap(), Some(("Ann".into(), vec!["ann@example.org".into()])));

            store.save_own_contact(Some(1), "Anna", &["last@example.org".into()], 3).unwrap();
            let ann = ("Anna".to_string(), "last@example.org".to_string());
            let team = ("Team".to_string(), "team@example.org".to_string());
            assert_eq!(store.groups().unwrap()[0].members, [ann, team]);
        }
    }

    #[test]
    fn only_a_linked_group_member_follows_the_contact() {
        let s = Store::open_in_memory().unwrap();
        let id = s.save_own_contact(None, "Ann", &["old@example.org".into()], 1).unwrap();
        let linked = s.add_group("Family").unwrap().unwrap();
        let separate = s.add_group("Work").unwrap().unwrap();
        assert!(s.add_contact_to_group(linked, id, "old@example.org").unwrap());
        assert!(s.add_to_group(separate, "Other", "old@example.org").unwrap());
        s.save_own_contact(Some(id), "Ann J", &["new@example.org".into()], 2).unwrap();
        let groups = s.groups().unwrap();
        assert_eq!(groups[0].members, [("Ann J".to_string(), "new@example.org".to_string())]);
        assert_eq!(groups[1].members, [("Other".to_string(), "old@example.org".to_string())]);
        s.delete_own_contact(id).unwrap();
        let groups = s.groups().unwrap();
        assert!(groups[0].members.is_empty());
        assert_eq!(groups[1].members.len(), 1);
    }

    #[test]
    fn retyping_a_group_address_cannot_detach_an_existing_contact() {
        let s = Store::open_in_memory().unwrap();
        let card = s.save_own_contact(None, "Ann", &["old@example.org".into()], 1).unwrap();
        let group = s.add_group("Family").unwrap().unwrap();
        assert!(s.add_contact_to_group(group, card, "old@example.org").unwrap());
        assert!(s.add_to_group(group, "Different name", "OLD@example.org").is_err());
        assert_eq!(s.groups().unwrap()[0].members[0].0, "Ann");
        s.save_own_contact(Some(card), "Ann", &["new@example.org".into()], 2).unwrap();
        assert_eq!(s.groups().unwrap()[0].members[0].1, "new@example.org");
        s.delete_own_contact(card).unwrap();
        assert!(s.groups().unwrap()[0].members.is_empty());
    }

    #[test]
    fn updating_a_grouped_address_merges_only_a_duplicate_in_the_same_group() {
        let s = Store::open_in_memory().unwrap();
        let card = s.save_own_contact(None, "Ann", &["old@example.org".into()], 1).unwrap();
        let friends = s.add_group("Friends").unwrap().unwrap();
        let work = s.add_group("Work").unwrap().unwrap();
        assert!(s.add_contact_to_group(friends, card, "old@example.org").unwrap());
        for group in [friends, work] {
            assert!(s.add_to_group(group, "Fixed", "new@example.org").unwrap());
        }
        s.save_own_contact(Some(card), "Ann", &["new@example.org".into()], 2).unwrap();
        let groups = s.groups().unwrap();
        assert_eq!(groups[0].members, [("Ann".to_string(), "new@example.org".to_string())]);
        s.save_own_contact(Some(card), "Ann", &["last@example.org".into()], 3).unwrap();
        let groups = s.groups().unwrap();
        assert_eq!(groups[0].members[0].1, "last@example.org");
        assert_eq!(groups[1].members, [("Fixed".to_string(), "new@example.org".to_string())]);
    }

    #[test]
    fn changing_an_address_cannot_take_over_another_linked_card() {
        let s = Store::open_in_memory().unwrap();
        let a = s.save_own_contact(None, "Ann", &["a@example.org".into()], 1).unwrap();
        let b = s.save_own_contact(None, "Bob", &["b@example.org".into()], 2).unwrap();
        let group = s.add_group("Friends").unwrap().unwrap();
        assert!(s.add_contact_to_group(group, a, "a@example.org").unwrap());
        assert!(s.add_contact_to_group(group, b, "b@example.org").unwrap());
        let before = s.groups().unwrap();
        let err = s.save_own_contact(Some(a), "Ann", &["b@example.org".into()], 3).unwrap_err();
        assert!(matches!(err, crate::StoreError::InvalidInput(_)));
        assert_eq!(s.groups().unwrap(), before);
        assert_eq!(s.own_contact(a).unwrap().unwrap().1, ["a@example.org"]);
    }

    #[test]
    fn group_names_compare_unicode_case_on_create_and_rename() {
        let s = Store::open_in_memory().unwrap();
        s.add_group("Équipe").unwrap().unwrap();
        assert_eq!(s.add_group("équipe").unwrap(), None);
        let work = s.add_group("Work").unwrap().unwrap();
        assert!(!s.rename_group(work, "ÉQUIPE").unwrap());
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

    #[test]
    fn a_stale_group_button_cannot_remove_another_cards_link() {
        let s = Store::open_in_memory().unwrap();
        let group = s.add_group("Team").unwrap().unwrap();
        let email = "shared@example.org";
        let ann = s.save_own_contact(None, "Ann", &[email.into()], 1).unwrap();
        let bob = s.save_own_contact(None, "Bob", &[email.into()], 2).unwrap();
        assert!(s.add_contact_to_group(group, ann, email).unwrap());
        assert!(s.remove_group_member(group, email, Some(bob)).is_err());
        assert!(s.remove_group_member(group, email, None).is_err());
        assert_eq!(s.groups().unwrap()[0].linked[email], ann);
        s.remove_group_member(group, email, Some(ann)).unwrap();
        assert!(s.groups().unwrap()[0].members.is_empty());
    }

    #[test]
    fn removing_a_legacy_group_member_uses_the_stored_unicode_spelling() {
        let s = Store::open_in_memory().unwrap();
        let group = s.add_group("Team").unwrap().unwrap();
        let legacy = "team@mÜller.de";
        s.conn()
            .execute(
                "INSERT INTO contact_group_members (group_id, email, needs_review) VALUES (?1, ?2, 1)",
                params![group, legacy],
            )
            .unwrap();
        assert!(s.add_to_group(group, "New", "team@müller.de").unwrap());
        s.remove_from_group(group, legacy).unwrap();
        let groups = s.groups().unwrap();
        assert_eq!(groups[0].members, [("New".into(), "team@müller.de".into())]);
        assert!(groups[0].unconfirmed.is_empty());
        assert!(s.remove_from_group(group, "gone@example.org").is_err());
    }

    #[test]
    fn following_a_legacy_unicode_address_updates_the_reviewed_row() {
        let store = Store::open_in_memory().unwrap();
        let group = store.add_group("Team").unwrap().unwrap();
        let legacy = "team@mÜller.de";
        let id = store.save_own_contact(None, "Alex", &[legacy.into()], 1).unwrap();
        store.conn().execute("UPDATE own_contact_emails SET email = ?1", [legacy]).unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO contact_group_members (group_id, email, needs_review) VALUES (?1, ?2, 1)",
                params![group, legacy],
            )
            .unwrap();
        assert!(store.add_contact_to_group(group, id, legacy).unwrap());
        let groups = store.groups().unwrap();
        assert!(groups[0].unconfirmed.is_empty());
        assert_eq!(groups[0].members.len(), 1);
        assert_eq!(groups[0].linked.get(&groups[0].members[0].1), Some(&id));
        store.save_own_contact(Some(id), "Alex", &["new@example.org".into()], 2).unwrap();
        assert_eq!(store.groups().unwrap()[0].members, [("Alex".into(), "new@example.org".into())]);
    }

    #[test]
    fn following_both_spellings_keeps_one_group_member_when_the_card_changes() {
        let store = Store::open_in_memory().unwrap();
        let group = store.add_group("Team").unwrap().unwrap();
        let other_group = store.add_group("Other").unwrap().unwrap();
        let legacy = "team@mÜller.de";
        let normal = "team@müller.de";
        let id = store.save_own_contact(None, "Alex", &[normal.into()], 1).unwrap();
        for group in [group, other_group] {
            store
                .conn()
                .execute(
                    "INSERT INTO contact_group_members (group_id, email, needs_review) VALUES (?1, ?2, 1)",
                    params![group, legacy],
                )
                .unwrap();
        }
        store.keep_group_address(other_group, legacy).unwrap();
        assert!(store.add_contact_to_group(group, id, normal).unwrap());
        assert!(store.add_contact_to_group(group, id, legacy).unwrap());
        store.save_own_contact(Some(id), "Alex Updated", &["new@example.org".into()], 2).unwrap();

        let groups = store.groups().unwrap();
        let team = groups.iter().find(|g| g.id == group).unwrap();
        assert!(team.unconfirmed.is_empty());
        assert_eq!(team.members, [("Alex Updated".into(), "new@example.org".into())]);
        assert_eq!(team.linked.get("new@example.org"), Some(&id));
        let other = groups.iter().find(|g| g.id == other_group).unwrap();
        assert_eq!(other.members, [(String::new(), legacy.into())]);
        assert!(other.linked.is_empty());
        assert_eq!(store.own_contact(id).unwrap().unwrap().1, ["new@example.org"]);
    }
}
