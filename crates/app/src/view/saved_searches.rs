//! Saved searches: a search text (with filters like `from:` or `is:unread`) kept in
//! the folder list. One click runs it again; the cross takes it away.
//! Logs never hold the search text: it can name people.

use crate::click::once;
use gpui::{Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, div, px};
use rustle_storage::SavedSearch;

use super::MailView;
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

impl MailView {
    pub(super) fn load_saved_searches(store: &rustle_storage::Store) -> Vec<SavedSearch> {
        store.list_saved_searches().unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not read the saved searches");
            Vec::new()
        })
    }

    fn search_box_text(&self, cx: &Context<Self>) -> String {
        rustle_storage::saved_search_text(self.search.read(cx).text())
    }

    /// The text in the search box is not saved yet (and not too long to keep).
    fn can_save_search(&self, cx: &Context<Self>) -> bool {
        let text = self.search_box_text(cx);
        !text.is_empty()
            && text.len() <= rustle_storage::SAVED_SEARCH_MAX
            && !self.saved_searches.iter().any(|s| s.query.eq_ignore_ascii_case(&text))
    }

    fn save_current_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search_box_text(cx);
        let store = self.state.store().clone();
        match store.save_search(&text) {
            Ok(_) => tracing::info!("search saved"),
            Err(e) => tracing::error!(error = %e, "could not save the search"),
        }
        self.saved_searches = Self::load_saved_searches(&store);
        // Save sits over the results now: the keyboard stays with the search (Esc ends it).
        self.pending_focus = Some(gpui::Focusable::focus_handle(self.search.read(cx), cx));
        cx.notify();
    }

    pub(super) fn run_saved_search(&mut self, query: String, cx: &mut Context<Self>) {
        tracing::info!("saved search run");
        self.set_box_quietly(query, cx);
        self.search_now(cx);
        self.list_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    fn remove_saved_search(&mut self, id: i64, cx: &mut Context<Self>) {
        let store = self.state.store().clone();
        if let Err(e) = store.delete_saved_search(id) {
            tracing::error!(error = %e, "could not remove the saved search");
        }
        self.saved_searches = Self::load_saved_searches(&store);
        cx.notify();
    }

    /// "Save" beside the search box, while it holds a search that is not saved yet.
    pub(super) fn render_save_search(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.can_save_search(cx) {
            return None;
        }
        Some(
            div()
                .id("save-search")
                .debug_selector(|| "save-search".into())
                .flex_none()
                .h(scaled(24.))
                .px_2()
                .flex()
                .items_center()
                .rounded(px(3.))
                .text_xs()
                .text_color(Theme::muted())
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()).text_color(Theme::text()))
                .on_click(cx.listener(|this, _, _, cx| this.save_current_search(cx)))
                .child("Save search")
                .into_any_element(),
        )
    }

    /// The saved searches, for the folder list.
    pub(super) fn render_saved_searches(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if self.saved_searches.is_empty() {
            return None;
        }
        let current = self.state.search.clone().unwrap_or_default();
        let mut col = div()
            .flex()
            .flex_col()
            .flex_none()
            .mt_3()
            .child(div().px(px(6.)).pb(px(2.)).text_xs().text_color(Theme::muted()).child("Saved searches"));
        for (ix, s) in self.saved_searches.iter().enumerate() {
            let (id, query) = (s.id, s.query.clone());
            let active = rustle_storage::saved_search_text(&current).eq_ignore_ascii_case(&query);
            col = col.child(
                div()
                    .id(("saved-search", ix))
                    .debug_selector(move || format!("saved-search-{ix}"))
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .h(scaled(26.))
                    .pl(px(6.))
                    .pr(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_xs()
                    .when(active, |d| d.bg(Theme::hover()))
                    .hover(|s| s.bg(Theme::hover()))
                    .on_click(cx.listener({
                        let query = query.clone();
                        move |this, _, _, cx| this.run_saved_search(query.clone(), cx)
                    }))
                    .child(icon(Icon::Folder, 12., Theme::muted()))
                    .child(div().flex_1().truncate().text_color(Theme::text()).child(query))
                    .child(
                        div()
                            .id(("saved-search-remove", ix))
                            .debug_selector(move || format!("saved-search-remove-{ix}"))
                            .flex_none()
                            .px_1()
                            .rounded(px(3.))
                            .text_color(Theme::muted())
                            .hover(|s| s.bg(Theme::hover()).text_color(Theme::text()))
                            .on_click(once(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.remove_saved_search(id, cx);
                            })))
                            .child("×"),
                    ),
            );
        }
        Some(col)
    }
}

use gpui::prelude::FluentBuilder;
