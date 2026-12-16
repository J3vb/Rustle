//! The bar above search results: where the search looked (with a click to look
//! elsewhere), Save search, chips that narrow the results down (Unread, Flagged,
//! Has file: they add or take away those words in the search box), and the order
//! (newest first or best match first).
//! Logs never hold the search text: it can name people.

use gpui::prelude::*;
use gpui::{Context, SharedString, div, px};
use rustle_storage::{SearchOrder, SearchQuery};

use super::MailView;
use crate::state::SearchPlace;
use crate::theme::{Theme, scaled};

/// A chip that narrows down: id, label, the word it adds, and every spelling of it
/// that it takes away again.
const NARROW: [(&str, &str, &str, &[&str]); 3] = [
    ("narrow-unread", "Unread", "is:unread", &["is:unread"]),
    ("narrow-flagged", "Flagged", "is:flagged", &["is:flagged", "is:starred"]),
    ("narrow-file", "Has file", "has:file", &["has:file", "has:files", "has:attachment", "has:attachments"]),
];

fn chip(id: &'static str, label: impl Into<SharedString>, on: bool) -> gpui::Stateful<gpui::Div> {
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
        .child(label.into())
}

/// Whether the search text already narrows to chip `ix`.
fn narrows(query: Option<&SearchQuery>, ix: usize) -> bool {
    query.is_some_and(|q| match ix {
        0 => q.unread == Some(true),
        1 => q.flagged,
        _ => q.has_attachment,
    })
}

/// The search text with chip `ix` turned around: its word added, or every spelling of it taken out.
pub(super) fn toggle_narrow(text: &str, ix: usize) -> String {
    let (_, _, word, spellings) = NARROW[ix];
    let on = narrows(SearchQuery::parse(text).as_ref(), ix);
    if on {
        let kept: Vec<&str> =
            text.split_whitespace().filter(|w| !spellings.iter().any(|s| s.eq_ignore_ascii_case(w))).collect();
        kept.join(" ")
    } else if text.trim().is_empty() {
        word.to_string()
    } else {
        format!("{} {word}", text.trim_end())
    }
}

impl MailView {
    fn narrow(&mut self, ix: usize, cx: &mut Context<Self>) {
        tracing::debug!(chip = NARROW[ix].0, "search narrowed or widened");
        let text = toggle_narrow(self.search.read(cx).text(), ix);
        self.search.update(cx, |input, cx| input.set_text(text, cx));
        // The chip is not the box: no suggestions for a word nobody is typing.
        self.quiet_suggestions(cx);
        self.search_now(cx);
        cx.notify();
    }

    fn look_elsewhere(&mut self, place: SearchPlace, cx: &mut Context<Self>) {
        // What is in the box now, not what was searched before the last key.
        self.search_now(cx);
        self.state.set_search_place(place);
        self.list_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    fn order_results(&mut self, order: SearchOrder, cx: &mut Context<Self>) {
        self.search_now(cx);
        self.state.set_search_order(order);
        self.list_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        cx.notify();
    }

    /// Shown above search results only (the quick filter bar is the folder's).
    pub(super) fn render_search_bar(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let text = self.state.search.clone()?;
        let query = SearchQuery::parse(&text);
        let now = self.state.search_place();
        let mut place = div().flex().flex_wrap().items_center().gap_2().child(
            div()
                .debug_selector(|| "search-looked-in".into())
                .text_color(Theme::text())
                .child(format!("Looked in {}", self.state.search_place_name(now))),
        );
        for other in self.state.search_places().into_iter().filter(|p| *p != now) {
            let (id, label): (&'static str, String) = match other {
                SearchPlace::All => ("look-all", "All accounts".into()),
                SearchPlace::Account => ("look-account", "Only this account".into()),
                SearchPlace::Folder => (
                    "look-folder",
                    format!("Only {}", self.state.search_place_name(other).replace("This folder · ", "")),
                ),
            };
            place = place.child(
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .cursor_pointer()
                    .text_color(Theme::link())
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.look_elsewhere(other, cx))),
            );
        }
        let mut narrow = div().flex().flex_wrap().items_center().gap_1().child(div().pr_1().child("Narrow down"));
        for (ix, (id, label, ..)) in NARROW.into_iter().enumerate() {
            narrow = narrow.child(
                chip(id, label, narrows(query.as_ref(), ix))
                    .on_click(cx.listener(move |this, _, _, cx| this.narrow(ix, cx))),
            );
        }
        let order = self.state.search_order();
        let mut sort = div().flex().items_center().gap_1().child(div().pr_1().child("Sort"));
        for (by, id, label) in
            [(SearchOrder::Newest, "results-newest", "Date ↓"), (SearchOrder::BestMatch, "results-best", "Best match")]
        {
            sort = sort.child(
                chip(id, label, order == by).on_click(cx.listener(move |this, _, _, cx| this.order_results(by, cx))),
            );
        }
        Some(
            div()
                .debug_selector(|| "search-bar".into())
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
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(place)
                        .children(self.render_save_search(cx)),
                )
                .child(div().flex().flex_wrap().items_center().justify_between().gap_2().child(narrow).child(sort)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::toggle_narrow;

    #[test]
    fn a_chip_adds_its_word_or_takes_every_spelling_away() {
        assert_eq!(toggle_narrow("factuur", 0), "factuur is:unread");
        assert_eq!(toggle_narrow("factuur is:unread", 0), "factuur");
        assert_eq!(toggle_narrow("", 2), "has:file");
        assert_eq!(toggle_narrow("HAS:Attachment anna has:file", 2), "anna");
        assert_eq!(toggle_narrow("is:starred", 1), "");
        assert_eq!(toggle_narrow("is:read", 0), "is:read is:unread", "read is not unread: added");
    }
}
