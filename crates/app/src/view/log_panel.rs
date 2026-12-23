//! The Activity panel: the newest log lines, filtered by level and by words, and
//! copied to the clipboard with names blanked like in the support bundle.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{Context, Entity, Focusable, ScrollHandle, SharedString, Subscription, Window, div, point, px};
use rustle_telemetry::LogEntry;
use rustle_telemetry::bundle::scrubbed_activity;
use tracing::Level;

use super::copy_text::write_clipboard;
use super::{MailView, ToggleActivity};
use crate::input::{Changed, TextInput};
use crate::state::Status;
use crate::theme::{Theme, scaled};

/// The most lines the panel draws. Copy takes every line that matches.
pub(super) const ACTIVITY_ROWS: usize = 400;

/// How long the Copy button says that it did.
pub(super) const COPIED_FOR: Duration = Duration::from_secs(2);

gpui::actions!(log_panel, [ClearLogSearch]);

/// Which levels the panel shows: one level and everything worse.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum ShowLevel {
    Errors,
    Warnings,
    Info,
    #[default]
    All,
}

impl ShowLevel {
    const CHOICES: [(Self, &'static str, &'static str); 4] = [
        (Self::Errors, "log-errors", "Errors"),
        (Self::Warnings, "log-warnings", "Warnings"),
        (Self::Info, "log-info", "Info"),
        (Self::All, "log-all", "All"),
    ];

    fn shows(self, level: Level) -> bool {
        // In `tracing` a more talkative level is the "greater" one: ERROR < WARN < INFO.
        match self {
            Self::Errors => level <= Level::ERROR,
            Self::Warnings => level <= Level::WARN,
            Self::Info => level <= Level::INFO,
            Self::All => true,
        }
    }
}

/// What the panel is filtering on.
pub(super) struct LogFilter {
    pub(super) level: ShowLevel,
    pub(super) search: Entity<TextInput>,
    scroll: ScrollHandle,
    pub(super) copied: bool,
    copy_round: u64,
    _sub: Subscription,
}

impl LogFilter {
    pub(super) fn new(cx: &mut Context<MailView>) -> Self {
        let search = cx.new(|cx| TextInput::new("Filter text…", 0, cx).named("Filter the activity log").bare());
        let sub = cx.subscribe(&search, |this: &mut MailView, _, _: &Changed, cx| this.log_filter_changed(cx));
        Self {
            level: ShowLevel::default(),
            search,
            scroll: ScrollHandle::new(),
            copied: false,
            copy_round: 0,
            _sub: sub,
        }
    }
}

/// A log line as the panel shows it.
fn line_text(e: &LogEntry) -> String {
    let mut line = format!("{} {:>5} {}", e.time.format("%H:%M:%S%.3f"), e.level, e.message);
    if !e.fields.is_empty() {
        line.push_str("  ");
        line.push_str(&e.fields);
    }
    if !e.spans.is_empty() {
        line.push_str("  [");
        line.push_str(&e.spans);
        line.push(']');
    }
    line
}

fn log_row(e: &LogEntry) -> impl IntoElement {
    let color = match e.level {
        Level::ERROR => Theme::error(),
        Level::WARN => Theme::warn(),
        Level::INFO => Theme::text(),
        _ => Theme::debug(),
    };
    div().text_xs().text_color(color).font_family(Theme::mono_family()).child(SharedString::from(line_text(e)))
}

