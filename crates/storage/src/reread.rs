//! Subjects and names that an older version could not read (Chinese, Japanese, Korean
//! mail, 8-bit mail without a charset): their headers are read once more.

use rusqlite::params;
use rustle_domain::{FolderId, MessageHeaders};

use crate::{Result, Store, write_tx};

/// Set in `ui_state` once a folder is done.
fn done_key(folder: FolderId) -> String {
    format!("headers.charsets.{}", folder.0)
}

impl Store {
    /// The UIDs in this folder whose subject or names hold what an unread character set
    /// left behind: replacement marks, or the codes of Japanese mail (`$B ... (B`).
    /// `None` once the folder is done.
    pub fn garbled_headers(&self, folder: FolderId) -> Result<Option<Vec<u32>>> {
        if self.ui_state(&done_key(folder))?.is_some() {
            return Ok(None);
        }
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT uid FROM (
                 SELECT uid, subject || ' ' || coalesce(from_name, '') || ' ' || to_json || ' ' || coalesce(cc_json, '') AS words
                 FROM messages WHERE folder_id = ?1)
             WHERE instr(words, char(65533)) OR ((instr(words, '$B') OR instr(words, '$@')) AND instr(words, '('))",
        )?;
        let uids = stmt.query_map([folder.0], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
        Ok(Some(uids))
    }

    /// Store the subject and names of headers read again, and nothing else of them.
    /// Downloaded text that is garbled in the search index is indexed again at the next
    /// start. The folder is then done.
    pub fn save_reread_headers(&self, folder: FolderId, headers: &[MessageHeaders]) -> Result<()> {
        let mut conn = self.conn();
        let tx = write_tx(&mut conn)?;
        {
            let mut mail = tx.prepare(
                "UPDATE messages SET subject = ?3, from_name = ?4, from_email = ?5, to_json = ?6, cc_json = ?7
                 WHERE folder_id = ?1 AND uid = ?2",
            )?;
            // The names offered while typing an address were taken from the same headers.
            let mut person = tx.prepare(
                "UPDATE known_addresses SET name = ?3
                 WHERE account_id = (SELECT account_id FROM folders WHERE id = ?1) AND email = ?2
                   AND instr(name, char(65533))",
            )?;
            // An answer without headers says nothing: what is stored stays.
            for m in headers.iter().filter(|m| !m.subject.is_empty() || m.from.is_some()) {
                mail.execute(params![
                    folder.0,
                    m.uid as i64,
                    m.subject,
                    m.from.as_ref().and_then(|a| a.name.clone()),
                    m.from.as_ref().map(|a| a.email.clone()),
                    serde_json::to_string(&m.to).unwrap_or_else(|_| "[]".into()),
                    serde_json::to_string(&m.cc).unwrap_or_else(|_| "[]".into()),
                ])?;
                for a in m.from.iter().chain(&m.to).chain(&m.cc).filter(|a| a.name.is_some()) {
                    person.execute(params![folder.0, a.email.to_lowercase(), a.name])?;
                }
            }
        }
        tx.execute(
            "UPDATE message_bodies SET indexed = 0 WHERE message_id IN (
                 SELECT m.id FROM messages m JOIN message_search s ON s.rowid = m.id
                 WHERE m.folder_id = ?1 AND (instr(s.body, char(65533)) OR instr(s.body, '$B')))",
            [folder.0],
        )?;
        tx.execute("INSERT OR REPLACE INTO ui_state (name, value) VALUES (?1, '1')", [done_key(folder)])?;
        tx.commit()?;
        Ok(())
    }
}
