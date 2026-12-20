//! The search box: waiting for a pause in typing, searching, and ending a search.

use super::*;

/// A search starts this long after the last key, so typing a word is one search and not one per letter.
pub const SEARCH_DELAY: Duration = Duration::from_millis(150);

impl MailView {
    pub(super) fn focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.reader {
            return;
        }
        // The contacts screen has its own search box; the mail one is not on screen there.
        if self.screen == Screen::Contacts {
            let search = self.contacts.read(cx).search.clone();
            window.focus(&search.focus_handle(cx), cx);
            search.update(cx, |input, cx| input.select_everything(cx));
            return;
        }
        // Keep the keyboard in the editor or list that replaced the message pane.
        if !self.shows_actions() {
            return;
        }
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.search.update(cx, |input, cx| input.select_everything(cx));
        self.open_search_panel(cx);
    }

    pub(super) fn clear_search(&mut self, _: &ClearSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.set_text("", cx));
        self.close_search_panel(cx);
        self.quiet_suggestions(cx);
        window.focus(&self.focus, cx);
    }

    /// Leave the search box and walk the results with the arrow keys.
    /// The search text changed. Wait for a pause in typing, then search off the UI
    /// thread, so the window never stalls on a big mailbox.
    pub(super) fn search_typed(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_round += 1;
        let round = self.search_round;
        let wanted = query.trim().to_string();
        self.search_panel.empty = wanted.is_empty();
        if !wanted.is_empty() {
            // Text in the box: the panel is done. Emptying the box later (a folder click
            // ends a search) must not bring it back by itself.
            self.search_panel.open = false;
        }
        let typed = super::search_suggest::typed_word(&query);
        // The word changed: a pick from the old list must not be used by Enter.
        self.search_panel.pick = None;
        self.search_panel.suggestions.clear();
        self.close_suggestions(cx);
        if wanted.is_empty() {
            // Back to the folder: nothing to wait for.
            self.state.set_search("");
            self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
            return;
        }
        let store = self.state.store().clone();
        let scope = self.state.search_scope();
        let order = self.state.search_order();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            if !this.read_with(cx, |view, _| view.search_round == round).unwrap_or(false) {
                return;
            }
            let (found, people) = cx
                .background_spawn({
                    let query = wanted.clone();
                    let scope = scope.clone();
                    let needle = typed.as_ref().map(|(_, needle)| needle.clone());
                    async move {
                        let found = store.search_in(&query, &scope, order, crate::state::MESSAGE_PAGE + 1);
                        let people = needle.map(|n| store.suggest_addresses(&n).unwrap_or_default());
                        (found, people)
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                // Typed on meanwhile: a newer search is on its way.
                if view.search_round != round {
                    return;
                }
                if view.state.search_scope() != scope || view.state.search_order() != order {
                    return view.search_typed(wanted, cx);
                }
                match found {
                    Ok(found) => view.state.show_search(&wanted, found),
                    Err(e) => {
                        view.state.search = Some(wanted);
                        view.state.list_failed(e);
                        return cx.notify();
                    }
                }
                if let (Some((key, needle)), Some(people)) = (typed, people)
                    && view.search_panel.quiet_round != round
                {
                    let list = super::search_suggest::suggestions(key, &needle, people, view.folder_names());
                    view.show_suggestions(list, cx);
                }
                view.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            });
        })
        .detach();
    }

    /// Search for what is in the box right now, without waiting for a pause in typing.
    pub(super) fn search_now(&mut self, cx: &mut Context<Self>) {
        self.search_round += 1;
        let query = self.search.read(cx).text().to_string();
        self.state.set_search(&query);
    }

    pub(super) fn search_to_list(&mut self, _: &SearchToList, window: &mut Window, cx: &mut Context<Self>) {
        if self.use_picked_suggestion(cx) {
            return;
        }
        self.quiet_suggestions(cx);
        self.search_now(cx);
        self.close_search_panel(cx);
        self.remember_search(cx);
        window.focus(&self.focus, cx);
        if self.state.selected_message.is_none() {
            let ix = self.state.select_first();
            self.after_selection(ix, cx);
        }
    }

    /// A folder change ends the search: the box is emptied too, so it does not run again.
    pub(super) fn clear_search_box(&mut self, cx: &mut Context<Self>) {
        if !self.search.read(cx).text().is_empty() {
            self.search.update(cx, |input, cx| input.set_text("", cx));
        }
    }
}
