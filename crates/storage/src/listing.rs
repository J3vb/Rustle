//! The message list of one folder, narrowed by the quick filter and in the order the
//! user picked. Everything runs in SQL on the folder's rows, so it stays fast in big
//! folders and needs no search index.

use rusqlite::types::Value;
use rustle_domain::{Address, Flags, FolderId, MessageId, MessageSummary};

use crate::{Result, Store};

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
}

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
        let column = match self.by {
            SortBy::Date => "date",
            SortBy::From => "lower(coalesce(nullif(from_name, ''), from_email, ''))",
            SortBy::Subject => "lower(subject)",
            SortBy::Size => "size",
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

impl Store {
    /// The messages of a folder that pass `filter`, in `order`.
    pub fn list_messages_filtered(
        &self,
        folder: FolderId,
        filter: &QuickFilter,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<MessageSummary>> {
        let mut sql = String::from(
            "SELECT id, uid, subject, from_name, from_email, to_json, date, flags, size, message_id_header,
                    has_attachments, thread
             FROM messages WHERE folder_id = ? AND id NOT IN (SELECT message_id FROM snoozed)",
        );
        let mut args: Vec<Value> = vec![Value::Integer(folder.0)];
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
            sql.push_str(" AND lower(from_email) IN (SELECT lower(email) FROM contact_emails)");
        }
        for word in filter.text.split_whitespace().take(8) {
            sql.push_str(
                " AND (subject LIKE ? ESCAPE '\\' OR from_name LIKE ? ESCAPE '\\' OR from_email LIKE ? ESCAPE '\\')",
            );
            let pattern = like_pattern(word);
            for _ in 0..3 {
                args.push(Value::Text(pattern.clone()));
            }
        }
        sql.push_str(&format!(" ORDER BY {} LIMIT ? OFFSET ?", order.sql()));
        args.push(Value::Integer(limit.into()));
        args.push(Value::Integer(offset.into()));
        let conn = self.conn();
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
            let from_email: Option<String> = r.get(4)?;
            let to_json: String = r.get(5)?;
            Ok(MessageSummary {
                id: MessageId(r.get(0)?),
                folder_id: folder,
                uid: r.get::<_, i64>(1)? as u32,
                subject: r.get(2)?,
                from: from_email.map(|email| Address { name: r.get(3).ok().flatten(), email }),
                to: serde_json::from_str(&to_json).unwrap_or_default(),
                date: r.get(6)?,
                flags: Flags::from_bits(r.get(7)?),
                size: r.get::<_, i64>(8)? as u32,
                message_id_header: r.get(9)?,
                has_attachments: r.get(10)?,
                thread: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::sample_config;
    use crate::{ListOrder, QuickFilter, SortBy};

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
    fn sorted_by_each_column_both_ways() {
        let (s, f) = folder_with_mail();
        let none = QuickFilter::default();
        let by = |by, ascending| ListOrder { by, ascending };
        assert_eq!(subjects(&s, f, &none, by(SortBy::From, true)), ["Lunch?", "beta_test results", "Invoice 100%"]);
        assert_eq!(subjects(&s, f, &none, by(SortBy::Subject, true)), ["beta_test results", "Invoice 100%", "Lunch?"]);
        assert_eq!(subjects(&s, f, &none, by(SortBy::Size, false)), ["Invoice 100%", "beta_test results", "Lunch?"]);
        assert_eq!(subjects(&s, f, &none, by(SortBy::Date, true)), ["Invoice 100%", "Lunch?", "beta_test results"]);
    }
}
