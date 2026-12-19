//! Contacts from address books, and address suggestions for writing mail.

use std::collections::HashMap;

use rusqlite::params;
use rustle_domain::{AccountId, Address};
use tracing::{debug, instrument};

use crate::{Result, Store};

/// A copied or moved message counts once per account. Its recipients only count
/// in Sent, which can be synchronized later than the other copies.
pub(crate) fn first_scored(
    tx: &rusqlite::Transaction<'_>,
    account: i64,
    id: Option<&str>,
    sent: bool,
) -> rusqlite::Result<bool> {
    let Some(id) = id.filter(|id| !id.trim().is_empty()) else { return Ok(true) };
    let mut remember =
        tx.prepare_cached("INSERT OR IGNORE INTO scored_mail (account_id, msg_id, sent) VALUES (?, ?, ?)")?;
    Ok(remember.execute(params![account, id, sent])? > 0)
}

/// Someone for the contacts screen: from an address book, or only seen in mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Lower case, in the order the address books give them.
    pub emails: Vec<String>,
    /// The accounts whose address book has this person. Empty: only seen in mail.
    pub books: Vec<AccountId>,
    /// How many address book entries were joined into this person (0: only seen in mail).
    pub entries: usize,
    /// The contact made in Rustle that is part of this person, if any: that one can be changed.
    pub own: Option<i64>,
    /// How much mail went back and forth: 3 per mail you sent them, 1 per mail they sent.
    pub score: i64,
}

impl Person {
    /// The name, or the first address when there is no name.
    pub fn label(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() { self.emails.first().map(String::as_str).unwrap_or("") } else { name }
    }

    pub fn in_book(&self) -> bool {
        !self.books.is_empty() || self.own.is_some()
    }
}

/// One entry of an address book, as stored.
struct Card {
    /// The account whose address book has it; `None` for a contact made in Rustle.
    account: Option<AccountId>,
    own: Option<i64>,
    name: String,
    emails: Vec<String>,
}

/// The words of a name in lower case: "Peeters, Jan" gives `jan` and `peeters`.
/// Empty for no name and for an address used as a name.
fn name_words(name: &str) -> Vec<String> {
    if name.contains('@') {
        return Vec::new();
    }
    let mut words: Vec<String> = name
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect();
    words.sort();
    words.dedup();
    words
}

/// Two words mean the same part of a name: equal, or one is the first letter of the other ("J." and "Jan").
fn same_word(a: &str, b: &str) -> bool {
    a == b || (a.chars().count() == 1 && b.starts_with(a)) || (b.chars().count() == 1 && a.starts_with(b))
}

/// Can two entries with the same address be one person? Yes when a name is missing, or when
/// every word of the shorter name is in the longer one ("Jan" and "Jan Peeters"). Two full,
/// different names on one address (colleagues sharing info@…) stay apart.
fn names_fit(a: &[String], b: &[String]) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short.iter().all(|w| long.iter().any(|l| same_word(w, l)))
}

