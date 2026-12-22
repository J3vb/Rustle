//! Contacts from address books, and address suggestions for writing mail.

use std::collections::HashMap;

use aws_lc_rs::digest::{SHA256, digest};
use rusqlite::params;
use rusqlite::types::Value;
use rustle_domain::{AccountId, Address};
use tracing::{debug, instrument};

use crate::{Result, Store};

/// Never include the folder, flags or UID. A move can change all three. Binary
/// fingerprints cannot collide with a literal Message-ID (stored as SQLite text).
pub(crate) fn score_key(
    id: Option<&str>,
    subject: &str,
    from: Option<&Address>,
    to_json: &str,
    date: i64,
    size: i64,
) -> Value {
    if let Some(id) = id.filter(|id| !id.trim().is_empty()) {
        return Value::Text(id.to_owned());
    }
    let bytes = serde_json::to_vec(&(subject, from, to_json, date, size)).expect("serializable headers");
    Value::Blob(digest(&SHA256, &bytes).as_ref().to_vec())
}

/// Share the same sender and recipient scoring rules between sync and upgrades.
pub(crate) struct Scores<'a> {
    seen: rusqlite::Statement<'a>,
    person: rusqlite::Statement<'a>,
}

impl<'a> Scores<'a> {
    pub(crate) fn new(tx: &'a rusqlite::Transaction<'_>) -> rusqlite::Result<Self> {
        let seen = tx.prepare("INSERT OR IGNORE INTO scored_mail (account_id, msg_id, sent) VALUES (?, ?, ?)")?;
        let person = tx.prepare(
            "INSERT INTO known_addresses (account_id, email, name, score)
             SELECT ?1, ?2, NULLIF(trim(?3), ''), ?4 WHERE ?2 LIKE '%@%'
             ON CONFLICT (account_id, email) DO UPDATE SET
                score = score + excluded.score, name = COALESCE(excluded.name, name)",
        )?;
        Ok(Self { seen, person })
    }

    pub(crate) fn count(
        &mut self,
        account: i64,
        key: &Value,
        sent: bool,
        from: Option<&Address>,
        recipients: &[Address],
    ) -> rusqlite::Result<()> {
        if let Some(from) = from
            && self.seen.execute(params![account, key, false])? > 0
        {
            self.person.execute(params![account, from.email.to_lowercase(), from.name, 1])?;
        }
        // A Sent copy can arrive after an Inbox or Archive copy.
        if sent && self.seen.execute(params![account, key, true])? > 0 {
            for to in recipients {
                self.person.execute(params![account, to.email.to_lowercase(), to.name, 3])?;
            }
        }
        Ok(())
    }
}

/// Migration 46. Stream headers in insertion order, keeping old addresses even
/// when their mail has disappeared. Only surviving mail contributes to ranking.
pub(crate) fn rebuild_scores(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    {
        let mut scores = Scores::new(tx)?;
        let mut stmt = tx.prepare(
            "SELECT f.account_id, f.role IS 'sent', m.message_id_header, m.subject, m.from_email,
                    m.from_name, m.to_json, m.date, m.size
               FROM messages m JOIN folders f ON m.folder_id = f.id ORDER BY m.id",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let sent: bool = row.get(1)?;
            let id: Option<String> = row.get(2)?;
            let subject: String = row.get(3)?;
            let name = row.get(5)?;
            let from = row.get::<_, Option<String>>(4)?.map(|email| Address { name, email });
            let to_json: String = row.get(6)?;
            let to = if sent { serde_json::from_str::<Vec<Address>>(&to_json).unwrap_or_default() } else { Vec::new() };
            let key = score_key(id.as_deref(), &subject, from.as_ref(), &to_json, row.get(7)?, row.get(8)?);
            scores.count(row.get(0)?, &key, sent, from.as_ref(), &to)?;
        }
    }
    // Keep deduplication history for messages that have since been deleted.
    tx.execute_batch(
        "INSERT OR IGNORE INTO scored_mail SELECT account_id, msg_id, sent FROM prior_scored_mail;
         DROP TABLE prior_scored_mail;",
    )?;
    Ok(())
}

