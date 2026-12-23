//! The mail list: reading it from the store, conversations, search results, paging.

use super::*;

impl MailState {
    /// Re-read accounts, folders and the current message list from the store.
    pub fn reload(&mut self) {
        let accounts = match self.store.list_accounts() {
            Ok(a) => a,
            Err(e) => {
                error!(error = %e, "could not load accounts");
                self.status = Status::Error(e.to_string());
                return;
            }
        };
        let old_flags: Vec<(AccountId, bool)> = self.accounts.iter().map(|t| (t.account.id, t.needs_sign_in)).collect();
        self.accounts = accounts
            .into_iter()
            .map(|account| {
                let folders = self.store.list_folders(account.id).unwrap_or_default();
                let folders = arrange(&account.config.email, folders, &self.order);
                let needs_sign_in = old_flags.iter().any(|(id, f)| *id == account.id && *f);
                // The list renders and sorts many rows. Read aliases once per account.
                let aliases = self.store.aliases(account.id).unwrap_or_default();
                AccountTree { account, aliases, folders, needs_sign_in }
            })
            .collect();
        // Stable: accounts without a chosen place keep the order they were added in, after the others.
        self.accounts.sort_by_key(|t| self.order.account_place(&t.account.config.email));
        self.uncount_held();
        self.labels = self.account_labels();

        let still_exists =
            self.selected_folder.is_some_and(|sel| self.accounts.iter().any(|t| t.folders.iter().any(|f| f.id == sel)));
        if !self.close_all_inboxes_if_gone() && !still_exists {
            self.selected_folder = self.default_folder();
            // The list of All inboxes does not depend on that folder: its open mail stays open.
            if !self.all_inboxes {
                self.selected_message = None;
            }
        }
        self.reload_messages();
    }