impl MailView {
    pub(super) fn toggle_activity(&mut self, _: &ToggleActivity, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.show_activity = !self.layout.show_activity;
        self.layout_dirty = true;
        // The box goes away with the panel: the keys must not go with it.
        if !self.layout.show_activity && self.log_filter.search.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// The newest `max` lines that pass the filter (oldest first), how many pass in
    /// all, and how many are kept.
    pub(super) fn filtered_log(&self, max: usize, cx: &Context<Self>) -> (Vec<LogEntry>, usize, usize) {
        let level = self.log_filter.level;
        let words = self.log_filter.search.read(cx).text().trim().to_lowercase();
        self.logs.matching(max, |e| {
            level.shows(e.level) && (words.is_empty() || line_text(e).to_lowercase().contains(&words))
        })
    }

    fn show_log_level(&mut self, level: ShowLevel, cx: &mut Context<Self>) {
        self.log_filter.level = level;
        self.log_filter_changed(cx);
    }

    fn log_filter_changed(&mut self, cx: &mut Context<Self>) {
        self.log_filter.copied = false;
        self.log_filter.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn clear_log_search(&mut self, _: &ClearLogSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.log_filter.search.update(cx, |input, cx| input.set_text("", cx));
        window.focus(&self.focus, cx);
    }

    /// Every line that passes the filter goes to the clipboard, oldest first.
    fn copy_log(&mut self, cx: &mut Context<Self>) {
        let (entries, found, _) = self.filtered_log(usize::MAX, cx);
        if entries.is_empty() {
            return;
        }
        let text = scrubbed_activity(&entries, crate::support_bundle::own_names());
        tracing::info!(lines = found, "activity lines copied");
        write_clipboard(text, cx);
        let lines = if found == 1 { "line" } else { "lines" };
        self.state.status = Status::Ok(format!("Copied {found} log {lines}"));
        self.log_filter.copied = true;
        self.log_filter.copy_round += 1;
        let round = self.log_filter.copy_round;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            let _ = this.update(cx, |view, cx| {
                if view.log_filter.copy_round == round {
                    view.log_filter.copied = false;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn render_activity(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (entries, found, total) = self.filtered_log(ACTIVITY_ROWS, cx);
        let mut list = div()
            .id("activity-list")
            .flex()
            .flex_col()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.log_filter.scroll)
            .px_3()
            .py_1();
        for e in entries.iter().rev() {
            list = list.child(log_row(e));
        }
        if found == 0 && total > 0 {
            list = list.child(
                div()
                    .debug_selector(|| "log-no-match".into())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("No lines match."),
            );
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h(px(self.layout.activity_h))
            .bg(Theme::sidebar())
            .child(self.render_log_bar(found, total, cx))
            .child(list)
    }

    /// The row above the lines: levels, the text box, the count and Copy.
    fn render_log_bar(&self, found: usize, total: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.log_filter.level;
        let levels = ShowLevel::CHOICES.into_iter().map(|(level, id, label)| {
            let on = level == now;
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .role(gpui::Role::Button)
                .aria_label(if on { format!("Show {label}, chosen") } else { format!("Show {label}") })
                .px_2()
                .rounded(px(4.))
                .cursor_pointer()
                .when(on, |d| d.bg(Theme::accent_soft()).text_color(Theme::bright()))
                .when(!on, |d| d.text_color(Theme::muted()).hover(|s| s.bg(Theme::hover())))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.show_log_level(level, cx)))
        });
        let count = if found == total {
            format!("newest first · {total} lines kept")
        } else {
            format!("newest first · {found} of {total} lines")
        };
        let focus = self.log_filter.search.focus_handle(cx);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .text_xs()
            .child(div().flex_none().text_color(Theme::muted()).child("Activity"))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .gap(px(2.))
                    .p(px(2.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(Theme::border())
                    .children(levels),
            )
            .child(
                div()
                    .debug_selector(|| "log-search".into())
                    .key_context("LogSearch")
                    .on_action(cx.listener(Self::clear_log_search))
                    .flex()
                    .items_center()
                    .w(scaled(260.))
                    .min_w_0()
                    .h(scaled(24.))
                    .px(px(8.))
                    .bg(Theme::bg())
                    .border_1()
                    .border_color(Theme::input_border())
                    .rounded(px(4.))
                    .cursor(gpui::CursorStyle::IBeam)
                    // A click on the box around the text is a click in the text box too.
                    .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                        window.focus(&focus, cx);
                        window.prevent_default();
                    })
                    .child(
                        div().flex().flex_1().min_w_0().h_full().items_center().child(self.log_filter.search.clone()),
                    ),
            )
            .child(div().flex_1().min_w_0().overflow_hidden().text_color(Theme::muted()).child(count))
            .child(
                div()
                    .id("log-copy")
                    .debug_selector(|| "log-copy".into())
                    .role(gpui::Role::Button)
                    .aria_label("Copy the shown log lines")
                    .flex_none()
                    .px_3()
                    .py(px(2.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(Theme::input_border())
                    .when(found > 0, |d| d.cursor_pointer().hover(|s| s.bg(Theme::hover())))
                    .when(found == 0, |d| d.text_color(Theme::muted()))
                    .child(if self.log_filter.copied { "Copied ✓" } else { "Copy" })
                    .on_click(cx.listener(|this, _, _, cx| this.copy_log(cx))),
            )
    }
}