/// Someone for the contacts screen: from an address book, or only seen in mail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    /// Lower case, in the order the address books give them.
    pub emails: Vec<String>,
    /// The accounts whose address book has this person. Empty: only seen in mail.
    pub books: Vec<AccountId>,
    /// Original server card identifiers, retained across edits and when several cards join.
    pub sources: Vec<(AccountId, String)>,
    /// For people in several books only. A shared address can occur in more than one book.
    pub email_books: Vec<(String, AccountId)>,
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

    /// A search may reorder the addresses. Use the actual address to find its sender.
    pub fn book_for(&self, email: &str) -> Option<AccountId> {
        if let [book] = self.books.as_slice() {
            return self.emails.iter().any(|e| e == email).then_some(*book);
        }
        let mut books = self.email_books.iter().filter(|(e, _)| e == email).map(|(_, id)| *id);
        let first = books.next()?;
        books.all(|id| id == first).then_some(first)
    }

    fn add_book(&mut self, book: AccountId, emails: &[String]) {
        if let [first] = self.books.as_slice()
            && *first != book
        {
            // The first cross-account join. Everything so far came from the first book.
            self.email_books.extend(self.emails.iter().cloned().map(|e| (e, *first)));
        }
        if !self.books.contains(&book) {
            self.books.push(book);
        }
        if self.books.len() > 1 {
            self.email_books.extend(emails.iter().cloned().map(|e| (e, book)));
        }
    }

    pub fn in_book(&self) -> bool {
        !self.books.is_empty() || self.own.is_some()
    }
}

/// The combined list and each account's own list, before applying a search.
#[derive(Default)]
pub struct ContactLists {
    pub all: Vec<Person>,
    pub books: HashMap<AccountId, Vec<Person>>,
}

/// One entry of an address book, as stored.
#[derive(Clone)]
struct Card {
    /// An account and provider card id; `None` for a contact made in Rustle.
    source: Option<(AccountId, String)>,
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

/// Entries on one address that each new entry is compared with. A broken address book can
/// put thousands of cards on one address; comparing all of them freezes the window.
const COMPARED_PER_ADDRESS: usize = 50;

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
    // Per head: the different names joined so far.
    let mut names: Vec<Vec<&[String]>> =
        words.iter().map(|w| if w.is_empty() { Vec::new() } else { vec![w.as_slice()] }).collect();
    let mut join = |parent: &mut [usize], a: usize, b: usize, check_names: bool| {
        let (a, b) = (root(parent, a), root(parent, b));
        if a == b {
            return;
        }
        // An entry without a name must not glue two different named people together.
        if check_names && !names[a].iter().all(|x| names[b].iter().all(|y| names_fit(x, y))) {
            return;
        }
        // The earliest entry stays the head, so the order of the list does not jump.
        let (head, tail) = (a.min(b), a.max(b));
        parent[tail] = head;
        for name in std::mem::take(&mut names[tail]) {
            if !names[head].contains(&name) {
                names[head].push(name);
            }
        }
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
            if same.len() < COMPARED_PER_ADDRESS {
                same.push(ix);
            }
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
                if let Some(source) = card.source {
                    p.add_book(source.0, &card.emails);
                    p.sources.push(source);
                }
                for email in card.emails {
                    if !p.emails.contains(&email) {
                        p.emails.push(email);
                    }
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
                    books: card.source.iter().map(|(account, _)| *account).collect(),
                    sources: card.source.into_iter().collect(),
                    email_books: Vec::new(),
                    entries: 1,
                    score: 0,
                    own: card.own,
                });
            }
        }
    }
    people
}