/// Join address book entries that are the same person: the same address with names that fit,
/// or the same full name (two words or more, in any order). Nothing is thrown away: the
/// joined person keeps every address. The order of the first entries stays.
fn join_duplicates(cards: Vec<Card>) -> Vec<Person> {
    fn root(parent: &mut [usize], mut ix: usize) -> usize {
        while parent[ix] != ix {
            parent[ix] = parent[parent[ix]];
            ix = parent[ix];
        }
        ix
    }
    let words: Vec<Vec<String>> = cards.iter().map(|c| name_words(&c.name)).collect();
    let mut parent: Vec<usize> = (0..cards.len()).collect();
    // Per head: the entries joined so far.
    let mut members: Vec<Vec<usize>> = (0..cards.len()).map(|ix| vec![ix]).collect();
    let mut join = |parent: &mut [usize], a: usize, b: usize, check_names: bool| {
        let (a, b) = (root(parent, a), root(parent, b));
        if a == b {
            return;
        }
        // An entry without a name must not glue two different named people together.
        if check_names && !members[a].iter().all(|x| members[b].iter().all(|y| names_fit(&words[*x], &words[*y]))) {
            return;
        }
        // The earliest entry stays the head, so the order of the list does not jump.
        let (head, tail) = (a.min(b), a.max(b));
        parent[tail] = head;
        let moved = std::mem::take(&mut members[tail]);
        members[head].extend(moved);
    };
    let mut by_email: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (ix, card) in cards.iter().enumerate() {
        // Every editable card has its own identity, even when two people share a name or address.
        if card.own.is_some() {
            continue;
        }
        if words[ix].len() >= 2 {
            match by_name.entry(words[ix].join(" ")) {
                std::collections::hash_map::Entry::Occupied(first) => join(&mut parent, ix, *first.get(), false),
                std::collections::hash_map::Entry::Vacant(free) => {
                    free.insert(ix);
                }
            }
        }
        for email in &card.emails {
            let same = by_email.entry(email.as_str()).or_default();
            for other in same.iter() {
                join(&mut parent, ix, *other, true);
            }
            same.push(ix);
        }
    }
    let mut place: HashMap<usize, usize> = HashMap::new();
    let mut people: Vec<Person> = Vec::new();
    // The fullest name wins: most words, then one without a comma, then the first.
    let mut best: Vec<(usize, bool)> = Vec::new();
    for (ix, card) in cards.into_iter().enumerate() {
        let head = root(&mut parent, ix);
        let rank = (words[ix].len(), !card.name.contains(','));
        match place.get(&head) {
            Some(at) => {
                let p = &mut people[*at];
                for email in card.emails {
                    if !p.emails.contains(&email) {
                        p.emails.push(email);
                    }
                }
                if let Some(account) = card.account
                    && !p.books.contains(&account)
                {
                    p.books.push(account);
                }
                p.entries += 1;
                if rank > best[*at] {
                    best[*at] = rank;
                    p.name = card.name;
                }
            }
            None => {
                place.insert(head, people.len());
                best.push(rank);
                people.push(Person {
                    name: card.name,
                    emails: card.emails,
                    books: card.account.into_iter().collect(),
                    entries: 1,
                    score: 0,
                    own: card.own,
                });
            }
        }
    }
    people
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
        if sources.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn();
        let tx = crate::write_tx(&mut conn)?;
        let mut n = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM contacts WHERE account_id = ?1 AND source = ?2")?;
            for s in sources {
                n += stmt.execute(params![account.0, s])?;
            }
        }
        tx.commit()?;
        Ok(n)
    }

    /// Everybody Rustle knows, sorted by name: the address books of all accounts,
    /// then people only seen in mail. Address book entries that are the same person
    /// (see `join_duplicates`) are listed once, with all their addresses.
    #[instrument(skip_all)]
    pub fn list_people(&self) -> Result<Vec<Person>> {
        self.people_in(None)
    }

    /// Select an account before joining cards so a private address cannot enter a work address book.
    pub fn people_in(&self, account: Option<AccountId>) -> Result<Vec<Person>> {
        let conn = self.conn();
        let mut cards: Vec<Card> = Vec::new();
        {
            // Address books first, then the contacts made in Rustle (account NULL).
            let mut stmt = conn.prepare(
                "SELECT 0, c.id, c.account_id, c.name, lower(e.email), e.rowid FROM contacts c
                   JOIN contact_emails e ON e.contact_id = c.id
                 UNION ALL
                 SELECT 1, o.id, NULL, o.name, lower(e.email), e.rowid FROM own_contacts o
                   JOIN own_contact_emails e ON e.contact_id = o.id
                 ORDER BY 1, 2, 6",
            )?;
            let mut rows = stmt.query([])?;
            let mut last: Option<(i64, i64)> = None;
            while let Some(r) = rows.next()? {
                let (kind, id, account, name, email): (i64, i64, Option<i64>, String, String) =
                    (r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?);
                match cards.last_mut() {
                    Some(card) if last == Some((kind, id)) => {
                        if !card.emails.contains(&email) {
                            card.emails.push(email);
                        }
                    }
                    _ => cards.push(Card {
                        account: account.map(AccountId),
                        own: (kind == 1).then_some(id),
                        name,
                        emails: vec![email],
                    }),
                }
                last = Some((kind, id));
            }
        }
        if let Some(id) = account {
            cards.retain(|c| c.account == Some(id));
            let mut people = join_duplicates(cards);
            people.sort_by_cached_key(|p| (p.label().to_lowercase(), p.emails.first().cloned().unwrap_or_default()));
            return Ok(people);
        }
        let entries = cards.len();
        let mut people = join_duplicates(cards);
        debug!(entries, people = people.len(), "address book entries joined into people");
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
                AND lower(email) NOT IN (
                    SELECT lower(j.value ->> 'email') FROM accounts a,
                           json_each(CASE WHEN json_valid(a.aliases) THEN a.aliases ELSE '[]' END) j
                     WHERE j.value ->> 'email' IS NOT NULL)
              GROUP BY lower(email)",
        )?;
        let known = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (email, name, score) in known {
            match by_email.get(&email) {
                Some(ix) => people[*ix].score += score,
                None => {
                    people.push(Person { name, emails: vec![email], books: Vec::new(), entries: 0, score, own: None })
                }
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
                 SELECT o.name, lower(e.email), 1000000, 1
                   FROM own_contacts o JOIN own_contact_emails e ON e.contact_id = o.id
                 UNION ALL
                 SELECT name, email, score, 0 FROM known_addresses
             )
             SELECT MAX(CASE WHEN book = 1 THEN NULLIF(trim(name), '') END),
                    MAX(NULLIF(trim(name), '')),
                    email,
                    SUM(weight) AS score
               FROM seen
              WHERE email LIKE '%@%'
                AND (?2 OR email LIKE ?1 ESCAPE '\\' OR lower(name) LIKE ?1 ESCAPE '\\')
                AND email NOT IN (SELECT lower(email) FROM accounts)
                AND email NOT IN (
                    SELECT lower(j.value ->> 'email') FROM accounts a,
                           json_each(CASE WHEN json_valid(a.aliases) THEN a.aliases ELSE '[]' END) j
                     WHERE j.value ->> 'email' IS NOT NULL)
              GROUP BY email
              ORDER BY score DESC, email",
        )?;
        // SQLite's lower() only folds ASCII. Check accented queries with Rust's Unicode
        // case conversion before applying the suggestion limit.
        let unicode = !q.is_ascii();
        let rows = stmt
            .query_map(params![like, unicode], |r| {
                let book: Option<String> = r.get(0)?;
                let any: Option<String> = r.get(1)?;
                Ok(Address {
                    name: book.or(any).map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
                    email: r.get(2)?,
                })
            })?
            .filter(|row| match row {
                Ok(a) if unicode => {
                    a.email.to_lowercase().contains(&q)
                        || a.name.as_ref().is_some_and(|n| n.to_lowercase().contains(&q))
                }
                _ => true,
            })
            .take(MAX_SUGGESTIONS)
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use rustle_domain::{Flags, FolderRole, MessageHeaders};

    #[test]
    fn label_copies_and_uid_changes_do_not_inflate_suggestions() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.net")).unwrap();
        let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let archive = store.upsert_folder(account, "Archive", Some("/"), None).unwrap();
        let alias = Address { name: None, email: "work@example.net".into() };
        store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
        let mail = |uid: u32| MessageHeaders {
            uid,
            subject: "Lunch".into(),
            from: Some(Address { name: Some("Élodie".into()), email: "friend@example.org".into() }),
            to: vec![alias.clone()],
            date: 1,
            flags: Flags::default(),
            size: 12,
            message_id_header: Some("<lunch@example.org>".into()),
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[mail(1)]).unwrap();
        store.upsert_messages(archive, &[mail(100)]).unwrap();
        store.delete_uids(inbox, &[1]).unwrap();
        store.delete_uids(archive, &[100]).unwrap();
        store.upsert_messages(inbox, &[mail(2)]).unwrap();
        assert_eq!(store.list_people().unwrap()[0].score, 1);
        assert_eq!(store.suggest_addresses("élodie").unwrap()[0].email, "friend@example.org");
        store.upsert_contact(account, "alias", "e", "Work", std::slice::from_ref(&alias.email)).unwrap();
        assert!(store.suggest_addresses("work").unwrap().is_empty());
    }
}
