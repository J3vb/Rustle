//! The selected mail: one row, several rows, keys that move the selection, next unread.

use super::*;

impl MailState {
    /// A plain click: this row and no other.
    pub fn select_message(&mut self, index: usize) {
        if index < self.messages.len() {
            self.selected_message = Some(index);
            self.marked.clear();
            self.anchor = Some(self.messages[index].id);
        }
    }

    /// Ctrl+click: add the row to the selection, or take it out again.
    pub fn toggle_marked(&mut self, index: usize) {
        let Some(id) = self.messages.get(index).map(|m| m.id) else { return };
        if self.marked.is_empty()
            && let Some(open) = self.selected().map(|m| m.id)
        {
            self.marked.insert(open);
        }
        if self.marked.remove(&id) {
            if self.selected_message == Some(index) {
                self.selected_message = self.messages.iter().position(|m| self.marked.contains(&m.id));
            }
        } else {
            self.marked.insert(id);
            self.selected_message = Some(index);
        }
        self.anchor = Some(id);
        self.settle_marks();
    }

    /// Shift+click: every row from where the selection started up to this one.
    pub fn select_range_to(&mut self, index: usize) {
        if index >= self.messages.len() {
            return;
        }
        let anchor = self
            .anchor
            .and_then(|id| self.messages.iter().position(|m| m.id == id))
            .or(self.selected_message)
            .unwrap_or(index);
        self.anchor = Some(self.messages[anchor].id);
        let (from, to) = (anchor.min(index), anchor.max(index));
        self.marked = self.messages[from..=to].iter().filter(|m| !self.lives_elsewhere(m)).map(|m| m.id).collect();
        self.selected_message = Some(index);
        self.settle_marks();
    }

    /// Shift+arrow: grow or shrink the selection by `delta` rows. Returns the row now under the cursor.
    pub fn extend_selection(&mut self, delta: isize) -> Option<usize> {
        if delta > 0 && self.selected_message.is_some_and(|i| i + 1 == self.messages.len()) {
            self.show_more();
        }
        // Paging may have reloaded an empty folder.
        let last = self.messages.len().checked_sub(1)? as isize;
        let mut next = match self.selected_message {
            Some(i) => (i as isize + delta).clamp(0, last) as usize,
            None => self.row_by_left_gap(delta).unwrap_or(0),
        };
        while self.lives_elsewhere(&self.messages[next]) {
            if delta == 0 || (delta < 0 && next == 0) {
                return self.selected_message;
            }
            if delta > 0 && next + 1 == self.messages.len() && !self.show_more() {
                return self.selected_message;
            }
            next = next.saturating_add_signed(delta.signum());
            if next >= self.messages.len() {
                return self.selected_message;
            }
        }
        self.select_range_to(next);
        Some(next)
    }

    /// Ctrl+A: every message in the list.
    pub fn select_all(&mut self) {
        if self.messages.is_empty() {
            return;
        }
        if self.selected_message.is_none() {
            self.selected_message = Some(0);
        }
        self.anchor = self.messages.first().map(|m| m.id);
        // Everything of this folder: sent answers shown in a conversation stay out.
        self.marked = self.messages.iter().filter(|m| !self.lives_elsewhere(m)).map(|m| m.id).collect();
        self.settle_marks();
    }

    /// Back to one selected row. Returns true if several were selected.
    pub fn clear_marks(&mut self) -> bool {
        let had = !self.marked.is_empty();
        self.marked.clear();
        self.anchor = self.selected().map(|m| m.id);
        had
    }

    /// A selection of one is just the open row.
    pub(super) fn settle_marks(&mut self) {
        if self.marked.len() == 1 {
            let only = self.marked.drain().next();
            self.selected_message = self.messages.iter().position(|m| Some(m.id) == only);
        }
    }

    pub fn is_selected(&self, index: usize) -> bool {
        if self.marked.is_empty() {
            self.selected_message == Some(index)
        } else {
            self.messages.get(index).is_some_and(|m| self.marked.contains(&m.id))
        }
    }

    /// The messages the next action applies to, in list order: the picked rows, or
    /// just the open one. A row that stands for a closed conversation brings all
    /// the mail of that conversation along.
    pub fn selection(&self) -> Vec<MessageId> {
        let rows: Vec<MessageId> = if self.marked.is_empty() {
            self.selected().map(|m| m.id).into_iter().collect()
        } else {
            self.messages.iter().filter(|m| self.marked.contains(&m.id)).map(|m| m.id).collect()
        };
        self.with_folded(rows)
    }

    /// These rows plus the mail folded under them.
    pub(super) fn with_folded(&self, rows: Vec<MessageId>) -> Vec<MessageId> {
        if self.folded.is_empty() {
            return rows;
        }
        let mut ids = Vec::with_capacity(rows.len());
        for id in rows {
            ids.push(id);
            // A whole conversation is the mail of this folder; sent answers stay where they are.
            ids.extend(self.folded.get(&id).into_iter().flatten().filter(|m| !self.lives_elsewhere(m)).map(|m| m.id));
        }
        ids
    }

