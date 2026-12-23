//! The panel under the search box: where to look (all accounts, this account, this
//! folder), buttons that add a filter to the search text, recent and saved searches,
//! and a line on what can be typed. It shows while the box is open and still empty;
//! once there is text, the results show instead.
//! Logs never hold a search text: it can name people.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, ElementId, Focusable, MouseButton, SharedString, div, px};
use rustle_domain::TAGS;

use super::MailView;
use super::top_bar::TITLE_BAR_H;
use crate::icons::{Icon, icon};
use crate::state::SearchPlace;
use crate::theme::{Theme, scaled};

/// The state of the panel, kept by the main view.
#[derive(Debug, Default)]
pub(super) struct SearchPanel {
    /// Opened by a click in the box or Ctrl+E; closed by Esc, a click elsewhere, or a pick.
    pub(super) open: bool,
    /// The box is empty (kept here so the web page can know it is covered without the box).
    pub(super) empty: bool,
    /// A row of choices folded open under the filter buttons.
    pub(super) more: Option<More>,
    /// The recent searches, last used first, read when the panel opens.
    pub(super) recent: Vec<String>,
    /// While typing: suggestions for the word being typed (see `search_suggest.rs`).
    pub(super) suggestions: Vec<super::search_suggest::Suggestion>,
    pub(super) pick: Option<usize>,
    pub(super) suggest_open: bool,
    /// The search round whose suggestions must not show: the keyboard left the box
    /// (a click on a mail) before they came.
    pub(super) quiet_round: u64,
    /// Text put in the box by a click (a saved search, a chip): nobody is typing it, so
    /// it gets no suggestions.
    pub(super) quiet_text: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum More {
    Date,
    Tag,
}

/// The filter buttons: id, label, the text they add, and whether a search starts
/// right away (a word like `from:` waits for the name).
const FILTERS: [(&str, &str, &str); 6] = [
    ("from", "From…", "from:"),
    ("to", "To…", "to:"),
    ("subject", "Subject…", "subject:"),
    ("file", "Has file", "has:file "),
    ("unread", "Unread", "is:unread "),
    ("flagged", "Flagged", "is:flagged "),
];

/// The dates under "Date": label and the text they add.
fn dates() -> [(&'static str, String); 4] {
    let year = chrono::Datelike::year(&chrono::Local::now());
    [
        ("Today", "after:today ".into()),
        ("Last 7 days", "after:7d ".into()),
        ("Last 30 days", "after:30d ".into()),
        ("This year", format!("after:{year}-01-01 ")),
    ]
}

fn chip(
    id: impl Into<ElementId>,
    selector: String,
    label: impl Into<SharedString>,
    on: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .h(scaled(26.))
        .px(px(11.))
        .rounded(px(13.))
        .border_1()
        .cursor_pointer()
        .when(on, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
        .when(!on, |d| d.border_color(Theme::input_border()).text_color(Theme::text()).hover(|s| s.bg(Theme::hover())))
        .child(label.into())
}

fn heading(text: &'static str) -> gpui::Div {
    div().text_xs().text_color(Theme::muted()).child(text)
}

impl MailView {
    /// The panel shows on the mail screen while it is open and the box is empty.
    pub(super) fn search_panel_shown(&self) -> bool {
        self.search_panel.open && self.search_panel.empty && self.screen == super::Screen::Mail
    }

    pub(super) fn open_search_panel(&mut self, cx: &mut Context<Self>) {
        if self.search_panel.open {
            return;
        }
        self.search_panel.open = true;
        self.search_panel.more = None;
        self.search_panel.recent = self.state.store().recent_searches().unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not read the recent searches");
            Vec::new()
        });
        tracing::debug!(recent = self.search_panel.recent.len(), "search panel opened");
        cx.notify();
    }

    pub(super) fn close_search_panel(&mut self, cx: &mut Context<Self>) {
        if self.search_panel.open {
            self.search_panel.open = false;
            cx.notify();
        }
    }

    /// Keep the search text as a recent search (Enter, a pick, a result opened).
    pub(super) fn remember_search(&mut self, cx: &mut Context<Self>) {
        let text = self.search.read(cx).text().to_string();
        if let Err(e) = self.state.store().remember_search(&text, chrono::Utc::now().timestamp()) {
            tracing::error!(error = %e, "could not keep the recent search");
        }
    }

    /// The keyboard goes back to the box after a click in the panel.
    fn back_to_box(&mut self, cx: &mut Context<Self>) {
        self.pending_focus = Some(self.search.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn pick_place(&mut self, place: SearchPlace, cx: &mut Context<Self>) {
        // A search still waiting on a pause in typing would come back from the old place.
        self.search_round += 1;
        self.state.set_search_place(place);
        self.back_to_box(cx);
    }

    /// Add a filter's text to the end of the box. The box is no longer empty, so the
    /// panel steps aside and the search runs (once the filter is complete).
    fn add_filter(&mut self, text: String, cx: &mut Context<Self>) {
        tracing::debug!("filter added from the search panel");
        self.search_panel.more = None;
        let now = self.search.read(cx).text().to_string();
        let joined =
            if now.is_empty() || now.ends_with(' ') { format!("{now}{text}") } else { format!("{now} {text}") };
        self.search.update(cx, |input, cx| input.set_text(joined, cx));
        self.back_to_box(cx);
    }

    #[cfg(test)]
    pub(super) fn add_filter_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.add_filter(text.into(), cx);
    }

    fn fold_more(&mut self, more: More, cx: &mut Context<Self>) {
        self.search_panel.more = if self.search_panel.more == Some(more) { None } else { Some(more) };
        self.back_to_box(cx);
    }

    fn run_recent(&mut self, query: String, cx: &mut Context<Self>) {
        tracing::info!("recent search run");
        self.search_panel.open = false;
        self.run_saved_search(query, cx);
        self.remember_search(cx);
    }

    fn forget_recent(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        let store = self.state.store().clone();
        let done = match &query {
            Some(q) => store.forget_search(q),
            None => store.forget_all_searches(),
        };
        if let Err(e) = done {
            tracing::error!(error = %e, "could not forget the recent search");
        }
        self.search_panel.recent = store.recent_searches().unwrap_or_default();
        self.back_to_box(cx);
    }

    /// A click anywhere under the top row closes the panel, and still does what it
    /// does there (a click on a mail opens it): the backdrop lets it through.
    pub(super) fn render_search_backdrop(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("search-backdrop")
            .debug_selector(|| "search-backdrop".into())
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .top(scaled(TITLE_BAR_H))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.close_search_panel(cx);
                    this.quiet_suggestions(cx);
                }),
            )
    }

    #[expect(clippy::too_many_lines, reason = "one GPUI builder, section by section")]
    pub(super) fn render_search_panel(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let now = self.state.search_place();
        let mut places = div().flex().flex_wrap().gap(px(6.));
        for place in self.state.search_places() {
            let key = match place {
                SearchPlace::All => "all",
                SearchPlace::Account => "account",
                SearchPlace::Folder => "folder",
            };
            places = places.child(
                chip(
                    ("search-place", place as usize),
                    format!("search-place-{key}"),
                    self.state.search_place_name(place),
                    now == place,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.pick_place(place, cx))),
            );
        }

        let mut filters = div().flex().flex_wrap().gap(px(6.));
        for (ix, (key, label, text)) in FILTERS.into_iter().enumerate() {
            filters = filters.child(
                chip(("search-filter", ix), format!("search-filter-{key}"), label, false)
                    .on_click(cx.listener(move |this, _, _, cx| this.add_filter(text.to_string(), cx))),
            );
        }
        for (more, key, label) in [(More::Date, "date", "Date ▾"), (More::Tag, "tag", "Tag ▾")] {
            let open = self.search_panel.more == Some(more);
            filters = filters.child(
                chip(("search-more", more as usize), format!("search-filter-{key}"), label, open)
                    .on_click(cx.listener(move |this, _, _, cx| this.fold_more(more, cx))),
            );
        }
        let more = self.search_panel.more.map(|more| {
            let mut row = div().flex().flex_wrap().gap(px(6.)).pl_2();
            match more {
                More::Date => {
                    for (ix, (label, text)) in dates().into_iter().enumerate() {
                        row = row.child(
                            chip(("search-date", ix), format!("search-date-{ix}"), label, false)
                                .on_click(cx.listener(move |this, _, _, cx| this.add_filter(text.clone(), cx))),
                        );
                    }
                }
                More::Tag => {
                    for (ix, tag) in TAGS.iter().enumerate() {
                        let text = format!("tag:{} ", tag.name);
                        row = row.child(
                            chip(("search-tag", ix), format!("search-tag-{ix}"), tag.name, false)
                                .child(div().size(px(8.)).rounded_full().bg(gpui::rgb(tag.color)))
                                .on_click(cx.listener(move |this, _, _, cx| this.add_filter(text.clone(), cx))),
                        );
                    }
                }
            }
            row
        });

        let line = |id: ElementId, selector: String, picture: Icon, color: gpui::Hsla, text: String| {
            div()
                .id(id)
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .gap(px(9.))
                .h(scaled(30.))
                .px_2()
                .rounded(px(5.))
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()))
                .child(icon(picture, 13., color))
                .child(div().flex_1().truncate().text_color(Theme::text()).child(text))
        };
        let recent = (!self.search_panel.recent.is_empty()).then(|| {
            let mut col = div().flex().flex_col().child(
                div().flex().items_center().justify_between().child(heading("Recent")).child(
                    div()
                        .id("search-recent-clear")
                        .debug_selector(|| "search-recent-clear".into())
                        .text_xs()
                        .text_color(Theme::link())
                        .cursor_pointer()
                        .child("Clear")
                        .on_click(cx.listener(|this, _, _, cx| this.forget_recent(None, cx))),
                ),
            );
            for (ix, query) in self.search_panel.recent.iter().enumerate() {
                let (run, forget) = (query.clone(), query.clone());
                col = col.child(
                    line(
                        ("search-recent", ix).into(),
                        format!("search-recent-{ix}"),
                        Icon::Clock,
                        Theme::muted(),
                        query.clone(),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.run_recent(run.clone(), cx)))
                    .child(
                        div()
                            .id(("search-recent-forget", ix))
                            .debug_selector(move || format!("search-recent-forget-{ix}"))
                            .px_1()
                            .rounded(px(3.))
                            .text_color(Theme::muted())
                            .hover(|s| s.bg(Theme::hover()).text_color(Theme::text()))
                            .child("×")
                            .on_click(once(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.forget_recent(Some(forget.clone()), cx);
                            }))),
                    ),
                );
            }
            col
        });
        let saved = (!self.saved_searches.is_empty()).then(|| {
            let mut col = div().flex().flex_col().child(heading("Saved"));
            for (ix, s) in self.saved_searches.iter().enumerate() {
                let query = s.query.clone();
                col = col.child(
                    line(
                        ("search-saved", ix).into(),
                        format!("search-saved-{ix}"),
                        Icon::Folder,
                        Theme::accent(),
                        query.clone(),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.run_recent(query.clone(), cx))),
                );
            }
            col
        });

        div()
            .id("search-panel")
            .debug_selector(|| "search-panel".into())
            .occlude()
            .w(scaled(520.))
            .mt_1()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(8.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .shadow_lg()
            .text_sm()
            .child(heading("Look in"))
            .child(places)
            .child(heading("Add a filter"))
            .child(filters)
            .children(more)
            .children(recent)
            .children(saved)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(Theme::border())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("You can also type: from: to: subject: has:file is:unread is:flagged tag: after: before:")
                    .child("Enter searches · ↓ goes to the results · Esc closes"),
            )
    }
}