fn read_cards(conn: &rusqlite::Connection, account: Option<AccountId>) -> Result<Vec<Card>> {
    let mut cards: Vec<Card> = Vec::new();
    // Address books first, then the contacts made in Rustle (account NULL).
    let mut stmt = conn.prepare(
        "SELECT 0, c.id, c.account_id, c.name, rustle_lower(e.email), e.rowid, c.source FROM contacts c
           JOIN contact_emails e ON e.contact_id = c.id
          WHERE ?1 IS NULL OR c.account_id = ?1
         UNION ALL
         SELECT 1, o.id, NULL, o.name, rustle_lower(e.email), e.rowid, NULL FROM own_contacts o
           JOIN own_contact_emails e ON e.contact_id = o.id
          WHERE ?1 IS NULL
         ORDER BY 1, 2, 6",
    )?;
    let mut rows = stmt.query([account.map(|id| id.0)])?;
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
                source: account.zip(r.get::<_, Option<String>>(6)?).map(|(id, source)| (AccountId(id), source)),
                own: (kind == 1).then_some(id),
                name,
                emails: vec![email],
            }),
        }
        last = Some((kind, id));
    }
    Ok(cards)
}

fn sorted_people(mut people: Vec<Person>) -> Vec<Person> {
    people.sort_by_cached_key(|p| (p.label().to_lowercase(), p.emails.first().cloned().unwrap_or_default()));
    people
}

