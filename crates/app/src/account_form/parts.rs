//! Small building blocks of the account form: links, steps, labels, tabs,
//! buttons and a server line.

use gpui::prelude::*;
use gpui::{FontWeight, SharedString, div, px};
use rustle_domain::{Security, ServerConfig};

use crate::theme::{Theme, scaled};

/// A text that works as a small button, like "Details".
pub(super) fn link(id: &'static str, text: String) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .text_xs()
        .text_color(Theme::accent())
        .cursor_pointer()
        .hover(|s| s.text_color(Theme::bright()))
        .child(text)
}

/// "1. Open ...", "2. Set ...": what to change and where.
pub(super) fn steps(lines: &[String]) -> gpui::Div {
    let mut col = div().flex().flex_col().gap_1().text_xs().text_color(Theme::text());
    for (ix, line) in lines.iter().enumerate() {
        col = col.child(
            div()
                .flex()
                .gap_2()
                .child(div().flex_none().text_color(Theme::muted()).child(format!("{}.", ix + 1)))
                .child(div().flex_1().min_w_0().child(line.clone())),
        );
    }
    col
}

pub(super) fn label(text: &'static str, field: impl IntoElement) -> impl IntoElement {
    div().flex().flex_col().gap_1().text_xs().text_color(Theme::muted()).child(text).child(field)
}

pub(super) fn tab(id: &'static str, text: &'static str, chosen: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .h(scaled(28.))
        .px_3()
        .rounded(px(4.))
        .border_1()
        .text_xs()
        .cursor_pointer()
        .when(chosen, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
        .when(!chosen, |d| {
            d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover()))
        })
        .child(text)
}

pub(crate) fn button(id: &'static str, text: impl Into<SharedString>, primary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .h(scaled(30.))
        .px(px(14.))
        .rounded(px(4.))
        .text_sm()
        .cursor_pointer()
        .when(primary, |d| d.bg(Theme::accent()).text_color(Theme::bg()).font_weight(FontWeight::SEMIBOLD))
        .when(!primary, |d| {
            d.border_1().border_color(Theme::input_border()).text_color(Theme::text()).hover(|s| s.bg(Theme::hover()))
        })
        .child(text.into())
}

pub(super) fn server_row(name: &'static str, s: &ServerConfig) -> impl IntoElement {
    let sec = match s.security {
        Security::Tls => "SSL",
        Security::StartTls => "TLS",
        Security::Plain => "plain",
    };
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(scaled(34.))
        .px_3()
        .child(div().w(scaled(52.)).text_color(Theme::muted()).child(name))
        .child(div().flex_1().child(s.host.clone()))
        .child(format!("{} · {sec}", s.port))
}