    pub(super) fn default_folder(&self) -> Option<FolderId> {
        let first = self.accounts.first()?;
        // A folder on screen if there is one: not one you hid.
        self.first_shown(Some(first.account.id)).or_else(|| self.first_shown(None)).or_else(|| {
            first.folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).or(first.folders.first()).map(|f| f.id)
        })
    }

    pub(super) fn reload_messages(&mut self) {
        // One row more than shown tells whether there is more to load.
        let ask = self.limit.saturating_add(1);
        if let Some(only) = self.single {
            let found = match self.store.message_summary(only) {
                Ok(mail) => mail,
                Err(e) => return self.list_failed(e),
            };
            // It may have been moved by a sync: the folder follows, so Reply and Move know where it is.
            if let Some(m) = &found {
                self.selected_folder = Some(m.folder_id);
            }
            self.show_messages(found.into_iter().collect());
            return;
        }
        let found = match (&self.search, self.selected_folder) {
            (Some(q), _) => self.store.search_in(q, &self.search_scope(), self.search_order, ask),
            (None, _) if self.all_inboxes => self.load_folders(&self.inbox_ids(), ask),
            (None, Some(f)) => self.load_folders(&[f], ask),
            (None, None) => Ok(Vec::new()),
        };
        match found {
            Ok(messages) => {
                #[cfg(test)]
                self.list_reads.push(messages.len());
                self.show_messages(messages);
            }
            Err(e) => self.list_failed(e),
        }
    }

    /// Keep a failed list distinct from an empty one, without leaving old rows actionable.
    pub fn list_failed(&mut self, e: rustle_storage::StoreError) {
        error!(error = %e, "could not load the mail list");
        self.clear_body();
        self.show_messages(Vec::new());
        self.list_error = Some(match e {
            rustle_storage::StoreError::InvalidInput(message) => message.into(),
            _ => "Could not load messages. Try again or check the local mail store.".into(),
        });
    }

    /// What the list shows now.
    pub(super) fn list_key(&self) -> ListKey {
        ListKey {
            folder: self.selected_folder,
            all_inboxes: self.all_inboxes,
            quick: self.quick.clone(),
            search: self.search.clone(),
            place: self.search_place,
        }
    }

    /// Put a freshly read list on screen: at most `limit` messages, one more tells there are more.
    pub(super) fn show_messages(&mut self, mut found: Vec<MessageSummary>) {
        self.list_error = None;
        self.quick_pending = false;
        // A refreshed list may include mail the user never saw when clicking Empty.
        if let Some((_, warning)) = self.confirm_empty.take()
            && warning == self.status
        {
            self.status = Status::Idle;
        }
        // Counted before held mail is taken out: the one extra row may be a held one.
        self.has_more = found.len() > self.limit as usize;
        if !self.held.is_empty() {
            found.retain(|m| !self.is_held(m));
        }
        // A held delete can bring the extra row onto the page in its original order.
        if self.has_more && self.search.is_none() {
            self.keep_open_mail(&mut found);
        }
        let selected_uid = self.selected_message.and_then(|i| self.messages.get(i)).map(|m| m.id);
        // Where the cursor was, when this is a refresh of the list on screen.
        let key = self.list_key();
        let cursor = self.selected_message.or(self.left_gap).filter(|_| self.shown.as_ref() == Some(&key));
        let before: Vec<MessageId> =
            if cursor.is_some() { self.messages.iter().map(|m| m.id).collect() } else { Vec::new() };
        self.shown = Some(key);
        found.truncate(self.limit as usize);
        self.complete_threads(&mut found);
        self.add_own_replies(&mut found);
        if !self.held.is_empty() {
            // Own answers come from other folders: one of them can be held too.
            found.retain(|m| !self.is_held(m));
        }
        // The open message stays on screen: when newer mail of its conversation
        // came in and would fold it away, the conversation is shown opened.
        if let Some(open) = selected_uid.and_then(|id| found.iter().find(|m| m.id == id))
            && found
                .iter()
                .find(|m| thread_key(m) == thread_key(open) && !self.lives_elsewhere(m))
                .is_some_and(|newest| newest.id != open.id)
        {
            self.opened.insert(thread_key(open));
        }
        self.arrange(found);
        self.older_on_server = match (&self.search, self.selected_folder) {
            (None, Some(f)) if !self.all_inboxes => self.store.older_on_server(f).unwrap_or(0),
            _ => 0,
        };
        // Keep the same message selected after a refresh, even if its position moved.
        self.selected_message = selected_uid.and_then(|id| self.messages.iter().position(|m| m.id == id));
        self.left_gap =
            cursor.filter(|_| self.selected_message.is_none()).map(|c| gap_after(&before, c, &self.messages));
        if !self.marked.is_empty() {
            let present: HashSet<MessageId> = self.messages.iter().map(|m| m.id).collect();
            self.marked.retain(|id| present.contains(id));
            self.settle_marks();
        }
        if self.selected_message.is_some() {
            self.remember_pending_read();
        } else if !self.keep_reading() {
            self.clear_body();
        }
    }

    /// Turn loaded messages (newest first) into list rows: a conversation is one row,
    /// its newest mail, with the older ones folded away; an opened conversation has
    /// its mail on rows of their own, right under the newest.
    pub(super) fn arrange(&mut self, found: Vec<MessageSummary>) {
        self.folded.clear();
        if !self.grouping() {
            self.messages = found;
            return;
        }
        let mut order: Vec<i64> = Vec::new();
        let mut placed: HashSet<i64> = HashSet::new();
        let mut groups: HashMap<i64, Vec<MessageSummary>> = HashMap::new();
        for m in found {
            let key = thread_key(&m);
            // A conversation takes the place of its newest mail of this folder, so a sent
            // answer doesn't move it up.
            if !self.lives_elsewhere(&m) && placed.insert(key) {
                order.push(key);
            }
            groups.entry(key).or_default().push(m);
        }
        // A conversation is led by its newest mail of this folder. Sent answers only
        // come along with mail of this folder; on their own they are not shown.
        for group in groups.values_mut() {
            if let Some(lead) = group.iter().position(|m| !self.lives_elsewhere(m)) {
                let lead = group.remove(lead);
                group.insert(0, lead);
            } else {
                group.clear();
            }
        }
        self.opened.retain(|key| groups.get(key).is_some_and(|g| g.len() > 1));
        let mut rows = Vec::new();
        for key in order {
            let mut members = groups.remove(&key).unwrap_or_default();
            if members.len() > 1 && !self.opened.contains(&key) {
                let rest = members.split_off(1);
                self.folded.insert(members[0].id, rest);
            }
            rows.append(&mut members);
        }
        self.messages = rows;
    }

    /// Every loaded message: the rows, and the mail folded under them.
    pub(super) fn loaded(&self) -> impl Iterator<Item = &MessageSummary> {
        self.messages.iter().chain(self.folded.values().flatten())
    }

    pub(super) fn loaded_mut(&mut self) -> impl Iterator<Item = &mut MessageSummary> {
        self.messages.iter_mut().chain(self.folded.values_mut().flatten())
    }

    /// Arrange the rows again after conversations were opened, closed or lost mail,
    /// without asking the store: changes not yet confirmed by the server stay.
    pub(super) fn rearrange(&mut self, keep_selected: Option<MessageId>) {
        let mut all: Vec<MessageSummary> = std::mem::take(&mut self.messages);
        all.extend(std::mem::take(&mut self.folded).into_values().flatten());
        self.sort_rows(&mut all);
        self.arrange(all);
        self.selected_message = keep_selected.and_then(|id| self.messages.iter().position(|m| m.id == id));
    }

    /// Where row `index` stands in its conversation.
    pub fn thread_row(&self, index: usize) -> ThreadRow {
        let Some(m) = self.messages.get(index).filter(|_| self.grouping()) else { return ThreadRow::Single };
        let key = thread_key(m);
        if let Some(rest) = self.folded.get(&m.id) {
            let unread =
                usize::from(!m.flags.seen) + rest.iter().filter(|m| !m.flags.seen && !self.lives_elsewhere(m)).count();
            return ThreadRow::Lead {
                count: rest.len() + 1,
                unread,
                open: false,
                flagged: m.flags.flagged || rest.iter().any(|m| m.flags.flagged && !self.lives_elsewhere(m)),
                files: m.has_attachments || rest.iter().any(|m| m.has_attachments && !self.lives_elsewhere(m)),
                size: m.size as usize
                    + rest.iter().filter(|m| !self.lives_elsewhere(m)).map(|m| m.size as usize).sum::<usize>(),
            };
        }
        if index > 0 && thread_key(&self.messages[index - 1]) == key {
            return ThreadRow::Member;
        }
        let members = self.messages[index..].iter().take_while(|m| thread_key(m) == key);
        let (count, unread) = members.fold((0, 0), |(n, u), m| (n + 1, u + usize::from(!m.flags.seen)));
        if count > 1 {
            // Opened: every mail has its own row, so this row only speaks for itself.
            let unread = unread.min(usize::from(!m.flags.seen));
            ThreadRow::Lead {
                count,
                unread,
                open: true,
                flagged: m.flags.flagged,
                files: m.has_attachments,
                size: m.size as usize,
            }
        } else {
            ThreadRow::Single
        }
    }

    /// Open the conversation of row `index`, or close it. Closing from one of its
    /// older mails selects the newest. Returns false when the row is a mail on its own.
    pub fn set_thread_open(&mut self, index: usize, open: bool) -> bool {
        let row = self.thread_row(index);
        let wanted = match row {
            ThreadRow::Single => return false,
            ThreadRow::Lead { open: is_open, .. } => is_open != open,
            ThreadRow::Member => !open,
        };
        if !wanted {
            return false;
        }
        let key = thread_key(&self.messages[index]);
        let lead = self.messages.iter().find(|m| thread_key(m) == key).map(|m| m.id);
        let selected = self.selected().map(|m| m.id);
        let in_thread = |s: &Self, id: MessageId| s.messages.iter().any(|m| m.id == id && thread_key(m) == key);
        if open {
            self.opened.insert(key);
        } else {
            self.opened.remove(&key);
            // Its rows disappear into one: marks on them go, the selection moves to that one.
            let gone: HashSet<MessageId> =
                self.messages.iter().filter(|m| thread_key(m) == key && Some(m.id) != lead).map(|m| m.id).collect();
            self.marked.retain(|id| !gone.contains(id));
            if self.anchor.is_some_and(|a| gone.contains(&a)) {
                self.anchor = lead;
            }
        }
        let keep = match selected {
            Some(id) if !open && in_thread(self, id) => lead,
            other => other,
        };
        self.rearrange(keep);
        self.settle_marks();
        debug!(open, "conversation opened or closed");
        true
    }

    /// Click on the arrow of a conversation row.
    pub fn toggle_thread(&mut self, index: usize) -> bool {
        match self.thread_row(index) {
            ThreadRow::Lead { open, .. } => self.set_thread_open(index, !open),
            _ => false,
        }
    }

    /// Turn the conversation view on or off (a setting).
    pub fn set_conversations(&mut self, on: bool) {
        if self.conversations == on {
            return;
        }
        self.conversations = on;
        self.opened.clear();
        // Reload from storage so turning conversations off drops Sent-folder own replies
        // (and turning them on loads own replies into threads).
        self.reload_messages();
    }

    /// Show messages from every folder that match `query`. An empty query goes back to the folder.
    pub fn set_search(&mut self, query: &str) {
        let query = query.trim();
        let next = (!query.is_empty()).then(|| query.to_string());
        if next == self.search && self.list_error.is_none() {
            return;
        }
        if self.search.is_none() || next.is_none() {
            self.selected_message = None;
        }
        self.clear_marks();
        self.search = next;
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
        debug!(searching = self.search.is_some(), results = self.messages.len(), "search changed");
    }

    /// Show the results of a search that was run somewhere else (off the UI thread):
    /// up to `MESSAGE_PAGE + 1` matches for `query`, newest first.
    pub fn show_search(&mut self, query: &str, found: Vec<MessageSummary>) {
        let query = query.trim();
        if query.is_empty() {
            return self.set_search("");
        }
        if self.search.is_none() {
            self.selected_message = None;
        }
        if self.search.as_deref() != Some(query) {
            self.clear_marks();
        }
        self.search = Some(query.to_string());
        self.limit = MESSAGE_PAGE;
        debug!(results = found.len(), "search results shown");
        self.show_messages(found);
    }

    pub fn select_folder(&mut self, folder: FolderId) {
        if self.folder(folder).is_some_and(|f| !f.selectable) {
            return;
        }
        let was_searching = self.search.take().is_some();
        let was_all_inboxes = std::mem::take(&mut self.all_inboxes);
        if self.selected_folder == Some(folder) && !was_searching && !was_all_inboxes {
            return;
        }
        debug!(%folder, "folder selected");
        self.confirm_empty = None;
        self.opened.clear();
        self.selected_folder = Some(folder);
        self.selected_message = None;
        self.clear_marks();
        self.limit = MESSAGE_PAGE;
        self.reload_messages();
    }

    /// What the row under the last message should offer.
    pub fn footer(&self) -> ListFooter {
        if self.list_error.is_some() {
            return ListFooter::None;
        }
        if self.has_more {
            ListFooter::MoreHere
        } else if self.search.is_some() || self.all_inboxes {
            ListFooter::None
        } else if self.loading_older.is_some() && self.loading_older == self.selected_folder {
            ListFooter::LoadingOlder
        } else if self.older_on_server > 0 {
            ListFooter::OlderOnServer(self.older_on_server)
        } else {
            ListFooter::None
        }
    }

    /// Put the next page of stored messages in the list. Returns true if the list grew.
    pub fn show_more(&mut self) -> bool {
        if !self.has_more {
            return false;
        }
        self.limit = self.limit.saturating_add(MESSAGE_PAGE);
        let before = self.loaded_len();
        self.reload_messages();
        debug!(shown = self.loaded_len(), "more messages shown");
        self.loaded_len() > before
    }

    /// Ask the server for the next batch of mail older than what the open folder holds.
    pub fn load_older(&mut self) -> Vec<Command> {
        let ListFooter::OlderOnServer(_) = self.footer() else { return Vec::new() };
        let Some(folder) = self.selected_folder else { return Vec::new() };
        info!(%folder, "older mail requested");
        self.loading_older = Some(folder);
        vec![Command::LoadOlder(folder)]
    }
}

/// Which list the rows are: the folder (or search) and the filter.
#[derive(Clone, PartialEq)]
pub(super) struct ListKey {
    folder: Option<FolderId>,
    all_inboxes: bool,
    quick: rustle_storage::QuickFilter,
    search: Option<String>,
    place: SearchPlace,
}

/// The list size that holds the row with `above` rows above it, in whole pages and with a
/// row to spare: the open mail can take the last row (see `keep_open_mail`).
pub(super) fn page_holding(above: usize) -> u32 {
    let rows = u32::try_from(above).unwrap_or(u32::MAX).saturating_add(2);
    rows.div_ceil(MESSAGE_PAGE).saturating_mul(MESSAGE_PAGE)
}

/// How many of the new `rows` are above row `cursor` of the old list `before`: in front of
/// the first mail from there on that is still listed, or else after the last one above it.
fn gap_after(before: &[MessageId], cursor: usize, rows: &[MessageSummary]) -> usize {
    let now: HashMap<MessageId, usize> = rows.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
    let (above, below) = before.split_at(cursor.min(before.len()));
    let next = below.iter().find_map(|id| now.get(id).copied());
    next.or_else(|| above.iter().rev().find_map(|id| now.get(id).map(|i| i + 1))).unwrap_or(0)
}
