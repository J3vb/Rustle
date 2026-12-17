//! The Help tab of Settings: "Support bundle" and, when asked, the list of what goes in.

use gpui::prelude::*;
use gpui::{Context, div, px};

use super::{Entry, SettingsEvent, SettingsView, chip, entry};
use crate::theme::Theme;

impl SettingsView {
    /// "Support bundle" on the Help tab, and the list of what goes in when it is open.
    pub(super) fn support_entries(&self, help: &'static str, cx: &mut Context<Self>) -> Vec<Entry> {
        let mut chips = vec![
            chip("support-bundle-export".into(), "Export support bundle…", false)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::ExportSupportBundle))),
            chip("support-bundle-show".into(), "What goes in", self.show_bundle).on_click(cx.listener(
                |t, _, _, cx| {
                    t.show_bundle = !t.show_bundle;
                    cx.notify();
                },
            )),
        ];
        if let Some(note) = &self.bundle_note {
            let (text, colour) = match note {
                Ok(text) => (text.clone(), Theme::muted()),
                Err(text) => (text.clone(), Theme::error()),
            };
            chips.push(
                div()
                    .id("support-bundle-note")
                    .debug_selector(|| "support-bundle-note".into())
                    .text_color(colour)
                    .child(text),
            );
        }
        let mut entries = vec![entry(
            help,
            "Support bundle",
            "One zip file to send with a bug report: Rustle's recent log, its version, the Windows version and \
             these settings. Passwords, sign-in tokens and mail never go in; addresses and server names are blanked.",
            chips,
        )];
        if self.show_bundle {
            let list = crate::support_bundle::preview(self.log_dir.as_deref());
            let element = div().py(px(11.)).border_t_1().border_color(Theme::row_border()).child(list);
            entries.push(Entry {
                group: help,
                name: "What goes in",
                help: "support bundle logs",
                element,
                setting: false,
            });
        }
        entries
    }
}
