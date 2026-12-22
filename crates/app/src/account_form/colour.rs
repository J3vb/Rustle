//! The colour of an existing account: ten swatches in the account form. A click
//! is kept right away; there is no Save button for it.

use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};

use super::{AccountForm, FormEvent, Mode, Submit};
use crate::account_colour::AccountColour;
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

impl AccountForm {
    pub fn set_colour(&mut self, colour: AccountColour, cx: &mut Context<Self>) {
        self.colour = Some(colour);
        cx.notify();
    }

    fn pick_colour(&mut self, colour: AccountColour, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        self.set_colour(colour, cx);
        cx.emit(FormEvent::SaveColour { account, colour });
    }

    pub(super) fn render_colour(&self, body: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        let Some(chosen) = self.colour else { return body };
        let mut swatches = div().flex().flex_wrap().gap(px(6.));
        for (ix, colour) in AccountColour::ALL.into_iter().enumerate() {
            swatches = swatches.child(
                div()
                    .id(("account-colour", ix))
                    .debug_selector(move || format!("colour-{}", colour.name()))
                    .role(gpui::Role::RadioButton)
                    .aria_label(colour.name())
                    .aria_selected(colour == chosen)
                    // Between the name and the next field for the Tab key.
                    .tab_index(2)
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(scaled(26.))
                    .rounded_full()
                    .border_2()
                    .border_color(if colour == chosen { Theme::bright() } else { gpui::transparent_black() })
                    .focus_visible(|s| s.border_color(Theme::accent()))
                    .cursor_pointer()
                    .child(div().size(scaled(18.)).rounded_full().bg(Theme::account_tint(colour)))
                    // Enter on a swatch picks it; it does not sign in again.
                    .on_action(cx.listener(move |t, _: &Submit, _, cx| t.pick_colour(colour, cx)))
                    .on_click(cx.listener(move |t, _, _, cx| t.pick_colour(colour, cx))),
            );
        }
        let name = self.name.read(cx).text().to_string();
        body.child(
            div()
                .debug_selector(|| "form-colour".into())
                .flex()
                .flex_col()
                .gap_2()
                .text_xs()
                .text_color(Theme::muted())
                .child("Colour: in the folder list and All inboxes. A click changes it right away.")
                .child(swatches)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(px(5.))
                        .bg(Theme::account_head(chosen))
                        .child(icon(Icon::Envelope, 16., Theme::account_tint(chosen)))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(Theme::account_tint(chosen))
                                .child(name),
                        ),
                ),
        )
    }
}
