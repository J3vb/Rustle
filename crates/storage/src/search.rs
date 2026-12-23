//! What the search box understands: words, and filters such as `from:anna`,
//! `has:attachment`, `is:unread`, `is:flagged`, `tag:work`, `after:2026-12-01`,
//! `before:2026-12-31`, `after:today`, `after:7d`. And where a search looks.

use std::collections::HashSet;

use chrono::{Duration, Local, NaiveDate, TimeZone};
use rustle_domain::{
    AccountId, Address, Flags, FolderId, FolderRole, MessageId, MessageSummary, TAGS, decode_folder_name,
};
use tracing::{debug, instrument};

use crate::{Result, Store, StoreError};

/// The order of search results.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SearchOrder {
    #[default]
    Newest,
    /// The best matching mail first (the words in the subject count most), then newest.
    /// Without words to match, the same as newest first.
    BestMatch,
}

/// Where a search looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SearchScope {
    #[default]
    All,
    Account(AccountId),
    /// These folders only (one folder, or every Inbox for "All inboxes").
    Folders(Vec<FolderId>),
}

/// A parsed search. Words become an FTS5 query; filters become plain SQL
/// conditions with bound values, so nothing the user types ends up in SQL text.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// FTS5 query for the words; `None` when only filters were typed.
    pub words: Option<String>,
    pub has_attachment: bool,
    /// `Some(true)`: unread only. `Some(false)`: read only.
    pub unread: Option<bool>,
    pub flagged: bool,
    /// Unix seconds: mail from this moment on (start of the day, local time).
    pub after: Option<i64>,
    /// Unix seconds: mail before this moment (start of the day, local time).
    pub before: Option<i64>,
    /// Colour tags the mail must all have (bit `i` is `TAGS[i]`).
    pub tags: u16,
    /// `in:name`: folder names (lower case; `_` stands for a space); the mail must be in one of them.
    pub folders: Vec<String>,
    /// Exact sender or recipient addresses from a contact's Show mail action.
    pub correspondents: Vec<String>,
    pub too_long: bool,
}

impl SearchQuery {
    /// `None` when there is nothing to search for. Every word must match, as a
    /// word start ("inv" finds "invoice"). `from:`, `to:` and `subject:` limit a
    /// word to that field. Quotes and FTS operators are treated as text. A
    /// filter the parser does not know (`has:cake`) is searched as words.
    pub fn parse(input: &str) -> Option<Self> {
        let mut q = SearchQuery::default();
        let mut filters = false;
        let mut parts = Vec::new();
        for word in input.split_whitespace() {
            if q.take_filter(word) {
                filters = true;
                continue;
            }
            let (column, term) = match word.split_once(':') {
                Some((key, t)) => match key.to_lowercase().as_str() {
                    "from" => (Some("sender"), t),
                    "to" => (Some("recipients"), t),
                    "subject" => (Some("subject"), t),
                    _ => (None, word),
                },
                None => (None, word),
            };
            // Keep letters, digits, and Unicode combining marks (NFD accents) so FTS5's
            // `unicode61 remove_diacritics 2` matches decomposed input without splitting words.
            let cleaned: String =
                term.chars().map(|c| if c.is_alphanumeric() || is_combining_mark(c) { c } else { ' ' }).collect();
            for token in cleaned.split_whitespace() {
                if parts.len() >= MAX_SEARCH_TOKENS {
                    q.too_long = true;
                    break;
                }
                let phrase = format!("\"{token}\"*");
                parts.push(match column {
                    Some(c) => format!("{c}:{phrase}"),
                    None => phrase,
                });
            }
        }
        q.words = (!parts.is_empty()).then(|| parts.join(" AND "));
        (q.words.is_some() || filters).then_some(q)
    }

