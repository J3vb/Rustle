//! The update card in the bottom right corner: a newer Rustle is there, is downloading,
//! or is ready to install with a restart. Later hides it; the status bar keeps a small line.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, px};

use super::MailView;
use super::frame::STATUS_BAR_H;
use crate::account_form::button;
use crate::icons::{Icon, icon};
use crate::state::Update;
use crate::theme::{Theme, scaled};

/// How far above the status bar the card reaches (its height and its gap), at Normal
/// text size, so the mail's web view can stop below it.
pub(super) const CARD_ROOM: f32 = 150.;

impl MailView {
    pub(super) fn render_update_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (version, _) = self.state.update_card()?;
        let (title, line, go): (&str, String, Option<&str>) = match &self.state.update {
            Update::None => return None,
            Update::Available(_) => {
                ("Update available", format!("Rustle {version} · you have {}", crate::about::VERSION), Some("Download"))
            }
            Update::Downloading(_) => {
                ("Downloading the update", format!("Rustle {version} · you can keep working"), None)
            }
            Update::Ready { .. } => (
                "Update ready",
                format!("Rustle {version} is downloaded. A restart takes a few seconds."),
                Some("Restart now"),
            ),
        };
        let notes = crate::about::release_url(&version);
        let card = div()
            .id("update-card")
            .debug_selector(|| "update-card".into())
            .role(gpui::Role::Alert)
            .aria_label(title)
            .occlude()
            .w(scaled(340.))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(8.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::hover())
            .shadow_lg()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(scaled(36.))
                            .rounded(px(8.))
                            .bg(Theme::accent())
                            .child(icon(Icon::Download, 20., Theme::bg())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .debug_selector(|| "update-card-title".into())
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::bright())
                                    .child(title),
                            )
                            .child(div().text_sm().text_color(Theme::muted()).child(line)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("update-card-notes")
                            .debug_selector(|| "update-card-notes".into())
                            .role(gpui::Role::Link)
                            .aria_label("What's new")
                            .mr_auto()
                            .text_sm()
                            .text_color(Theme::accent())
                            .underline()
                            .cursor_pointer()
                            .child("What's new")
                            .on_click(cx.listener(move |this, _, _, cx| this.open_web_link(&notes, cx))),
                    )
                    .child(button("update-card-later", "Later", false).on_click(cx.listener(|this, _, _, cx| {
                        this.state.close_update_card();
                        cx.notify();
                    })))
                    .children(go.map(|go| {
                        button("update-card-go", go, true)
                            .on_click(cx.listener(|this, _, _, cx| this.update_clicked(cx)))
                    })),
            );
        Some(div().absolute().right(px(16.)).bottom(scaled(STATUS_BAR_H + 12.)).child(card).into_any_element())
    }
}
