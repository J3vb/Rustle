//! The update card in the bottom right corner: a newer Rustle is there, is downloading,
//! or is ready to install with a restart. Later hides it; the status bar keeps a small line.

use gpui::prelude::*;
use gpui::{AnyElement, Context, div};

use super::MailView;
use super::problem_card::{card_tile, corner_card};
use crate::account_form::button;
use crate::icons::Icon;
use crate::state::Update;
use crate::theme::Theme;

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
        let shown = self.state.update.clone();
        let buttons = div()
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
                    .on_click(cx.listener(move |this, _, _, cx| this.update_clicked(&shown, cx)))
            }));
        let tile = card_tile(Icon::Download, Theme::accent());
        Some(corner_card("update-card", "update-card-title", tile, title, line, buttons))
    }
}