    /// How many rows are selected. One row shows its message in the reading pane.
    pub fn selection_len(&self) -> usize {
        if self.marked.is_empty() { usize::from(self.selected().is_some()) } else { self.marked.len() }
    }

    /// True when the selected messages are all read (or all flagged), so the buttons can say what they will do.
    pub fn selection_all(&self, test: impl Fn(&MessageSummary) -> bool) -> bool {
        let ids: HashSet<MessageId> = self.selection().into_iter().collect();
        self.loaded().filter(|m| ids.contains(&m.id)).all(test)
    }

    /// Move the message selection by `delta` rows (negative is up). Returns the new index.
    pub fn move_selection(&mut self, delta: isize) -> Option<usize> {
        // Walking past the last row pulls in the next page.
        let at_end = match self.selected_message {
            Some(i) => i + 1 == self.messages.len(),
            None => self.left_gap == Some(self.messages.len()),
        };
        if delta > 0 && at_end {
            self.show_more();
        }
        // Paging may have reloaded an empty folder.
        let last = self.messages.len().checked_sub(1)? as isize;
        let next = match self.selected_message {
            Some(i) => (i as isize + delta).clamp(0, last) as usize,
            None => self.row_by_left_gap(delta).unwrap_or(if delta >= 0 { 0 } else { last as usize }),
        };
        self.select_message(next);
        Some(next)
    }

    /// The row `delta` steps from the place of a row that a refresh took away: one step
    /// down is the mail that moved up into it, one step up the mail above.
    fn row_by_left_gap(&self, delta: isize) -> Option<usize> {
        let gap = self.left_gap? as isize;
        let row = if delta > 0 { gap + delta - 1 } else { gap + delta };
        Some(row.clamp(0, self.messages.len().checked_sub(1)? as isize) as usize)
    }

    /// The next unread message below the selected one; after the last row, the
    /// first unread one from the top. A closed conversation with unread mail inside
    /// is opened at that mail. None when nothing else in the list is unread.
    pub fn select_next_unread(&mut self) -> Option<usize> {
        let page = self.limit;
        // Reading a whole big folder to find nothing keeps the window waiting.
        let unread_left = self.search.is_some()
            || self.active_folder_ids().iter().any(|&f| self.store.unread_messages(f).map_or(true, |u| !u.is_empty()));
        let row = loop {
            let n = self.messages.len();
            let sel = self.selected_message;
            let start = sel.map(|i| i + 1).or(self.left_gap).unwrap_or(0).min(n);
            let inside = sel.filter(|&i| self.folded_unread(i));
            if let Some(ix) = inside.or_else(|| (start..n).find(|&i| self.has_unread(i))) {
                break ix;
            }
            // Look beyond this page before wrapping back to the first row.
            if !unread_left || !self.has_more || self.limit == u32::MAX {
                match (0..start).find(|&i| Some(i) != sel && self.has_unread(i)) {
                    Some(ix) => break ix,
                    None => {
                        // Nothing found: later refreshes read the usual page again.
                        if self.limit != page {
                            self.limit = page;
                            self.reload_messages();
                        }
                        return None;
                    }
                }
            }
            self.limit = self.limit.saturating_mul(2);
            self.reload_messages();
        };
        self.clear_marks();
        // A closed conversation whose unread mail is inside: open it and go to that mail.
        let found = if self.folded_unread(row) {
            // The chosen head may still be unread while its read timer runs.
            let start = if self.selected_message == Some(row) { row + 1 } else { row };
            self.set_thread_open(row, true);
            let key = thread_key(&self.messages[row]);
            (start..self.messages.len())
                .take_while(|&i| thread_key(&self.messages[i]) == key)
                .find(|&i| !self.messages[i].flags.seen && !self.lives_elsewhere(&self.messages[i]))
                .unwrap_or(row)
        } else {
            row
        };
        self.select_message(found);
        Some(found)
    }

    /// Row `i` is unread, or stands for a closed conversation with unread mail in it.
    pub(super) fn has_unread(&self, i: usize) -> bool {
        (!self.messages[i].flags.seen && !self.lives_elsewhere(&self.messages[i])) || self.folded_unread(i)
    }

    /// Row `i` stands for a closed conversation with unread mail folded inside.
    pub(super) fn folded_unread(&self, i: usize) -> bool {
        self.folded
            .get(&self.messages[i].id)
            .is_some_and(|rest| rest.iter().any(|m| !m.flags.seen && !self.lives_elsewhere(m)))
    }

    pub fn select_first(&mut self) -> Option<usize> {
        self.selected_message = None;
        self.clear_marks();
        self.select_message(0);
        self.selected_message
    }

    pub fn select_last(&mut self) -> Option<usize> {
        self.selected_message = None;
        self.clear_marks();
        self.select_message(self.messages.len().saturating_sub(1));
        self.selected_message
    }
}