    fn take_filter(&mut self, word: &str) -> bool {
        let Some((key, value)) = word.split_once(':') else { return false };
        let value = value.to_lowercase();
        match (key.to_lowercase().as_str(), value.as_str()) {
            ("has", "attachment" | "attachments" | "file" | "files") => self.has_attachment = true,
            ("is", "unread") => self.unread = Some(true),
            ("is", "read") => self.unread = Some(false),
            ("is", "flagged" | "starred") => self.flagged = true,
            ("with", v) if v.contains('@') => self.correspondents.push(v.to_string()),
            ("in", v) if !v.is_empty() => self.folders.push(v.to_string()),
            ("tag", v) => match TAGS.iter().position(|t| t.name.eq_ignore_ascii_case(v)) {
                Some(i) => self.tags |= 1 << i,
                None => return false,
            },
            ("after" | "since", v) => match day_start(v) {
                Some(t) => self.after = Some(self.after.map_or(t, |a| a.max(t))),
                None => return false,
            },
            ("before", v) => match day_start(v) {
                Some(t) => self.before = Some(self.before.map_or(t, |b| b.min(t))),
                None => return false,
            },
            _ => return false,
        }
        true
    }
}

/// Cap FTS5 query clauses so pasting a huge text block cannot stall SQLite.
const MAX_SEARCH_TOKENS: usize = 128;

/// True for Unicode combining diacritical marks (used in NFD text such as `e\u{0301}`).
fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE20..=0xFE2F
    )
}

/// The start of a day in local time, as Unix seconds. Takes `2026-12-01`,
/// `2026/12/01`, the day-first `1-12-2026` / `1/12/2026`, and counted back from
/// today: `today`, `yesterday`, `7d` (the last 7 days, today too).
fn day_start(text: &str) -> Option<i64> {
    let today = Local::now().date_naive();
    let back = match text {
        "today" => Some(0),
        "yesterday" => Some(1),
        _ => {
            text.strip_suffix('d').and_then(|n| n.parse::<i64>().ok()).filter(|n| (1..=3660).contains(n)).map(|n| n - 1)
        }
    };
    if let Some(days) = back {
        return local_midnight(today - Duration::days(days));
    }
    let nums: Vec<&str> = text.split(['-', '/', '.']).collect();
    let [a, b, c] = nums[..] else { return None };
    let (y, m, d) = if a.len() == 4 {
        (a, b, c)
    } else if c.len() == 4 {
        (c, b, a)
    } else {
        return None;
    };
    local_midnight(NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)?)
}

fn local_midnight(date: NaiveDate) -> Option<i64> {
    let midnight = date.and_hms_opt(0, 0, 0)?;
    // A day that starts in a clock change still has a first moment.
    Local.from_local_datetime(&midnight).earliest().map(|t| t.timestamp())
}

/// How a folder is written after `in:`: its name, with `_` for a space.
pub fn folder_word(name: &str) -> String {
    name.trim().replace(' ', "_")
}

/// A folder name as `in:` compares it: lower case, `_` and space the same.
fn folder_key(name: &str) -> String {
    name.trim().to_lowercase().replace('_', " ")
}

impl crate::Store {
    /// The SQL condition for `in:` folder names: the mail is in a folder whose name
    /// (its last part, as the folder list shows it, accents decoded) or whole path is
    /// one of them, in any case. Values go in `args`.
    pub(crate) fn folders_condition(
        &self,
        names: &[String],
        args: &mut Vec<rusqlite::types::Value>,
    ) -> Result<Option<String>> {
        if names.is_empty() {
            return Ok(None);
        }
        let wanted: Vec<String> = names.iter().map(|n| folder_key(n)).collect();
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT id, path, delimiter FROM folders")?;
        let rows =
            stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?;
        let mut ids = Vec::new();
        for row in rows {
            let (id, path, delimiter) = row?;
            let last = match delimiter.as_deref() {
                Some(d) if !d.is_empty() => path.rsplit(d).next().unwrap_or(&path),
                _ => &path,
            };
            let names = [folder_key(&decode_folder_name(last)), folder_key(&decode_folder_name(&path))];
            if names.iter().any(|n| wanted.contains(n)) {
                ids.push(id);
            }
        }
        // No such folder: nothing found, not everything.
        if ids.is_empty() {
            return Ok(Some("0".into()));
        }
        let marks = vec!["?"; ids.len()].join(", ");
        args.extend(ids.into_iter().map(rusqlite::types::Value::from));
        Ok(Some(format!("m.folder_id IN ({marks})")))
    }
}

