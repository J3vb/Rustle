//! Where the next unread mail that is not loaded yet stands, so the list is read only
//! when there is one, and only as far as that mail.

use std::collections::{HashMap, HashSet};

use rustle_domain::{MessageId, MessageSummary};
use tracing::{debug, error};

use super::MailState;

impl MailState {
    /// How many rows of this view stand above the first unread mail that is not loaded.
    /// `None`: every unread mail of the view is loaded already.
    pub(super) fn unread_below(&self) -> Option<usize> {
        let found = match &self.search {
            Some(query) => self.unread_result_below(query),
            None => self.unread_row_below(),
        };
        let above = found.unwrap_or_else(|e| {
            error!(error = %e, "could not look for unread mail further down");
            None
        });
        debug!(?above, "unread mail further down the list");
        above
    }

    fn unread_row_below(&self) -> rustle_storage::Result<Option<usize>> {
        let folders = self.active_folder_ids();
        let unread = self.store.unread_filtered(&folders, &self.quick)?;
        if unread.is_empty() {
            return Ok(None);
        }
        let loaded: HashSet<MessageId> = self.loaded().map(|m| m.id).collect();
        let wanted: HashSet<MessageId> = unread
            .into_iter()
            .filter(|(folder, uid, id)| !loaded.contains(id) && self.held.get(&(*folder, *uid)) != Some(id))
            .map(|(.., id)| id)
            .collect();
        self.store.rows_above(&folders, &self.quick, self.list_order, &wanted)
    }

    fn unread_result_below(&self, query: &str) -> rustle_storage::Result<Option<usize>> {
        let scope = self.search_scope();
        let unread = self.store.search_unread(query, &scope, self.search_order)?;
        if unread.is_empty() {
            return Ok(None);
        }
        let accounts: HashMap<_, _> =
            self.accounts.iter().flat_map(|t| t.folders.iter().map(|f| (f.id, t.account.id))).collect();
        // Search lists one copy of a mail: an unread copy of a listed one is no result.
        let copy = |m: &MessageSummary| {
            let id = m.message_id_header.clone().filter(|id| !id.trim().is_empty())?;
            Some((accounts.get(&m.folder_id).copied(), id))
        };
        let loaded: HashSet<MessageId> = self.loaded().map(|m| m.id).collect();
        let listed: HashSet<_> = self.loaded().filter_map(copy).collect();
        let wanted: HashSet<MessageId> = unread
            .iter()
            .filter(|m| !loaded.contains(&m.id) && !self.is_held(m) && !copy(m).is_some_and(|c| listed.contains(&c)))
            .map(|m| m.id)
            .collect();
        if wanted.is_empty() {
            return Ok(None);
        }
        self.store.search_rows_above(query, &scope, self.search_order, &wanted)
    }
}
