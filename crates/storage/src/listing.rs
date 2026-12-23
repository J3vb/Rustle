//! The message list of one folder, narrowed by the quick filter and in the order the
//! user picked. Everything runs in SQL on the folder's rows, so it stays fast in big
//! folders and needs no search index.

use std::collections::HashSet;

use rusqlite::types::Value;
use rustle_domain::{FolderId, MessageId, MessageSummary};

use crate::{Result, SUMMARY_COLUMNS, Store, summary_row};

/// What the quick filter above the list asks for. All parts must hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuickFilter {
    pub unread: bool,
    pub flagged: bool,
    pub attachments: bool,
    /// Only mail from someone in the address book.
    pub contacts: bool,
    /// Words that must all be in the subject or the sender (name or address).
    pub text: String,
}

impl QuickFilter {
    fn validate(&self) -> Result<()> {
        if self.text.split_whitespace().nth(64).is_some() {
            return Err(crate::StoreError::InvalidInput("Use at most 64 words in the quick filter."));
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        !self.unread && !self.flagged && !self.attachments && !self.contacts && self.text.trim().is_empty()
    }
}

/// The column the list is sorted on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SortBy {
    #[default]
    Date,
    From,
    Subject,
    Size,
    /// The first of the people the mail is to.
    To,
    /// Who the mail is with: the sender, or for mail that went out the first of the
    /// people it is to (see `WHO_IS_OUTGOING`).
    Who,
    Flag,
    /// Mail that carries files.
    Files,
    /// Read or unread.
    Read,
}

impl SortBy {
    /// The direction of the first click on a column: newest first for the date, mail
    /// with a flag or with files first, unread first, A to Z and small to big for the rest.
    pub fn starts_ascending(self) -> bool {
        !matches!(self, SortBy::Date | SortBy::Flag | SortBy::Files)
    }
}

/// The name a list shows for a sender or the first of the people a mail is to:
/// the name, or the address when there is no name. Lower case, for sorting.
const FROM_NAME: &str = "lower(coalesce(nullif(from_name, ''), from_email, ''))";
/// A row whose list of people cannot be read sorts as a mail to no one (the list
/// shows it that way too): `json_extract` alone would fail the whole query on it.
const TO_NAME: &str = "CASE WHEN json_valid(to_json) THEN \
                       lower(coalesce(nullif(json_extract(to_json, '$[0].name'), ''), \
                       json_extract(to_json, '$[0].email'), '')) ELSE '' END";
/// Mail that went out, as the Correspondents column sees it: all of Sent and Drafts,
/// never mail of the Inbox or Junk, and elsewhere mail the account itself sent.
const WHO_IS_OUTGOING: &str = "(SELECT CASE WHEN f.role IN ('sent', 'drafts') THEN 1
                                            WHEN f.role IN ('inbox', 'junk') THEN 0
                                            ELSE lower(messages.from_email) = lower(a.email)
                                              OR EXISTS (
                                                SELECT 1
                                                FROM json_each(CASE WHEN json_valid(a.aliases) THEN a.aliases
                                                               ELSE '[]' END) AS alias
                                                WHERE CASE WHEN alias.type = 'object'
                                                      THEN lower(json_extract(alias.value, '$.email'))
                                                           = lower(messages.from_email) ELSE 0 END
                                              ) END
                                FROM folders f JOIN accounts a ON a.id = f.account_id
                                WHERE f.id = messages.folder_id)";

/// How the list is sorted. The default is newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ListOrder {
    pub by: SortBy,
    pub ascending: bool,
}

impl Default for ListOrder {
    fn default() -> Self {
        Self { by: SortBy::Date, ascending: false }
    }
}