/// The SQL condition (on `m` for messages, `f` for folders) for `scope`; its values go in `args`.
pub(crate) fn scope_condition(scope: &SearchScope, args: &mut Vec<rusqlite::types::Value>) -> Option<String> {
    match scope {
        SearchScope::All => None,
        SearchScope::Account(account) => {
            args.push(account.0.into());
            Some("f.account_id = ?".into())
        }
        SearchScope::Folders(folders) => {
            args.extend(folders.iter().map(|f| rusqlite::types::Value::from(f.0)));
            // No folder: nothing found, not everything.
            let marks = vec!["?"; folders.len()].join(", ");
            Some(if folders.is_empty() { "0".into() } else { format!("m.folder_id IN ({marks})") })
        }
    }
}

/// One stored copy that matches: (account, Message-ID), the rank of its folder, the mail.
type SearchRow = ((i64, Option<String>), u8, MessageSummary);

/// Keep scanning until a full page of distinct messages is available. Preserve the existing
/// preference for a normal folder over All Mail or Trash when copies appear together.
pub(super) fn unique_results(
    rows: impl Iterator<Item = rusqlite::Result<SearchRow>>,
    limit: usize,
) -> Result<Vec<MessageSummary>> {
    let mut best = std::collections::HashMap::<(i64, String), (usize, u8)>::new();
    let mut kept = Vec::new();
    for (ix, row) in rows.enumerate() {
        if ix >= limit.saturating_mul(4) && kept.len() >= limit {
            break;
        }
        let ((account, mid), rank, mail) = row?;
        if let Some(mid) = mid.filter(|m| !m.trim().is_empty()) {
            match best.entry((account, mid)) {
                std::collections::hash_map::Entry::Occupied(mut entry) => {
                    let (at, previous) = entry.get_mut();
                    if rank < *previous {
                        kept[*at] = (ix, mail);
                        *previous = rank;
                    }
                    continue;
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert((kept.len(), rank));
                }
            }
        }
        kept.push((ix, mail));
    }
    kept.sort_unstable_by_key(|(ix, _)| *ix);
    Ok(kept.into_iter().take(limit).map(|(_, mail)| mail).collect())
}

/// How many mails of the result list stand above the first of `wanted`. Copies of one
/// mail count once, as `unique_results` lists them.
fn rows_above(
    rows: impl Iterator<Item = rusqlite::Result<SearchRow>>,
    wanted: &HashSet<MessageId>,
) -> Result<Option<usize>> {
    let mut seen = HashSet::new();
    let mut above = 0;
    for row in rows {
        let ((account, mid), _, mail) = row?;
        if wanted.contains(&mail.id) {
            return Ok(Some(above));
        }
        if mid.filter(|m| !m.trim().is_empty()).is_none_or(|mid| seen.insert((account, mid))) {
            above += 1;
        }
    }
    Ok(None)
}

/// The FTS5 query for the words of `input` (filters left out).
pub fn search_query(input: &str) -> Option<String> {
    SearchQuery::parse(input).filter(|q| !q.too_long).and_then(|q| q.words)
}

/// `None` when there is nothing to search for.
fn parsed(query: &str) -> Result<Option<SearchQuery>> {
    let q = SearchQuery::parse(query);
    if q.as_ref().is_some_and(|q| q.too_long) {
        return Err(StoreError::InvalidInput("Use at most 128 search terms."));
    }
    Ok(q)
}

