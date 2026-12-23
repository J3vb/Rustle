//! Colour tags on a server that cannot keep them (Exchange: no `\*` in its
//! PERMANENTFLAGS): they are kept here. A mail is known by its headers, not by its row,
//! so a move or a folder read all over again gives the tags back. A sync adds them to
//! what the server says.

use std::collections::HashMap;

use rusqlite::{Connection, params};
use rustle_domain::{Flags, FolderId, MessageId};

use crate::{Result, Store};

/// What tells one mail apart, wherever it is, for a row of `messages` named `m`: its
/// Message-ID, date and sender, or without a Message-ID also the subject and size.
macro_rules! mail_of {
    () => {
        "CASE WHEN trim(coalesce(m.message_id_header, '')) != ''
         THEN json_array(m.message_id_header, m.date, coalesce(m.from_email, ''))
         ELSE json_array(m.subject, coalesce(m.from_email, ''), m.date, m.size) END"
    };
}

impl Store {
    /// The tag change went through for these mails. `keep`: it was put on and the server
    /// cannot keep it, so it is kept here. Else it was taken off, or the server has it:
    /// nothing is kept for it any more.
    pub fn keep_tag_here(&self, ids: &[MessageId], tag: usize, keep: bool) -> Result<()> {
        let bit = Flags::default().with_tag(tag, true).to_bits();
        // No sync can bring these back, so they go to disk at once.
        self.durable(|conn| {
            let tx = conn.unchecked_transaction()?;
            {
                let mut add = tx.prepare(concat!(
                    "INSERT INTO kept_tags (account_id, mail, flags)
                     SELECT f.account_id, ",
                    mail_of!(),
                    ", ?2 FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1
                     ON CONFLICT (account_id, mail) DO UPDATE SET flags = flags | ?2"
                ))?;
                let mut take_off = tx.prepare(concat!(
                    "UPDATE kept_tags SET flags = flags & ~?2 WHERE (account_id, mail) IN (
                     SELECT f.account_id, ",
                    mail_of!(),
                    " FROM messages m JOIN folders f ON f.id = m.folder_id WHERE m.id = ?1)"
                ))?;
                for id in ids {
                    let change = if keep { &mut add } else { &mut take_off };
                    change.execute(params![id.0, bit])?;
                }
            }
            if !keep {
                tx.execute("DELETE FROM kept_tags WHERE flags = 0", [])?;
            }
            tx.commit()?;
            Ok(())
        })
    }
}

/// Does the folder's account keep any tag here? Most do not, and are spared the work.
fn any_for(conn: &Connection, folder: FolderId) -> rusqlite::Result<bool> {
    conn.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM kept_tags k JOIN folders f ON f.account_id = k.account_id WHERE f.id = ?1)",
    )?
    .query_row([folder.0], |r| r.get(0))
}

/// The tag bits kept here for the folder's mail, by UID: a sync adds them to the flags
/// it read from the server.
pub(crate) fn in_folder(conn: &Connection, folder: FolderId) -> rusqlite::Result<HashMap<u32, i64>> {
    if !any_for(conn, folder)? {
        return Ok(HashMap::new());
    }
    let mut stmt = conn.prepare_cached(concat!(
        "SELECT m.uid, k.flags FROM folders f
         CROSS JOIN messages m ON m.folder_id = f.id
         CROSS JOIN kept_tags k ON k.account_id = f.account_id AND k.mail = ",
        mail_of!(),
        " WHERE f.id = ?1"
    ))?;
    stmt.query_map([folder.0], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
}

/// Put the kept tags on the folder's mail again, after its headers were stored.
pub(crate) fn give_back(conn: &Connection, folder: FolderId) -> rusqlite::Result<()> {
    let kept = in_folder(conn, folder)?;
    let mut stmt = conn.prepare_cached("UPDATE messages SET flags = flags | ?3 WHERE folder_id = ?1 AND uid = ?2")?;
    for (uid, bits) in kept {
        stmt.execute(params![folder.0, uid, bits])?;
    }
    Ok(())
}