impl ListOrder {
    fn sql(&self) -> String {
        let dir = if self.ascending { "ASC" } else { "DESC" };
        if self.by == SortBy::Date {
            // Match `messages_folder_date_uid_id` (both DESC and reverse ASC) without a temp sort.
            return format!("date {dir}, uid {dir}, id {dir}");
        }
        let column = match self.by {
            SortBy::Date => unreachable!(),
            SortBy::From => FROM_NAME.to_string(),
            SortBy::Subject => "lower(subject)".to_string(),
            SortBy::Size => "size".to_string(),
            SortBy::To => TO_NAME.to_string(),
            SortBy::Who => format!("CASE WHEN {WHO_IS_OUTGOING} THEN {TO_NAME} ELSE {FROM_NAME} END"),
            SortBy::Flag => "(flags & 2)".to_string(),
            SortBy::Files => "has_attachments".to_string(),
            SortBy::Read => "(flags & 1)".to_string(),
        };
        // Newest first among equal values, and the uid keeps the order fixed.
        format!("{column} {dir}, date DESC, uid DESC, id DESC")
    }
}

/// `%` and `_` are wildcards in LIKE: a typed one means the sign itself.
fn like_pattern(word: &str) -> String {
    let mut out = String::from("%");
    for c in word.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

/// The part of a list query after `FROM messages`: one folder, snoozed mail left out,
/// and every part of `filter`. Its values are added to `args`.
fn folder_where(folder: FolderId, filter: &QuickFilter, args: &mut Vec<Value>) -> String {
    let mut sql = String::from(" WHERE folder_id = ? AND id NOT IN (SELECT message_id FROM snoozed)");
    sql.push_str(" AND id NOT IN (SELECT message_id FROM hidden_messages)");
    args.push(Value::Integer(folder.0));
    if filter.unread {
        sql.push_str(" AND (flags & 1) = 0");
    }
    if filter.flagged {
        sql.push_str(" AND (flags & 2) != 0");
    }
    if filter.attachments {
        sql.push_str(" AND has_attachments = 1");
    }
    if filter.contacts {
        sql.push_str(
            " AND (rustle_lower(from_email) IN (SELECT rustle_lower(email) FROM contact_emails) \
              OR rustle_lower(from_email) IN (SELECT rustle_lower(email) FROM own_contact_emails))",
        );
    }
    for word in filter.text.split_whitespace() {
        // LIKE ignores case for A-Z only. Any other word is made small on both sides, and
        // only then, as that costs time on every row. (A Greek sigma is written another
        // way at the end of a word, so both count as the same letter.)
        let (clause, pattern) = if word.is_ascii() {
            (
                " AND (subject LIKE ? ESCAPE '\\' OR from_name LIKE ? ESCAPE '\\' OR from_email LIKE ? ESCAPE '\\')",
                like_pattern(word),
            )
        } else {
            (
                " AND (replace(rustle_lower(subject), 'ς', 'σ') LIKE ? ESCAPE '\\' \
                  OR replace(rustle_lower(from_name), 'ς', 'σ') LIKE ? ESCAPE '\\' \
                  OR replace(rustle_lower(from_email), 'ς', 'σ') LIKE ? ESCAPE '\\')",
                like_pattern(&word.to_lowercase().replace('ς', "σ")),
            )
        };
        sql.push_str(clause);
        for _ in 0..3 {
            args.push(Value::Text(pattern.clone()));
        }
    }
    sql
}

impl Store {
    /// Does one of the account's folders have this role? Cheaper than [`Store::list_folders`],
    /// which counts the mail in every folder.
    pub fn has_folder_with_role(
        &self,
        account: rustle_domain::AccountId,
        role: rustle_domain::FolderRole,
    ) -> Result<bool> {
        Ok(self.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM folders WHERE account_id = ?1 AND role = ?2)",
            rusqlite::params![account.0, role.as_str()],
            |r| r.get(0),
        )?)
    }

    /// Recheck the open message after sorting moves it beyond the loaded page.
    pub fn filtered_message(
        &self,
        folder: FolderId,
        id: MessageId,
        filter: &QuickFilter,
    ) -> Result<Option<MessageSummary>> {
        filter.validate()?;
        let mut args = Vec::new();
        let conditions = folder_where(folder, filter, &mut args);
        args.push(Value::Integer(id.0));
        let sql = format!("SELECT {SUMMARY_COLUMNS} FROM messages{conditions} AND id = ?");
        Ok(self.list_rows(&sql, args)?.pop())
    }

    /// The messages of a folder that pass `filter`, in `order`.
    pub fn list_messages_filtered(
        &self,
        folder: FolderId,
        filter: &QuickFilter,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<MessageSummary>> {
        filter.validate()?;
        let mut args = Vec::new();
        let mut sql = format!("SELECT {SUMMARY_COLUMNS} FROM messages");
        sql.push_str(&folder_where(folder, filter, &mut args));
        sql.push_str(&format!(" ORDER BY {} LIMIT ? OFFSET ?", order.sql()));
        args.push(Value::Integer(limit.into()));
        args.push(Value::Integer(offset.into()));
        self.list_rows(&sql, args)
    }

    /// The mail of several folders together that passes `filter`, in `order`: what
    /// "All inboxes" shows. Each folder gives its first `limit` rows on its own (fast on
    /// the folder index), and only those are put in order together.
    pub fn list_messages_in(
        &self,
        folders: &[FolderId],
        filter: &QuickFilter,
        order: ListOrder,
        limit: u32,
    ) -> Result<Vec<MessageSummary>> {
        if folders.is_empty() {
            return Ok(Vec::new());
        }
        filter.validate()?;
        let mut args = Vec::new();
        let arms: Vec<String> = folders
            .iter()
            .map(|folder| {
                let filtered = folder_where(*folder, filter, &mut args);
                args.push(Value::Integer(limit.into()));
                format!(
                    "SELECT * FROM (SELECT {SUMMARY_COLUMNS} FROM messages{filtered} ORDER BY {} LIMIT ?)",
                    order.sql()
                )
            })
            .collect();
        // Named `messages` again, so the order (which can look up the folder) reads the same.
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS} FROM ({}) AS messages ORDER BY {} LIMIT ?",
            arms.join(" UNION ALL "),
            order.sql()
        );
        args.push(Value::Integer(limit.into()));
        self.list_rows(&sql, args)
    }

    /// Every unread mail of these folders that passes `filter`, loaded in a list or not:
    /// its folder, its number on the server and its id.
    pub fn unread_filtered(
        &self,
        folders: &[FolderId],
        filter: &QuickFilter,
    ) -> Result<Vec<(FolderId, u32, MessageId)>> {
        filter.validate()?;
        let filter = QuickFilter { unread: true, ..filter.clone() };
        let conn = self.conn();
        let mut found = Vec::new();
        for folder in folders {
            let mut args = Vec::new();
            let sql = format!("SELECT uid, id FROM messages{}", folder_where(*folder, &filter, &mut args));
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
                Ok((*folder, r.get::<_, i64>(0)? as u32, MessageId(r.get(1)?)))
            })?;
            for row in rows {
                found.push(row?);
            }
        }
        Ok(found)
    }

    /// How many rows stand above the first of `wanted` in the list of these folders, with
    /// this filter and order. `None` when the list holds none of them. Only ids are read,
    /// and only as far as that row.
    pub fn rows_above(
        &self,
        folders: &[FolderId],
        filter: &QuickFilter,
        order: ListOrder,
        wanted: &HashSet<MessageId>,
    ) -> Result<Option<usize>> {
        if folders.is_empty() || wanted.is_empty() {
            return Ok(None);
        }
        filter.validate()?;
        let mut args = Vec::new();
        let sql = match folders {
            [folder] => {
                format!("SELECT id FROM messages{} ORDER BY {}", folder_where(*folder, filter, &mut args), order.sql())
            }
            _ => {
                let arms: Vec<String> = folders
                    .iter()
                    .map(|f| format!("SELECT {SUMMARY_COLUMNS} FROM messages{}", folder_where(*f, filter, &mut args)))
                    .collect();
                format!("SELECT id FROM ({}) AS messages ORDER BY {}", arms.join(" UNION ALL "), order.sql())
            }
        };
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(args))?;
        let mut above = 0;
        while let Some(row) = rows.next()? {
            if wanted.contains(&MessageId(row.get(0)?)) {
                return Ok(Some(above));
            }
            above += 1;
        }
        Ok(None)
    }

    fn list_rows(&self, sql: &str, args: Vec<Value>) -> Result<Vec<MessageSummary>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), summary_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use crate::{ListOrder, QuickFilter, SortBy};
    use rustle_domain::FolderRole;

    fn folder_with_mail() -> (Store, FolderId) {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@telenet.be")).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(rustle_domain::FolderRole::Inbox)).unwrap();
        let mail =
            |uid: u32, subject: &str, name: &str, email: &str, seen: bool, flagged: bool, files: bool, size: u32| {
                rustle_domain::MessageHeaders {
                    uid,
                    subject: subject.into(),
                    from: Some(rustle_domain::Address { name: Some(name.into()), email: email.into() }),
                    to: vec![],
                    cc: Vec::new(),
                    date: 1_000 + uid as i64,
                    flags: rustle_domain::Flags { seen, flagged, ..Default::default() },
                    size,
                    message_id_header: None,
                    has_attachments: files,
                    references: Vec::new(),
                }
            };
        store
            .upsert_messages(
                inbox,
                &[
                    mail(1, "Invoice 100%", "Shop", "billing@shop.example", true, false, true, 300),
                    mail(2, "Lunch?", "Anna", "anna@example.be", false, true, false, 100),
                    mail(3, "beta_test results", "Bert", "bert@example.be", false, false, false, 200),
                ],
            )
            .unwrap();
        (store, inbox)
    }

    fn subjects(store: &Store, folder: FolderId, f: &QuickFilter, order: ListOrder) -> Vec<String> {
        store.list_messages_filtered(folder, f, order, 50, 0).unwrap().into_iter().map(|m| m.subject).collect()
    }

    #[test]
    fn the_ninth_quick_filter_word_still_matters() {
        let (store, folder) = folder_with_mail();
        let f = QuickFilter { text: "anna ".repeat(8) + "nope", ..Default::default() };
        assert!(subjects(&store, folder, &f, ListOrder::default()).is_empty());
        let f = QuickFilter { text: "anna ".repeat(65), ..Default::default() };
        assert!(store.list_messages_filtered(folder, &f, ListOrder::default(), 10, 0).is_err());
    }

    /// "All inboxes" gets the quick filter and the order of a folder: rows of both
    /// folders together, filtered, sorted, and no more than asked.
    #[test]
    fn several_folders_are_filtered_and_sorted_together() {
        let (store, inbox) = folder_with_mail();
        let other = store.insert_account(&sample_config("you@example.be")).unwrap();
        let other_inbox =
            store.upsert_folder(other, "INBOX", Some("/"), Some(rustle_domain::FolderRole::Inbox)).unwrap();
        let mail = |uid: u32, subject: &str, seen: bool, size: u32| rustle_domain::MessageHeaders {
            uid,
            subject: subject.into(),
            from: Some(rustle_domain::Address { name: Some("Carl".into()), email: "carl@example.be".into() }),
            to: vec![],
            cc: Vec::new(),
            date: 2_000 + uid as i64,
            flags: rustle_domain::Flags { seen, ..Default::default() },
            size,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        };
        store.upsert_messages(other_inbox, &[mail(1, "Agenda", false, 150), mail(2, "Zoo trip", true, 50)]).unwrap();
        let both = [inbox, other_inbox];
        let list = |f: &QuickFilter, order: ListOrder, limit: u32| -> Vec<String> {
            store.list_messages_in(&both, f, order, limit).unwrap().into_iter().map(|m| m.subject).collect()
        };
        let none = QuickFilter::default();
        assert_eq!(
            list(&none, ListOrder::default(), 50),
            ["Zoo trip", "Agenda", "beta_test results", "Lunch?", "Invoice 100%"]
        );
        let by_size = ListOrder { by: SortBy::Size, ascending: true };
        assert_eq!(list(&none, by_size, 50), ["Zoo trip", "Lunch?", "Agenda", "beta_test results", "Invoice 100%"]);
        assert_eq!(list(&none, by_size, 3), ["Zoo trip", "Lunch?", "Agenda"], "the smallest of both, not of one");
        let by_subject = ListOrder { by: SortBy::Subject, ascending: true };
        assert_eq!(list(&none, by_subject, 2), ["Agenda", "beta_test results"]);
        let unread = QuickFilter { unread: true, ..Default::default() };
        assert_eq!(list(&unread, ListOrder::default(), 50), ["Agenda", "beta_test results", "Lunch?"]);
        let words = QuickFilter { text: "carl".into(), ..Default::default() };
        assert_eq!(list(&words, ListOrder::default(), 50), ["Zoo trip", "Agenda"]);
        let who = ListOrder { by: SortBy::Who, ascending: true };
        assert_eq!(list(&none, who, 50)[0], "Lunch?", "Anna first: the Correspondents order works on the mix");
        let rows = store.list_messages_in(&both, &none, ListOrder::default(), 1).unwrap();
        assert_eq!(rows[0].folder_id, other_inbox, "each row knows its own folder");
    }

    #[test]
    fn snoozed_mail_stays_hidden_when_filtering_or_sorting() {
        let (s, f) = folder_with_mail();
        let all = s.list_messages_filtered(f, &QuickFilter::default(), ListOrder::default(), 50, 0).unwrap();
        let lunch = all.iter().find(|m| m.subject == "Lunch?").unwrap().id;
        s.snooze(&[lunch], i64::MAX).unwrap();
        let by_size = ListOrder { by: SortBy::Size, ascending: true };
        assert!(!subjects(&s, f, &QuickFilter::default(), by_size).contains(&"Lunch?".to_string()));
        let unread = QuickFilter { unread: true, ..Default::default() };
        assert_eq!(subjects(&s, f, &unread, ListOrder::default()), ["beta_test results"]);
    }

    #[test]
    fn each_toggle_narrows_the_list() {
        let (s, f) = folder_with_mail();
        let all = ListOrder::default();
        assert_eq!(subjects(&s, f, &QuickFilter::default(), all), ["beta_test results", "Lunch?", "Invoice 100%"]);
        assert_eq!(
            subjects(&s, f, &QuickFilter { unread: true, ..Default::default() }, all),
            ["beta_test results", "Lunch?"]
        );
        assert_eq!(subjects(&s, f, &QuickFilter { flagged: true, ..Default::default() }, all), ["Lunch?"]);
        assert_eq!(subjects(&s, f, &QuickFilter { attachments: true, ..Default::default() }, all), ["Invoice 100%"]);
        let both = QuickFilter { unread: true, flagged: true, ..Default::default() };
        assert_eq!(subjects(&s, f, &both, all), ["Lunch?"]);
    }

    #[test]
    fn text_matches_subject_or_sender_and_wildcards_are_plain_signs() {
        let (s, f) = folder_with_mail();
        let all = ListOrder::default();
        let text = |t: &str| QuickFilter { text: t.into(), ..Default::default() };
        assert_eq!(subjects(&s, f, &text("anna"), all), ["Lunch?"]);
        assert_eq!(subjects(&s, f, &text("SHOP invoice"), all), ["Invoice 100%"]);
        assert_eq!(subjects(&s, f, &text("100%"), all), ["Invoice 100%"]);
        assert!(subjects(&s, f, &text("10_%"), all).is_empty(), "_ is not a wildcard");
        assert_eq!(subjects(&s, f, &text("a_t"), all), ["beta_test results"]);
        assert!(subjects(&s, f, &text("'; DROP TABLE messages; --"), all).is_empty());
        assert_eq!(subjects(&s, f, &QuickFilter::default(), all).len(), 3);
    }

    /// Review 23 Dec 2026 (STORAGE-1): SQLite's LIKE ignores case for A-Z only, so the
    /// quick filter missed "Été" when "été" was typed, unlike the search box.
    #[test]
    fn text_ignores_the_case_of_letters_outside_a_to_z() {
        let (s, f) = folder_with_mail();
        s.conn()
            .execute_batch(
                "UPDATE messages SET subject = 'Été plannen' WHERE uid = 1;
                 UPDATE messages SET from_name = 'Élodie Çelik', from_email = 'info@MÜLLER.de' WHERE uid = 2;
                 UPDATE messages SET subject = 'ΟΔΟΣΤΡΩΜΑ Отчёт' WHERE uid = 3;",
            )
            .unwrap();
        let found = |typed: &str| {
            let filter = QuickFilter { text: typed.into(), ..Default::default() };
            let one = subjects(&s, f, &filter, ListOrder::default());
            let all_inboxes = s.list_messages_in(&[f], &filter, ListOrder::default(), 50).unwrap();
            assert_eq!(all_inboxes.len(), one.len(), "All inboxes filters the same for {typed}");
            one.len()
        };
        // Subject, sender name and address; a small letter for a capital and the other way.
        for typed in ["été", "ÉTÉ", "élodie", "çelik", "ÇELIK", "müller", "отчёт", "ОТЧЁТ"] {
            assert_eq!(found(typed), 1, "{typed}");
        }
        // Greek sigma has a form of its own at the end of a word: a typed start of a word
        // still finds the longer word.
        for typed in ["ΟΔΟΣ", "οδοσ", "οδος"] {
            assert_eq!(found(typed), 1, "{typed}");
        }
        assert_eq!(found("ééé"), 0);
        assert_eq!(found("é_é"), 0, "_ is not a wildcard here either");
    }

    #[test]
    fn mail_from_contacts_only() {
        let (s, f) = folder_with_mail();
        s.conn()
            .execute_batch(
                "INSERT INTO contacts (id, account_id, source, etag, name)
                     SELECT 1, id, 'local', '', 'Anna' FROM accounts;
                 INSERT INTO contact_emails (contact_id, email) VALUES (1, 'ANNA@example.be');",
            )
            .unwrap();
        let only = QuickFilter { contacts: true, ..Default::default() };
        assert_eq!(subjects(&s, f, &only, ListOrder::default()), ["Lunch?"]);
    }

    #[test]
    fn contacts_filter_matches_unicode_senders_in_both_address_books() {
        let (store, folder) = folder_with_mail();
        let account = store.folder(folder).unwrap().account_id;
        store.upsert_contact(account, "c1", "e", "Anna", &["info@MÜLLER.de".into()]).unwrap();
        store.save_own_contact(None, "Bert", &["bert@müller.de".into()], 100).unwrap();
        store
            .conn()
            .execute_batch(
                "UPDATE messages SET from_email = 'info@MÜLLER.de' WHERE uid = 2;
                 UPDATE messages SET from_email = 'bert@müller.de' WHERE uid = 3;
                 UPDATE own_contact_emails SET email = 'BERT@MÜLLER.DE';",
            )
            .unwrap();
        let only = QuickFilter { contacts: true, ..Default::default() };
        assert_eq!(subjects(&store, folder, &only, ListOrder::default()), ["beta_test results", "Lunch?"]);
    }

    #[test]
    fn sorted_by_each_column_both_ways() {
        let (s, f) = folder_with_mail();
        let none = QuickFilter::default();
        let by = |by, ascending| ListOrder { by, ascending };
        assert_eq!(subjects(&s, f, &none, by(SortBy::From, true)), ["Lunch?", "beta_test results", "Invoice 100%"]);
        assert_eq!(subjects(&s, f, &none, by(SortBy::Subject, true)), ["beta_test results", "Invoice 100%", "Lunch?"]);
        assert_eq!(subjects(&s, f, &none, by(SortBy::Size, false)), ["Invoice 100%", "beta_test results", "Lunch?"]);
        assert_eq!(subjects(&s, f, &none, by(SortBy::Date, true)), ["Invoice 100%", "Lunch?", "beta_test results"]);
    }

    /// The orders behind a click on a column name.
    mod by_column {
        use rustle_domain::{Address, Flags, FolderRole, MessageHeaders};

        use super::super::*;

        fn person(name: &str, email: &str) -> Address {
            Address { name: (!name.is_empty()).then(|| name.to_string()), email: email.into() }
        }

        fn mail(uid: u32, subject: &str, from: Address, to: Vec<Address>) -> MessageHeaders {
            MessageHeaders {
                uid,
                subject: subject.into(),
                from: Some(from),
                to,
                cc: Vec::new(),
                date: 1_000 + uid as i64,
                flags: Flags::default(),
                size: 10,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            }
        }

        fn subjects(store: &Store, folder: FolderId, by: SortBy, ascending: bool) -> Vec<String> {
            let order = ListOrder { by, ascending };
            let found = store.list_messages_filtered(folder, &QuickFilter::default(), order, 50, 0).unwrap();
            found.into_iter().map(|m| m.subject).collect()
        }

        /// Four mails: who they are from, who they are to, and their marks all differ.
        fn store_with_mail(role: Option<FolderRole>) -> (Store, FolderId) {
            let store = Store::open_in_memory().unwrap();
            let acc = store.insert_account(&crate::tests::sample_config("me@example.com")).unwrap();
            let folder = store.upsert_folder(acc, "Folder", Some("/"), role).unwrap();
            let me = || person("Me", "ME@example.com");
            let mut mails = vec![
                mail(
                    1,
                    "one",
                    person("Dirk", "dirk@example.be"),
                    vec![person("", "zoe@example.be"), person("Al", "al@x.be")],
                ),
                mail(2, "two", me(), vec![person("Bea", "bea@example.be")]),
                mail(3, "three", person("", "carl@example.be"), vec![]),
                mail(4, "four", me(), vec![person("anna", "x@example.be")]),
            ];
            mails[0].flags = Flags { seen: true, flagged: true, ..Default::default() };
            mails[2].flags = Flags { seen: true, ..Default::default() };
            mails[1].has_attachments = true;
            mails[2].has_attachments = true;
            store.upsert_messages(folder, &mails).unwrap();
            (store, folder)
        }

        #[test]
        fn the_first_click_on_a_column_shows_what_matters_first() {
            let by_date = [SortBy::Date, SortBy::Flag, SortBy::Files];
            for by in [SortBy::From, SortBy::Subject, SortBy::Size, SortBy::To, SortBy::Who, SortBy::Read] {
                assert!(by.starts_ascending(), "{by:?}");
            }
            assert!(by_date.into_iter().all(|by| !by.starts_ascending()));
        }

        #[test]
        fn sorted_by_the_people_a_mail_is_to() {
            let (store, folder) = store_with_mail(Some(FolderRole::Sent));
            // No one, anna, Bea, then the address of a first person without a name.
            assert_eq!(subjects(&store, folder, SortBy::To, true), ["three", "four", "two", "one"]);
            assert_eq!(subjects(&store, folder, SortBy::To, false), ["one", "two", "four", "three"]);
        }

        #[test]
        fn sorted_by_the_marks_with_the_newest_first_among_equals() {
            let (store, folder) = store_with_mail(Some(FolderRole::Inbox));
            assert_eq!(subjects(&store, folder, SortBy::Flag, false), ["one", "four", "three", "two"]);
            assert_eq!(subjects(&store, folder, SortBy::Files, false), ["three", "two", "four", "one"]);
            assert_eq!(subjects(&store, folder, SortBy::Read, true), ["four", "two", "three", "one"], "unread first");
            assert_eq!(subjects(&store, folder, SortBy::Read, false), ["three", "one", "four", "two"]);
        }

        /// Correspondents: the sender for mail that came in, the first of the people it
        /// is to for mail that went out. The folder decides, and in a folder that is
        /// neither, whether the account itself sent the mail.
        #[test]
        fn sorted_by_who_the_mail_is_with() {
            // The Inbox goes by sender: carl@, Dirk, Me, Me (newest first).
            let (store, folder) = store_with_mail(Some(FolderRole::Inbox));
            assert_eq!(subjects(&store, folder, SortBy::Who, true), ["three", "one", "four", "two"]);
            assert_eq!(subjects(&store, folder, SortBy::Who, true), subjects(&store, folder, SortBy::From, true));
            // Sent goes by the people the mail is to.
            let (store, folder) = store_with_mail(Some(FolderRole::Sent));
            assert_eq!(subjects(&store, folder, SortBy::Who, true), subjects(&store, folder, SortBy::To, true));
            // A folder of the user's own: anna and Bea for the two mails the account sent
            // (its address in another case), carl@ and Dirk for the other two.
            let (store, folder) = store_with_mail(None);
            assert_eq!(subjects(&store, folder, SortBy::Who, true), ["four", "two", "three", "one"]);
            assert_eq!(subjects(&store, folder, SortBy::Who, false), ["one", "three", "two", "four"]);
        }

        #[test]
        fn correspondents_sort_alias_mail_by_recipient_except_in_incoming_folders() {
            for role in [None, Some(FolderRole::Archive), Some(FolderRole::Inbox), Some(FolderRole::Junk)] {
                let (store, folder) = store_with_mail(role);
                let account = store.folder(folder).unwrap().account_id;
                let aliases = [person("Other", "CARL@example.be"), person("Work", "DIRK@example.be")];
                store.set_aliases(account, &aliases).unwrap();
                let sorted = subjects(&store, folder, SortBy::Who, true);
                if matches!(role, Some(FolderRole::Inbox | FolderRole::Junk)) {
                    assert_eq!(sorted, ["three", "one", "four", "two"]);
                } else {
                    // Carl has no recipient and Dirk wrote to Zoe. They sort first and last.
                    assert_eq!(sorted, ["three", "four", "two", "one"]);
                    store.conn().execute("UPDATE accounts SET aliases = 'broken'", []).unwrap();
                    assert_eq!(subjects(&store, folder, SortBy::Who, true), ["four", "two", "three", "one"]);
                }
            }
        }

        /// Review: one row with an unreadable list of people made the whole folder look
        /// empty when sorted on To or Correspondents.
        #[test]
        fn a_row_with_a_broken_list_of_people_sorts_as_mail_to_no_one() {
            let (store, folder) = store_with_mail(Some(FolderRole::Sent));
            for broken in ["", "[{\"name\":", "not json"] {
                store.conn().execute("UPDATE messages SET to_json = ?1 WHERE uid = 2", [broken]).unwrap();
                assert_eq!(subjects(&store, folder, SortBy::To, true), ["three", "two", "four", "one"], "{broken:?}");
                assert_eq!(subjects(&store, folder, SortBy::Who, false), ["one", "four", "three", "two"], "{broken:?}");
            }
        }
    }

    #[test]
    fn contacts_filter_includes_local_own_contacts_and_default_sort_uses_index() {
        let (store, folder) = folder_with_mail();
        store.save_own_contact(None, "Bert Local", &["bert@example.be".into()], 100).unwrap();
        let got = subjects(&store, folder, &QuickFilter { contacts: true, ..Default::default() }, ListOrder::default());
        assert_eq!(got, ["beta_test results"]);

        let conn = store.conn();
        let mut stmt = conn
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE folder_id = ?1 ORDER BY {} LIMIT 50",
                ListOrder::default().sql()
            ))
            .unwrap();
        let plans: Vec<String> =
            stmt.query_map([folder.0], |r| r.get(3)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        let joined = plans.join("\n");
        assert!(joined.contains("messages_folder_date_uid_id"), "{joined}");
        assert!(!joined.contains("TEMP B-TREE"), "{joined}");
    }

    #[test]
    fn a_folder_role_is_found_without_listing_every_folder() {
        let store = Store::open_in_memory().unwrap();
        let acc = store.insert_account(&sample_config("me@example.com")).unwrap();
        store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        assert!(store.has_folder_with_role(acc, FolderRole::Inbox).unwrap());
        assert!(!store.has_folder_with_role(acc, FolderRole::All).unwrap());
        store.upsert_folder(acc, "[Gmail]/All Mail", Some("/"), Some(FolderRole::All)).unwrap();
        assert!(store.has_folder_with_role(acc, FolderRole::All).unwrap());
    }
}
