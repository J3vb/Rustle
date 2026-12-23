//! The search box: waiting for a pause in typing, searching, and ending a search.

use super::*;
use crate::icons::{Icon, icon};
use crate::theme::scaled;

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

    /// The box of the top bar: the text, then the cross that empties it, or its key
    /// while there is nothing to empty.
    pub(super) fn render_search_field(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.search.focus_handle(cx);
        let typed = !self.search.read(cx).text().is_empty();
        let line = scaled(28.);
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(scaled(30.))
            .pl(px(10.))
            .pr(px(4.))
            .bg(Theme::bg())
            .border_1()
            .border_color(if focus.is_focused(window) { Theme::accent() } else { Theme::input_border() })
            .rounded(px(4.))
            .cursor(gpui::CursorStyle::IBeam)
            // A click on the box around the text is a click in the text box too.
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                window.focus(&focus, cx);
                window.prevent_default();
            })
            // The text, and the key beside it. In a narrow box the key gives way: it moves
            // to a second line that is cut off.
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .content_start()
                    .flex_1()
                    .min_w_0()
                    .h(line)
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .h(line)
                            .items_center()
                            .when(typed, |d| d.min_w_0())
                            .when(!typed, |d| d.min_w(scaled(60.)))
                            .child(self.search.clone()),
                    )
                    .when(!typed, |d| {
                        d.child(
                            div().flex().flex_none().h(line).items_center().pl(px(6.)).child(
                                div()
                                    .debug_selector(|| "search-key".into())
                                    .mr(px(3.))
                                    .px(px(5.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(Theme::input_border())
                                    .font_family(Theme::mono_family())
                                    .text_xs()
                                    .text_color(Theme::muted())
                                    .child("Ctrl E"),
                            ),
                        )
                    }),
            )
            .when(typed, |d| {
                d.child(
                    div()
                        .id("search-empty")
                        .debug_selector(|| "search-empty".into())
                        .role(gpui::Role::Button)
                        .aria_label("Empty the search box")
                        // The box below opens the search panel on a click; this click must not.
                        .occlude()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(scaled(22.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .child(icon(Icon::WinClose, 12., Theme::muted()))
                        .on_click(cx.listener(|this, _, window, cx| this.empty_search(window, cx))),
                )
            })
    }

    /// The cross in the box: back to the folder, ready to type again. Ctrl+Z in the
    /// box brings the text back.
    fn empty_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        tracing::debug!("search box emptied with its button");
        self.search.update(cx, |input, cx| input.clear(window, cx));
        self.close_search_panel(cx);
        self.quiet_suggestions(cx);
        window.focus(&self.search.focus_handle(cx), cx);
    }

    /// The search text changed. Wait for a pause in typing, then search off the UI
    /// thread, so the window never stalls on a big mailbox.
    pub(super) fn search_typed(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_round += 1;
        let round = self.search_round;
        let wanted = query.trim().to_string();
        self.search_panel.empty = wanted.is_empty();
        if self.search_panel.quiet_text.as_ref() != Some(&wanted) {
            self.search_panel.quiet_text = None;
        }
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
                    && view.search_panel.quiet_text.as_ref() != Some(&wanted)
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

    /// Leave the search box and walk the results with the arrow keys.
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
