//! The top row of a mail being written: Send with its Send later arrow first, then
//! Discard, Own window and Close, the title and, last, the saved state. Also the
//! look shared by the small buttons, whose key shows on hover.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, FontWeight, SharedString, Transformation, Window, div, percentage, px};

use super::{CloseCompose, ComposeEvent, ComposeView, DiscardMessage, SendMessage};
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

/// The tip under a button: its name and its key.
struct Tip {
    label: &'static str,
    key: &'static str,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::view::tip_box(self.label, self.key, Theme::font_family().into()).debug_selector(|| "compose-tip".into())
    }
}

/// A plain button of the write window: an icon, a word (or none), and a tip on hover.
pub(super) fn tool(
    id: &'static str,
    picture: Option<Icon>,
    label: &'static str,
    tip: &'static str,
    key: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(scaled(30.))
        .min_w(scaled(30.))
        .when(!label.is_empty(), |d| d.px(scaled(9.)))
        .rounded(px(5.))
        .text_sm()
        .text_color(Theme::text())
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .when_some(picture, |d, p| d.child(icon(p, 15., Theme::text())))
        .when(!label.is_empty(), |d| d.child(label))
        .tooltip(move |_, cx| cx.new(|_| Tip { label: tip, key }).into())
}

/// A thin line between groups of buttons.
pub(super) fn divider() -> gpui::Div {
    div().w(px(1.)).h(scaled(18.)).mx_1().flex_none().bg(Theme::border())
}

impl ComposeView {
    /// The buttons at the left of the top row: Send first, so no window is too narrow
    /// for it, then Discard, Own window and Close.
    pub(super) fn render_header_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(self.render_send(cx))
            .child(div().w(px(6.)))
            .child(
                tool(
                    "compose-discard",
                    Some(Icon::Trash),
                    if self.confirm_discard { "Discard? Press again" } else { "" },
                    "Discard: throw this mail away, draft too",
                    "",
                )
                .role(gpui::Role::Button)
                .aria_label("Discard")
                .when(self.confirm_discard, |d| d.text_color(Theme::error()))
                .on_click(once(cx.listener(|t, _, w, cx| t.discard(&DiscardMessage, w, cx)))),
            )
            .when(!self.popped && !self.busy, |d| {
                d.child(
                    tool("compose-pop-out", Some(Icon::PopOut), "", "Write in its own window", "")
                        .role(gpui::Role::Button)
                        .aria_label("Own window")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ComposeEvent::PopOut))),
                )
            })
            .child(
                tool("compose-close", Some(Icon::WinClose), "", "Close, keep the draft", "Esc")
                    .role(gpui::Role::Button)
                    .aria_label("Close, keep the draft")
                    .on_click(cx.listener(|t, _, w, cx| t.close(&CloseCompose, w, cx))),
            )
    }

    /// The rest of the top row: the title and, at the far end, "Draft saved". In a narrow
    /// window "Draft saved" is what gives way: it moves to a second line that is cut off.
    pub(super) fn render_title_row(&self) -> impl IntoElement {
        let saved = self.draft_id.is_some() && self.error.is_none();
        let line = scaled(30.);
        div()
            .debug_selector(|| "compose-title-row".into())
            .flex()
            .flex_wrap()
            .content_start()
            .flex_1()
            .min_w_0()
            .h(line)
            .overflow_hidden()
            .ml(scaled(8.))
            .child(
                div()
                    .h(line)
                    .line_height(line)
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child(SharedString::from(self.title())),
            )
            .when(saved, |d| {
                d.child(
                    div()
                        .debug_selector(|| "compose-draft-saved".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .h(line)
                        .ml_auto()
                        .pl(scaled(8.))
                        .text_xs()
                        .text_color(Theme::muted())
                        .child(icon(Icon::Check, 13., Theme::ok()))
                        .child("Draft saved"),
                )
            })
    }

    /// What went wrong, in a line of its own under the top row.
    pub(super) fn render_error(&self) -> Option<impl IntoElement> {
        let err = self.error.clone()?;
        Some(
            div()
                .debug_selector(|| "compose-error".into())
                .flex_none()
                .px(px(20.))
                .py(px(6.))
                .border_b_1()
                .border_color(Theme::border())
                .bg(Theme::sidebar())
                .text_xs()
                .text_color(Theme::error())
                .child(SharedString::from(err)),
        )
    }

    /// Send, with the arrow for Send later next to it, in one orange button.
    fn render_send(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let on_accent = Theme::bg();
        let later_open = self.later.is_some();
        div()
            .flex()
            .flex_none()
            .h(scaled(32.))
            .rounded(px(6.))
            .overflow_hidden()
            .bg(Theme::accent())
            .when(self.busy, |d| d.opacity(0.6))
            .child(
                div()
                    .id("compose-send")
                    .debug_selector(|| "compose-send".into())
                    .role(gpui::Role::Button)
                    .aria_label("Send")
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .h_full()
                    .pl(scaled(12.))
                    .pr(scaled(14.))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(on_accent)
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::accent().opacity(0.85)))
                    .child(icon(Icon::Sent, 15., on_accent))
                    .child(if self.busy { "Sending…" } else { "Send" })
                    .tooltip(|_, cx| cx.new(|_| Tip { label: "Send", key: "Ctrl+Enter" }).into())
                    .on_click(once(cx.listener(|t, _, w, cx| t.send(&SendMessage, w, cx)))),
            )
            .child(div().w(px(1.)).h_full().bg(on_accent).opacity(0.35))
            .child(
                div()
                    .id("compose-later")
                    .debug_selector(|| "compose-later".into())
                    .role(gpui::Role::Button)
                    .aria_label("Send later")
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(scaled(28.))
                    .h_full()
                    .cursor_pointer()
                    .when(later_open, |d| d.bg(Theme::accent().opacity(0.8)))
                    .hover(|s| s.bg(Theme::accent().opacity(0.85)))
                    .child(
                        icon(Icon::Chevron, 12., on_accent).with_transformation(Transformation::rotate(percentage(
                            if later_open { 0.75 } else { 0.25 },
                        ))),
                    )
                    .tooltip(|_, cx| cx.new(|_| Tip { label: "Send later", key: "" }).into())
                    .on_click(cx.listener(|t, _, w, cx| t.toggle_later(w, cx))),
            )
    }
}