fn all_people(conn: &rusqlite::Connection, cards: Vec<Card>) -> Result<Vec<Person>> {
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
        "SELECT rustle_lower(email), COALESCE(MAX(name), ''), SUM(score) FROM known_addresses
          WHERE email LIKE '%@%' AND rustle_lower(email) NOT IN (SELECT rustle_lower(email) FROM accounts)
            AND rustle_lower(email) NOT IN (
                SELECT rustle_lower(j.value ->> 'email') FROM accounts a,
                       json_each(CASE WHEN json_valid(a.aliases) THEN a.aliases ELSE '[]' END) j
                 WHERE CASE j.type WHEN 'object' THEN json_type(j.value, '$.email') END = 'text')
          GROUP BY rustle_lower(email)",
    )?;
    let known = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (email, name, score) in known {
        match by_email.get(&email) {
            Some(ix) => people[*ix].score += score,
            None => {
                let emails = vec![email];
                people.push(Person {
                    name,
                    emails,
                    books: Vec::new(),
                    sources: Vec::new(),
                    email_books: Vec::new(),
                    entries: 0,
                    score,
                    own: None,
                });
            }
        }
    }
    Ok(sorted_people(people))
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
            let email = email.trim().to_lowercase();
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
        let cards = read_cards(&conn, account)?;
        if account.is_some() {
            return Ok(sorted_people(join_duplicates(cards)));
        }
        all_people(&conn, cards)
    }

    /// Build the sidebar counts and the rows they open from one read of the cards.
    /// A card in another account can join two cards that are separate in this book.
    #[instrument(skip_all)]
    pub fn contact_lists(&self) -> Result<ContactLists> {
        let conn = self.conn();
        let cards = read_cards(&conn, None)?;
        let mut by_account: HashMap<AccountId, Vec<Card>> = HashMap::new();
        for card in &cards {
            if let Some((id, _)) = &card.source {
                by_account.entry(*id).or_default().push(card.clone());
            }
        }
        let all = all_people(&conn, cards)?;
        drop(conn);
        let books = by_account.into_iter().map(|(id, cards)| (id, sorted_people(join_duplicates(cards)))).collect();
        Ok(ContactLists { all, books })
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
                 SELECT c.name, rustle_lower(e.email), 1000000, 1
                   FROM contacts c JOIN contact_emails e ON e.contact_id = c.id
                 UNION ALL
                 SELECT o.name, rustle_lower(e.email), 1000000, 1
                   FROM own_contacts o JOIN own_contact_emails e ON e.contact_id = o.id
                 UNION ALL
                 SELECT name, rustle_lower(email), score, 0 FROM known_addresses
             )
             SELECT MAX(CASE WHEN book = 1 THEN NULLIF(trim(name), '') END),
                    MAX(NULLIF(trim(name), '')),
                    email,
                    SUM(weight) AS score
               FROM seen
              WHERE email LIKE '%@%'
                AND (email LIKE ?1 ESCAPE '\\' OR rustle_lower(name) LIKE ?1 ESCAPE '\\')
                AND email NOT IN (SELECT rustle_lower(email) FROM accounts)
                AND email NOT IN (
                    SELECT rustle_lower(j.value ->> 'email') FROM accounts a,
                           json_each(CASE WHEN json_valid(a.aliases) THEN a.aliases ELSE '[]' END) j
                     WHERE CASE j.type WHEN 'object' THEN json_type(j.value, '$.email') END = 'text')
              GROUP BY email
              ORDER BY score DESC, email LIMIT ?2",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use rustle_domain::{Flags, FolderRole, MessageHeaders};

    #[test]
    fn a_book_with_thousands_of_cards_on_one_address_is_joined_quickly() {
        let card = |ix: usize| Card {
            source: None,
            own: None,
            name: format!("Person Nr{ix}"),
            emails: vec!["info@example.org".into()],
        };
        let start = std::time::Instant::now();
        let people = join_duplicates((0..50_000).map(card).collect());
        assert_eq!(people.len(), 50_000, "different names stay apart");
        // Comparing every card with every other one takes minutes here.
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "{:?}", start.elapsed());
    }

    #[test]
    fn merged_addresses_keep_their_book_unless_shared_across_accounts() {
        let store = Store::open_in_memory().unwrap();
        let home = store.insert_account(&sample_config("home@example.net")).unwrap();
        let work = store.insert_account(&sample_config("work@example.net")).unwrap();
        let name = "Test Contact";
        let shared = "team@example.org";
        store.upsert_contact(home, "a", "e", name, &["first@example.org".into(), shared.into()]).unwrap();
        store.upsert_contact(work, "b", "e", name, &["second@example.org".into(), shared.into()]).unwrap();
        store.upsert_contact(work, "c", "e", name, &["second@example.org".into()]).unwrap();
        let people = store.list_people().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].book_for("first@example.org"), Some(home));
        assert_eq!(people[0].book_for("second@example.org"), Some(work));
        assert_eq!(people[0].book_for(shared), None);
    }

    #[test]
    fn accented_queries_match_each_card_before_shared_addresses_are_grouped() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.net")).unwrap();
        let shared = ["team@example.org".to_string()];
        store.upsert_contact(account, "c1", "e", "Renée Dupont", &shared).unwrap();
        store.upsert_contact(account, "c2", "e", "Zoe Dupont", &shared).unwrap();
        store.save_own_contact(None, "Élodie", &shared, 1).unwrap();
        for (q, name) in [("rené", "Renée Dupont"), ("RENÉ", "Renée Dupont"), ("élodie", "Élodie")] {
            let found = store.suggest_addresses(q).unwrap();
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].name.as_deref(), Some(name));
            assert_eq!(found[0].email, shared[0]);
        }
        assert_eq!(store.suggest_addresses("dupont").unwrap().len(), 1);
    }

    #[test]
    fn legacy_unicode_addresses_join_mail_scores_and_exclude_accounts_and_aliases() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@müller.de")).unwrap();
        let alias = Address { name: None, email: "alias@müller.de".into() };
        store.set_aliases(account, &[alias]).unwrap();
        store.upsert_contact(account, "c1", "e", "Élodie", &["info@müller.de".into()]).unwrap();
        // Simulate addresses saved before Unicode lowercasing on write.
        store.conn().execute("UPDATE contact_emails SET email = 'INFO@MÜLLER.DE'", []).unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO known_addresses (account_id, email, score) VALUES
                 (?1, 'info@müller.de', 1), (?1, 'info@MÜLLER.de', 3),
                 (?1, 'me@MÜLLER.de', 1), (?1, 'alias@MÜLLER.de', 1)",
                [account.0],
            )
            .unwrap();
        let people = store.list_people().unwrap();
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].emails, ["info@müller.de"]);
        assert_eq!(people[0].score, 4);
        assert_eq!(store.people_in(Some(account)).unwrap()[0].emails, people[0].emails);
        let found = store.suggest_addresses("MÜLLER").unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].email, "info@müller.de");
    }

    #[test]
    fn copies_without_an_id_count_once_per_account_and_sent_counts_recipients_once() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.net")).unwrap();
        let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let sent = store.upsert_folder(account, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
        let mail = |uid: u32, date: i64| MessageHeaders {
            uid,
            subject: "Lunch".into(),
            from: Some(Address { name: Some("Alice".into()), email: "a@example.org".into() }),
            to: vec![Address { name: Some("Bob".into()), email: "b@example.org".into() }],
            cc: Vec::new(),
            date,
            flags: Flags::default(),
            size: 12,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[mail(1, 1)]).unwrap();
        store.delete_uids(inbox, &[1]).unwrap();
        store.upsert_messages(sent, &[mail(2, 1), mail(3, 1)]).unwrap();
        let scores = || store.list_people().unwrap().iter().map(|p| p.score).collect::<Vec<_>>();
        assert_eq!(scores(), [1, 3]);
        store.upsert_messages(inbox, &[mail(4, 2)]).unwrap();
        let other = store.insert_account(&sample_config("work@example.net")).unwrap();
        let second = store.upsert_folder(other, "INBOX", None, Some(FolderRole::Inbox)).unwrap();
        store.upsert_messages(second, &[mail(1, 1)]).unwrap();
        assert_eq!(scores(), [3, 3], "a different date or account really is another mail");
    }

    #[test]
    fn upgrade_repairs_old_scores_and_remembers_the_copies_already_counted() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        for migration in &crate::MIGRATIONS[..43] {
            conn.execute_batch(migration).unwrap();
        }
        conn.execute_batch(
            "PRAGMA user_version = 43;
             INSERT INTO accounts (id, display_name, email, provider, username, auth, imap_host, imap_port,
                imap_security, smtp_host, smtp_port, smtp_security)
             VALUES (1, 'T', 'me@x.be', 'other', 'me', 'password', 'h', 993, 'tls', 'h', 587, 'starttls');
             INSERT INTO folders (id, account_id, path, role) VALUES (1, 1, 'INBOX', 'inbox'), (2, 1, 'Sent', 'sent');
             INSERT INTO messages (folder_id, uid, subject, date, from_email, message_id_header) VALUES
                (1, 1, 'a', 1, 'a@x.be', NULL), (1, 2, 'a', 1, 'a@x.be', '  '),
                (1, 3, 'b', 2, 'b@x.be', '<b>'), (1, 4, 'b', 2, 'b@x.be', '<b>');
             INSERT INTO known_addresses (account_id, email, score) VALUES
                (1, 'a@x.be', 70), (1, 'b@x.be', 40), (1, 'deleted@x.be', 1);
             INSERT INTO scored_mail (account_id, msg_id, sent) VALUES (1, '<b>', 0), (1, '<deleted>', 0);",
        )
        .unwrap();
        let store = Store::init(conn).unwrap();
        let scores = store.list_people().unwrap().iter().map(|p| p.score).collect::<Vec<_>>();
        assert_eq!(scores, [1, 1, 0], "keep addresses from deleted mail without an unverifiable score");
        let copy = MessageHeaders {
            uid: 5,
            subject: "a".into(),
            from: Some(Address { name: None, email: "a@x.be".into() }),
            to: Vec::new(),
            cc: Vec::new(),
            date: 1,
            flags: Flags::default(),
            size: 0,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(rustle_domain::FolderId(1), &[copy]).unwrap();
        assert_eq!(store.list_people().unwrap()[0].score, 1);
    }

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
            cc: Vec::new(),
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

    #[test]
    fn malformed_alias_entries_leave_people_and_suggestions_available() {
        let store = Store::open_in_memory().unwrap();
        let account = store.insert_account(&sample_config("me@example.net")).unwrap();
        let aliases = r#"[{"email":42},{"email":"ALIAS@example.net"},"invalid",null]"#;
        store.conn().execute("UPDATE accounts SET aliases = ?1", [aliases]).unwrap();
        store
            .conn()
            .execute(
                "INSERT INTO known_addresses (account_id, email, score) VALUES
                 (?1, 'friend@example.net', 1), (?1, 'alias@example.net', 1)",
                [account.0],
            )
            .unwrap();
        let people = store.contact_lists().unwrap().all;
        assert_eq!(people.len(), 1);
        assert_eq!(people[0].emails, ["friend@example.net"]);
        let suggestions = store.suggest_addresses("example.net").unwrap();
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].email, "friend@example.net");
    }
}
