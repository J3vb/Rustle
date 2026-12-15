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
        format!("{column} {dir}, date DESC, uid DESC")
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
