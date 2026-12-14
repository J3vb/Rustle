//! The quick filter above the list and the order of the list. Both change only the
//! folder view, not search results. They stay when another folder opens (the bar
//! shows them), until the user clears them.

use rustle_storage::{ListOrder, QuickFilter, SortBy};
use tracing::debug;

use super::{MESSAGE_PAGE, MailState};

impl MailState {
    pub fn quick_filter(&self) -> &QuickFilter {
        &self.quick
    }

    pub fn list_order(&self) -> ListOrder {
        self.list_order
    }

    /// Show only the folder's mail that passes `filter`.
    pub fn set_quick_filter(&mut self, filter: QuickFilter) {
        if filter == self.quick {
            return;
        }
        debug!(
            unread = filter.unread,
            flagged = filter.flagged,
            attachments = filter.attachments,
            contacts = filter.contacts,
            words = filter.text.split_whitespace().count(),
            "quick filter changed"
        );
        self.quick = filter;
        self.limit = MESSAGE_PAGE;
        self.clear_marks();
        self.reload_messages();
    }

    /// Sort on a column. The same column again turns the direction around; a new
    /// column starts newest first for the date and A to Z (small to big) for the rest.
    pub fn sort_by(&mut self, by: SortBy) {
        self.list_order = if self.list_order.by == by {
            ListOrder { by, ascending: !self.list_order.ascending }
        } else {
            ListOrder { by, ascending: by != SortBy::Date }
        };
        debug!(by = ?self.list_order.by, ascending = self.list_order.ascending, "list order changed");
        self.reload_messages();
    }

    /// Use a saved order (from the settings).
    pub fn set_list_order(&mut self, order: ListOrder) {
        if order != self.list_order {
            self.list_order = order;
            self.reload_messages();
        }
    }

    /// The list is grouped by conversation only in the plain view: newest first, no filter.
    pub(super) fn plain_view(&self) -> bool {
        self.quick.is_empty() && self.list_order == ListOrder::default()
    }
}
