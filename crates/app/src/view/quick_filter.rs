//! The quick filter bar above the mail list: Unread, Flagged, Attachment, Contacts,
//! words to look for, and the order of the list. The rules live in `state/quick.rs`;
//! the list is read from the store with the filter in SQL.

use gpui::prelude::*;
use gpui::{Context, Entity, Focusable, Subscription, Window, div, px};
use rustle_storage::{QuickFilter, SortBy};

use super::MailView;
use crate::input::{Changed, TextInput};
use crate::theme::{Theme, scaled};

gpui::actions!(quick_filter, [FocusQuickFilter]);

/// The text box of the bar, made once per window.
pub(super) fn text_box(cx: &mut Context<MailView>) -> (Entity<TextInput>, Subscription) {
    let input = cx.new(|cx| TextInput::new("Filter this folder   Ctrl Shift K", 0, cx).named("Filter this folder"));
    let sub = cx.subscribe(&input, |this: &mut MailView, input, _: &Changed, cx| {
        let text = input.read(cx).text().to_string();
        let filter = QuickFilter { text, ..this.state.quick_filter().clone() };
        this.set_quick_filter(filter, cx);
    });
    (input, sub)
}

const TOGGLES: [(&str, &str); 4] = [
    ("quick-unread", "Unread"),
    ("quick-flagged", "Flagged"),
    ("quick-attachments", "Attachment"),
    ("quick-contacts", "Contacts"),
];

const SORTS: [(SortBy, &str, &str); 4] = [
    (SortBy::Date, "sort-date", "Date"),
    (SortBy::From, "sort-from", "From"),
    (SortBy::Subject, "sort-subject", "Subject"),
    (SortBy::Size, "sort-size", "Size"),
];

fn toggled(f: &QuickFilter, ix: usize) -> bool {
    [f.unread, f.flagged, f.attachments, f.contacts][ix]
}

fn flip(f: &QuickFilter, ix: usize) -> QuickFilter {
    let mut f = f.clone();
    match ix {
        0 => f.unread = !f.unread,
        1 => f.flagged = !f.flagged,
        2 => f.attachments = !f.attachments,
        _ => f.contacts = !f.contacts,
    }
    f
}

fn chip(id: &'static str, label: String, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .flex_none()
        .items_center()
        .h(scaled(22.))
        .px_2()
        .rounded(px(11.))
        .border_1()
        .cursor_pointer()
        .when(on, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
        .when(!on, |d| d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover())))
        .child(label)
}

impl MailView {
    pub(super) fn set_quick_filter(&mut self, filter: QuickFilter, cx: &mut Context<Self>) {
        self.state.set_quick_filter(filter);
        self.after_list_change(cx);
    }

    pub(super) fn sort_list(&mut self, by: SortBy, cx: &mut Context<Self>) {
        self.state.sort_by(by);
        self.settings.list_order = self.state.list_order();
        self.settings_file.save(&self.settings);
        self.after_list_change(cx);
    }

    pub(super) fn clear_quick_filter(&mut self, cx: &mut Context<Self>) {
        self.quick_text.update(cx, |input, cx| input.set_text("", cx));
        self.set_quick_filter(QuickFilter::default(), cx);
    }

    /// The list was read again: start at its top. The open mail stays open when it
    /// is still in the list (the state keeps it selected).
    fn after_list_change(&mut self, cx: &mut Context<Self>) {
        self.list_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    pub(super) fn focus_quick_filter(&mut self, _: &FocusQuickFilter, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.quick_text.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.quick_text.update(cx, |input, cx| input.select_everything(cx));
    }

    /// The bar under the list header. Not shown for search results.
    /// What the mail list shows when it is empty.
    pub(super) fn render_empty_list(&self) -> gpui::Div {
        let text = if self.state.search.is_some() {
            "Nothing found"
        } else if !self.state.quick_filter().is_empty() {
            "No messages match the filter"
        } else {
            "No messages"
        };
        div().flex_1().flex().items_center().justify_center().text_sm().text_color(Theme::muted()).child(text)
    }

    /// A mail from a notice opens: it may not pass the filter, so the whole folder shows.
    pub(super) fn clear_quick_filter_for(&mut self, cx: &mut Context<Self>) {
        if !self.state.quick_filter().is_empty() {
            self.clear_quick_filter(cx);
        }
    }

    pub(super) fn render_quick_filter(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.state.search.is_some() || self.state.all_inboxes {
            return None;
        }
        let filter = self.state.quick_filter().clone();
        let order = self.state.list_order();
        let mut toggles = div().flex().flex_wrap().items_center().gap_1();
        for (ix, (id, label)) in TOGGLES.iter().enumerate() {
            let now = filter.clone();
            toggles = toggles.child(
                chip(id, (*label).to_string(), toggled(&filter, ix))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_quick_filter(flip(&now, ix), cx))),
            );
        }
        if !filter.is_empty() {
            toggles = toggles.child(
                div()
                    .id("quick-clear")
                    .debug_selector(|| "quick-clear".into())
                    .px_1()
                    .cursor_pointer()
                    .text_color(Theme::link())
                    .child("Clear")
                    .on_click(cx.listener(|this, _, _, cx| this.clear_quick_filter(cx))),
            );
        }
        let mut sorts = div().flex().items_center().gap_1().child(div().pr_1().child("Sort"));
        // An order chosen by a click on a column name (flag, To...) has no chip of its
        // own: it gets one while it is the order, so the bar always says how the list is
        // sorted, also when that column is not shown.
        let other = (!SORTS.iter().any(|(by, ..)| *by == order.by)).then(|| {
            let label = match order.by {
                SortBy::To => "To",
                SortBy::Who => "Correspondents",
                SortBy::Flag => "Flag",
                SortBy::Files => "Attachment",
                _ => "Read",
            };
            (order.by, "sort-other", label)
        });
        for (by, id, label) in SORTS.into_iter().chain(other) {
            let on = order.by == by;
            let arrow = match (on, order.ascending) {
                (false, _) => "",
                (true, true) => " ↑",
                (true, false) => " ↓",
            };
            sorts = sorts.child(
                chip(id, format!("{label}{arrow}"), on)
                    .on_click(cx.listener(move |this, _, _, cx| this.sort_list(by, cx))),
            );
        }
        Some(
            div()
                .debug_selector(|| "quick-filter".into())
                .flex()
                .flex_col()
                .flex_none()
                .gap_1()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(Theme::border())
                .text_xs()
                .text_color(Theme::muted())
                .child(div().h(scaled(26.)).child(self.quick_text.clone()))
                .child(div().flex().flex_wrap().items_center().justify_between().gap_2().child(toggles).child(sorts)),
        )
    }
}
