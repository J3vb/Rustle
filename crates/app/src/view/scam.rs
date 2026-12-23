//! The scam warning: a red banner under the mail's header that lists every reason Rustle's
//! own checks found (`rustle_protocol::scam`), with Move to Junk and Not a scam.
//! "Not a scam" hides it for that mail until Rustle restarts, as in Thunderbird.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_domain::{MessageBody, MessageId};

use super::MailView;
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

/// One banner button: `strong` is the filled one.
fn banner_button(id: &'static str, label: &'static str, strong: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .h(scaled(26.))
        .px(px(10.))
        .rounded(px(4.))
        .border_1()
        .border_color(Theme::scam_border())
        .text_sm()
        .cursor_pointer()
        .when(strong, |d| d.bg(Theme::scam_border()).text_color(Theme::bright()).font_weight(FontWeight::SEMIBOLD))
        .when(!strong, |d| d.text_color(Theme::scam_text()).hover(|s| s.bg(Theme::hover())))
        .child(label)
}

impl MailView {
    /// The banner for the open mail, when the checks found something.
    pub(super) fn render_scam_banner(
        &self,
        id: MessageId,
        body: &MessageBody,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        if body.scam.is_empty() || self.scam_dismissed.borrow().contains(&id) || !self.state.warns_about_scam(id) {
            return None;
        }
        let mut reasons = div().flex().flex_col().gap_1();
        for sign in &body.scam {
            reasons = reasons.child(
                div()
                    .flex()
                    .gap_2()
                    .text_sm()
                    .text_color(Theme::scam_text())
                    .child(div().flex_none().child("•"))
                    .child(div().min_w_0().child(sign.explain())),
            );
        }
        let junk = self.state.scam_junk_target(id).is_some();
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .pt_1()
            .when(junk, |d| {
                d.child(banner_button("scam-junk", "Move to Junk", true).on_click(once(cx.listener(
                    move |this, _, _, cx| {
                        let cmds = this.state.scam_to_junk(id);
                        this.send_all(cmds);
                        this.after_selection(this.state.selected_message, cx);
                    },
                ))))
            })
            .child(banner_button("scam-not", "Not a scam", false).on_click(cx.listener(move |this, _, _, cx| {
                tracing::info!(mail = id.0, "scam warning hidden by the user");
                this.scam_dismissed.borrow_mut().insert(id);
                cx.notify();
                cx.defer(|cx| cx.refresh_windows());
            })));
        Some(
            div()
                .debug_selector(|| "scam-banner".into())
                .flex()
                .gap_3()
                .mb_3()
                .px(px(14.))
                .py(px(12.))
                .rounded(px(6.))
                .border_1()
                .border_color(Theme::scam_border())
                .bg(Theme::scam_bg())
                .child(div().flex_none().pt(px(1.)).child(icon(Icon::Warning, 20., Theme::error())))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(Theme::error())
                                .child("Be careful: this mail looks like a scam"),
                        )
                        .child(reasons)
                        .child(buttons),
                ),
        )
    }
}