impl Store {
    /// Search all accounts and folders, newest first. See [`SearchQuery`] for the syntax.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<MessageSummary>> {
        self.search_in(query, &SearchScope::All, SearchOrder::Newest, limit)
    }

    /// Search where `scope` says, newest first.
    #[instrument(skip(self, query), fields(len = query.len()))]
    pub fn search_in(
        &self,
        query: &str,
        scope: &SearchScope,
        order: SearchOrder,
        limit: u32,
    ) -> Result<Vec<MessageSummary>> {
        let Some(q) = parsed(query)? else { return Ok(Vec::new()) };
        let found = self.search_rows(q, scope, order, |rows| unique_results(rows, limit as usize))?;
        debug!(found = found.len(), "search done");
        Ok(found)
    }

    /// The unread mail that [`Store::search_in`] finds for this search, in its order.
    #[instrument(skip(self, query), fields(len = query.len()))]
    pub fn search_unread(&self, query: &str, scope: &SearchScope, order: SearchOrder) -> Result<Vec<MessageSummary>> {
        let Some(mut q) = parsed(query)? else { return Ok(Vec::new()) };
        // `is:read` results hold no unread mail.
        if q.unread == Some(false) {
            return Ok(Vec::new());
        }
        q.unread = Some(true);
        self.search_rows(q, scope, order, |rows| unique_results(rows, usize::MAX))
    }

    /// How many results of [`Store::search_in`] stand above the first of `wanted`.
    /// `None` when none of them is a result. Reads only as far as that row.
    #[instrument(skip(self, query, wanted), fields(len = query.len(), wanted = wanted.len()))]
    pub fn search_rows_above(
        &self,
        query: &str,
        scope: &SearchScope,
        order: SearchOrder,
        wanted: &HashSet<MessageId>,
    ) -> Result<Option<usize>> {
        let Some(q) = parsed(query)? else { return Ok(None) };
        self.search_rows(q, scope, order, |rows| rows_above(rows, wanted))
    }

    /// Run a search and hand its rows, one per stored copy, to `take`.
    fn search_rows<T>(
        &self,
        q: SearchQuery,
        scope: &SearchScope,
        order: SearchOrder,
        take: impl FnOnce(&mut dyn Iterator<Item = rusqlite::Result<SearchRow>>) -> Result<T>,
    ) -> Result<T> {
        // bm25: a lower score is a better match. Columns: subject, sender, recipients, body.
        let order_sql = match order {
            SearchOrder::BestMatch if q.words.is_some() => {
                "bm25(message_search, 4.0, 2.0, 1.0, 1.0), m.date DESC, m.id DESC"
            }
            _ => "m.date DESC, m.id DESC",
        };
        let mut from = String::from("messages m JOIN folders f ON f.id = m.folder_id");
        let mut conds = vec!["m.id NOT IN (SELECT message_id FROM hidden_messages)"];
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(words) = q.words {
            from = "message_search s JOIN messages m ON m.id = s.rowid JOIN folders f ON f.id = m.folder_id".into();
            conds.push("message_search MATCH ?");
            args.push(words.into());
        }
        for address in q.correspondents {
            conds.push(
                "(rustle_lower(m.from_email) = ? OR EXISTS (
                    SELECT 1 FROM json_each(CASE WHEN json_valid(m.to_json) THEN
                        CASE WHEN json_type(m.to_json) = 'array' THEN m.to_json END END) j
                    WHERE CASE WHEN j.type != 'object' THEN NULL
                               WHEN json_type(j.value, '$.email') = 'text'
                               THEN rustle_lower(j.value ->> 'email') END = ?
                ))",
            );
            args.extend([address.clone().into(), address.into()]);
        }
        if q.has_attachment {
            conds.push("m.has_attachments = 1");
        }
        match q.unread {
            Some(true) => conds.push("(m.flags & 1) = 0"),
            Some(false) => conds.push("(m.flags & 1) = 1"),
            None => {}
        }
        if q.flagged {
            conds.push("(m.flags & 2) = 2");
        }
        if let Some(t) = q.after {
            conds.push("m.date >= ?");
            args.push(t.into());
        }
        if let Some(t) = q.before {
            conds.push("m.date < ?");
            args.push(t.into());
        }
        if q.tags != 0 {
            conds.push("((m.flags >> 8) & ?) = ?");
            args.extend([i64::from(q.tags).into(), i64::from(q.tags).into()]);
        }
        let folders_sql = self.folders_condition(&q.folders, &mut args)?;
        conds.extend(folders_sql.as_deref());
        let scope_sql = scope_condition(scope, &mut args);
        conds.extend(scope_sql.as_deref());
        let sql = format!(
            "SELECT m.id, m.uid, m.subject, m.from_name, m.from_email, m.to_json, m.date, m.flags, m.size,
                    m.message_id_header, m.folder_id, f.account_id, f.role, m.has_attachments, m.thread
             FROM {from} WHERE {} ORDER BY {order_sql}",
            conds.join(" AND ")
        );
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            let from_email: Option<String> = r.get(4)?;
            let to_json: String = r.get(5)?;
            let role: Option<String> = r.get(12)?;
            let copy_rank = match role.as_deref().and_then(FolderRole::parse) {
                Some(FolderRole::Trash | FolderRole::Junk) => 2,
                Some(FolderRole::All) => 1,
                _ => 0,
            };
            let key = (r.get::<_, i64>(11)?, r.get::<_, Option<String>>(9)?);
            Ok((
                key,
                copy_rank,
                MessageSummary {
                    id: MessageId(r.get(0)?),
                    folder_id: FolderId(r.get(10)?),
                    uid: r.get::<_, i64>(1)? as u32,
                    subject: r.get(2)?,
                    from: from_email.map(|email| Address { name: r.get(3).ok().flatten(), email }),
                    to: serde_json::from_str(&to_json).unwrap_or_default(),
                    date: r.get(6)?,
                    flags: Flags::from_bits(r.get(7)?),
                    size: r.get::<_, i64>(8)? as u32,
                    message_id_header: r.get(9)?,
                    has_attachments: r.get(13)?,
                    thread: r.get(14)?,
                },
            ))
        })?;
        take(&mut rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_pages_count_unique_messages_and_match_addresses_only_in_headers() {
        use crate::Store;
        use crate::tests::sample_config;
        use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};

        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.org")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mail = |uid: u32, mid: u32| MessageHeaders {
            uid,
            subject: "Quoted anna@example.org".into(),
            from: Some(Address { name: None, email: "joanna@example.org".into() }),
            to: vec![Address { name: None, email: "work@example.org".into() }],
            cc: Vec::new(),
            date: i64::from(uid),
            flags: Flags::default(),
            size: 10,
            message_id_header: Some(format!("<m{mid}@x>")),
            has_attachments: false,
            references: Vec::new(),
        };
        let mut rows: Vec<_> = (2..=13).map(|uid| mail(uid, 1)).collect();
        rows.push(mail(1, 2));
        store.upsert_messages(inbox, &rows).unwrap();
        assert_eq!(store.search("quoted", 2).unwrap().len(), 2);
        assert!(store.search("with:anna@example.org", 2).unwrap().is_empty());
        assert_eq!(store.search("with:WORK@example.org", 2).unwrap().len(), 2);
        assert_eq!(store.search("with:joanna@example.org", 2).unwrap().len(), 2);
    }

    #[test]
    fn show_mail_compares_unicode_addresses_in_both_headers() {
        use rustle_domain::{Address, FolderRole, MessageHeaders};

        let store = crate::Store::open_in_memory().unwrap();
        let acc = store.insert_account(&crate::tests::sample_config("me@example.org")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mail = MessageHeaders {
            uid: 1,
            subject: "From info@example.org".into(),
            from: Some(Address { name: None, email: "info@MÜLLER.de".into() }),
            to: vec![Address { name: None, email: "info@ÉCOLE.fr".into() }],
            cc: Vec::new(),
            date: 1,
            flags: Default::default(),
            size: 10,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[mail]).unwrap();
        assert_eq!(store.search("with:info@müller.de", 2).unwrap().len(), 1);
        assert_eq!(store.search("with:info@École.fr", 2).unwrap().len(), 1);
        assert!(store.search("with:info@example.org", 2).unwrap().is_empty());
    }

    #[test]
    fn show_mail_survives_corrupt_recipients_in_another_account() {
        // A string that itself looks like JSON must never count as an address.
        let quoted = r#"["{\"email\":\"work@example.org\"}"]"#;
        check_other_recipients(&["{", quoted, r#"{"a":{"email":"work@example.org"}}"#]);
    }

    #[test]
    fn show_mail_ignores_non_text_email_fields_in_another_account() {
        check_other_recipients(&[r#"[{"email":42}]"#, r#"[{"email":true}]"#, r#"[{"email":1.5}]"#]);
    }

    fn check_other_recipients(samples: &[&str]) {
        use rustle_domain::{Address, FolderRole, MessageHeaders};

        let store = crate::Store::open_in_memory().unwrap();
        let mut folders = Vec::new();
        for email in ["one@example.org", "two@example.org"] {
            let acc = store.insert_account(&crate::tests::sample_config(email)).unwrap();
            let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
            let mail = MessageHeaders {
                uid: 1,
                subject: email.into(),
                from: None,
                to: vec![Address { name: None, email: "work@example.org".into() }],
                cc: Vec::new(),
                date: 1,
                flags: Default::default(),
                size: 10,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            };
            store.upsert_messages(inbox, &[mail]).unwrap();
            folders.push(inbox);
        }
        for &broken in samples {
            store
                .conn()
                .execute(
                    "UPDATE messages SET to_json = ?1 WHERE folder_id = ?2",
                    rusqlite::params![broken, folders[1].0],
                )
                .unwrap();
            let hits = store.search("with:work@example.org", 10).unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].subject, "one@example.org");
        }
    }

    #[test]
    fn filters_are_taken_out_of_the_words() {
        let q = SearchQuery::parse("factuur has:attachment IS:Unread is:starred").unwrap();
        assert_eq!(q.words.as_deref(), Some(r#""factuur"*"#));
        assert!(q.has_attachment && q.flagged);
        assert_eq!(q.unread, Some(true));
        assert_eq!(SearchQuery::parse("is:read").unwrap().unread, Some(false));
    }

    #[test]
    fn a_filter_alone_is_a_search() {
        let q = SearchQuery::parse("has:attachment").unwrap();
        assert_eq!(q.words, None);
        assert!(q.has_attachment);
        assert_eq!(SearchQuery::parse("   "), None);
    }

    #[test]
    fn unknown_filters_and_bad_dates_are_words() {
        assert_eq!(search_query("has:cake"), Some(r#""has"* AND "cake"*"#.into()));
        let q = SearchQuery::parse("after:2026-13-01").unwrap();
        assert_eq!(q.after, None);
        assert_eq!(q.words.as_deref(), Some(r#""after"* AND "2026"* AND "13"* AND "01"*"#));
    }

    #[test]
    fn dates_in_three_spellings_mean_the_same_day() {
        let iso = day_start("2026-12-01").unwrap();
        assert_eq!(day_start("2026/12/01"), Some(iso));
        assert_eq!(day_start("1-12-2026"), Some(iso));
        assert_eq!(day_start("01/12/2026"), Some(iso));
        assert_eq!(day_start("2026-12"), None);
        assert_eq!(day_start("12-01-26"), None);
        let next = day_start("2026-12-02").unwrap();
        assert!((next - iso - 86_400).abs() <= 3_600, "one day apart");
    }

    #[test]
    fn days_counted_back_from_today() {
        let today = local_midnight(Local::now().date_naive()).unwrap();
        assert_eq!(day_start("today"), Some(today));
        let yesterday = day_start("yesterday").unwrap();
        assert!((today - yesterday - 86_400).abs() <= 3_600);
        assert_eq!(day_start("1d"), Some(today), "the last 1 day is today");
        let week = day_start("7d").unwrap();
        assert!((today - week - 6 * 86_400).abs() <= 3_600, "the last 7 days, today too");
        assert_eq!(day_start("0d"), None);
        assert_eq!(day_start("xd"), None);
        assert_eq!(SearchQuery::parse("after:7d").unwrap().after, Some(week));
    }

    #[test]
    fn folders_by_name_with_underscores_for_spaces() {
        let q = SearchQuery::parse("in:Anna_projects in:INBOX offerte").unwrap();
        assert_eq!(q.folders, ["anna_projects", "inbox"]);
        assert_eq!(q.words.as_deref(), Some(r#""offerte"*"#));
        assert_eq!(folder_word("Anna projects"), "Anna_projects");
        assert_eq!(search_query("in:"), Some(r#""in"*"#.into()), "an empty in: is a word");
    }

    #[test]
    fn tags_by_name_any_case() {
        let q = SearchQuery::parse("tag:work TAG:Urgent").unwrap();
        assert_eq!(q.tags, 0b11);
        assert_eq!(q.words, None);
        assert_eq!(SearchQuery::parse("tag:nope").unwrap().tags, 0, "an unknown tag is a word");
    }

    #[test]
    fn two_after_filters_keep_the_later_day() {
        let q = SearchQuery::parse("after:2026-01-01 since:2026-06-01 before:2026-12-01 before:2026-09-01").unwrap();
        assert_eq!(q.after, day_start("2026-06-01"));
        assert_eq!(q.before, day_start("2026-09-01"));
    }

    /// Jeroen, 16 Dec: "Look in" all accounts, this account or this folder.
    #[test]
    fn a_search_looks_only_where_it_is_told() {
        use crate::Store;
        use crate::tests::sample_config;
        use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};
        let store = Store::open_in_memory().unwrap();
        let mail = |uid: u32, tags: u16| MessageHeaders {
            uid,
            subject: format!("Offerte {uid}"),
            from: Some(Address { name: Some("Anna".into()), email: "anna@example.be".into() }),
            to: vec![],
            cc: Vec::new(),
            date: 1_000 + uid as i64,
            flags: Flags { tags, ..Default::default() },
            size: 10,
            message_id_header: Some(format!("<m{uid}@x>")),
            has_attachments: false,
            references: Vec::new(),
        };
        let me = store.insert_account(&sample_config("me@telenet.be")).unwrap();
        let you = store.insert_account(&sample_config("you@example.com")).unwrap();
        let inbox = store.upsert_folder(me, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let jobs = store.upsert_folder(me, "Jobs", Some("/"), None).unwrap();
        let other = store.upsert_folder(you, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.upsert_messages(inbox, &[mail(1, 0b10)]).unwrap();
        store.upsert_messages(jobs, &[mail(2, 0)]).unwrap();
        store.upsert_messages(other, &[mail(3, 0b11)]).unwrap();
        let found = |query: &str, scope: SearchScope| -> Vec<String> {
            store.search_in(query, &scope, SearchOrder::Newest, 50).unwrap().into_iter().map(|m| m.subject).collect()
        };
        assert_eq!(found("offerte", SearchScope::All), ["Offerte 3", "Offerte 2", "Offerte 1"]);
        assert_eq!(found("offerte", SearchScope::Account(me)), ["Offerte 2", "Offerte 1"]);
        assert_eq!(found("offerte", SearchScope::Folders(vec![jobs])), ["Offerte 2"]);
        assert_eq!(found("anna", SearchScope::Folders(vec![inbox, other])), ["Offerte 3", "Offerte 1"]);
        assert!(found("offerte", SearchScope::Folders(vec![])).is_empty());
        assert_eq!(found("tag:work", SearchScope::All), ["Offerte 3", "Offerte 1"]);
        assert_eq!(found("tag:work tag:urgent", SearchScope::All), ["Offerte 3"]);
        assert_eq!(found("tag:work offerte", SearchScope::Account(me)), ["Offerte 1"]);
        assert_eq!(found("in:jobs", SearchScope::All), ["Offerte 2"]);
        assert_eq!(found("in:inbox offerte", SearchScope::All), ["Offerte 3", "Offerte 1"]);
        assert_eq!(found("in:inbox in:jobs", SearchScope::Account(me)), ["Offerte 2", "Offerte 1"]);
        assert!(found("in:nowhere", SearchScope::All).is_empty());
        // Review: names with accents (stored in IMAP's own spelling) and with a real `_`.
        let sold = store.upsert_folder(me, "Archief/Verk&APY-ft", Some("/"), None).unwrap();
        let old = store.upsert_folder(you, "old_mail", Some("/"), None).unwrap();
        store.upsert_messages(sold, &[mail(4, 0)]).unwrap();
        store.upsert_messages(old, &[mail(5, 0)]).unwrap();
        assert_eq!(found("in:Verköft", SearchScope::All), ["Offerte 4"]);
        assert_eq!(found("in:archief/verköft", SearchScope::All), ["Offerte 4"], "the whole path works too");
        assert_eq!(found(&format!("in:{}", folder_word("old_mail")), SearchScope::All), ["Offerte 5"]);
        assert_eq!(found("in:old mail", SearchScope::All).len(), 0, "a space ends the word: `old` alone");
    }

    /// Jeroen, 16 Dec: results sorted on "Best match": the word in the subject beats
    /// the same word only in the body, whatever the date.
    #[test]
    fn best_match_puts_the_subject_first() {
        use crate::Store;
        use crate::tests::sample_config;
        use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};
        let store = Store::open_in_memory().unwrap();
        let me = store.insert_account(&sample_config("me@telenet.be")).unwrap();
        let inbox = store.upsert_folder(me, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        let mail = |uid: u32, subject: &str| MessageHeaders {
            uid,
            subject: subject.into(),
            from: Some(Address { name: Some("Bert".into()), email: "bert@example.be".into() }),
            to: vec![],
            cc: Vec::new(),
            date: 1_000 + uid as i64,
            flags: Flags::default(),
            size: 10,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(inbox, &[mail(1, "Keuken offerte"), mail(2, "Lunch"), mail(3, "Weekend")]).unwrap();
        let ids = store.list_messages(inbox, 10, 0).unwrap();
        let lunch = ids.iter().find(|m| m.subject == "Lunch").unwrap().id;
        let weekend = ids.iter().find(|m| m.subject == "Weekend").unwrap().id;
        store.index_body_text(lunch, "about the keuken").unwrap();
        store.index_body_text(weekend, "keuken keuken").unwrap();
        let found = |order| -> Vec<String> {
            store.search_in("keuken", &SearchScope::All, order, 50).unwrap().into_iter().map(|m| m.subject).collect()
        };
        assert_eq!(found(SearchOrder::Newest), ["Weekend", "Lunch", "Keuken offerte"]);
        assert_eq!(found(SearchOrder::BestMatch)[0], "Keuken offerte");
        let no_words = store.search_in("is:unread", &SearchScope::All, SearchOrder::BestMatch, 50).unwrap();
        assert_eq!(no_words[0].subject, "Weekend", "without words: newest first");
    }

    #[test]
    fn recipients_fts_indexes_plain_text_not_json_keys() {
        use crate::Store;
        use crate::tests::sample_config;
        use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};
        let store = Store::open_in_memory().unwrap();
        let me = store.insert_account(&sample_config("me@telenet.be")).unwrap();
        let inbox = store.upsert_folder(me, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store
            .upsert_messages(
                inbox,
                &[MessageHeaders {
                    uid: 1,
                    subject: "Hello".into(),
                    from: Some(Address { name: Some("Bert".into()), email: "bert@example.be".into() }),
                    to: vec![Address { name: None, email: "anna@example.be".into() }],
                    cc: Vec::new(),
                    date: 1_000,
                    flags: Flags::default(),
                    size: 10,
                    message_id_header: None,
                    has_attachments: false,
                    references: Vec::new(),
                }],
            )
            .unwrap();
        for noise in ["email", "name", "null"] {
            assert!(
                store.search_in(noise, &SearchScope::All, SearchOrder::Newest, 50).unwrap().is_empty(),
                "JSON noise word `{noise}` should not match"
            );
        }
        assert_eq!(store.search_in("anna", &SearchScope::All, SearchOrder::Newest, 50).unwrap().len(), 1);
    }

    #[test]
    fn nfd_combining_marks_stay_inside_words_and_token_count_is_capped() {
        // NFD "cafe\u{0301}" should stay a single search token instead of splitting into "cafe" + "".
        let nfd = "cafe\u{0301}";
        assert_eq!(search_query(nfd), Some(format!(r#""{nfd}"*"#)));

        // The entire query is used, or a very large paste is rejected explicitly.
        let many: String = (0..60).map(|i| format!("w{i}")).collect::<Vec<_>>().join(" ");
        let parsed = search_query(&many).unwrap();
        assert_eq!(parsed.split(" AND ").count(), 60);
        let too_long = "x ".repeat(MAX_SEARCH_TOKENS + 1);
        assert!(search_query(&too_long).is_none());
        assert!(crate::Store::open_in_memory().unwrap().search(&too_long, 10).is_err());
    }
}
