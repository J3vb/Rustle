//! The Accounts and folders tab of Settings: the order of the folder list, and "Set up your phone".

use gpui::prelude::*;
use gpui::{Context, div};

use super::{Entry, SettingsEvent, SettingsView, chip, entry};
use crate::theme::Theme;

impl SettingsView {
    fn standard_folder_order(&mut self, cx: &mut Context<Self>) {
        if self.own_folder_order {
            self.own_folder_order = false;
            cx.emit(SettingsEvent::StandardFolderOrder);
            cx.notify();
        }
    }

    fn standard_account_order(&mut self, cx: &mut Context<Self>) {
        if self.own_account_order {
            self.own_account_order = false;
            cx.emit(SettingsEvent::StandardAccountOrder);
            cx.notify();
        }
    }

    pub(super) fn account_entries(&self, group: &'static str, cx: &mut Context<Self>) -> Vec<Entry> {
        let account_order = if self.own_account_order {
            chip("account-order-standard".into(), "Back to the standard order", false)
                .on_click(cx.listener(|t, _, _, cx| t.standard_account_order(cx)))
        } else {
            chip("account-order-is-standard".into(), "Standard order", true)
        };
        let folder_order = if self.own_folder_order {
            chip("folder-order-standard".into(), "Back to the standard order", false)
                .on_click(cx.listener(|t, _, _, cx| t.standard_folder_order(cx)))
        } else {
            chip("folder-order-is-standard".into(), "Standard order", true)
        };
        let mut own_data = vec![
            chip("own-data-export".into(), "Export…", false)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::ExportOwnData))),
            chip("own-data-import".into(), "Import…", false)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::ImportOwnData))),
        ];
        if let Some(note) = &self.own_data_note {
            let (text, colour) = match note {
                Ok(text) => (text.clone(), Theme::muted()),
                Err(text) => (text.clone(), Theme::error()),
            };
            own_data.push(
                div().id("own-data-note").debug_selector(|| "own-data-note".into()).text_color(colour).child(text),
            );
        }
        vec![
            entry(
                group,
                "Back up your own data",
                "Your own contacts and groups, tasks, mail rules, templates, saved searches, signatures and \
                 send-as addresses, in one file. No passwords and no mail. The file is not encrypted.",
                own_data,
            ),
            entry(
                group,
                "Account order",
                "Drag an account's name in the folder list onto another account to give it that place, or \
                 right-click it and pick Move up or Move down. The standard order is the order you added them in.",
                vec![account_order],
            ),
            entry(
                group,
                "Folder order",
                "Drag a folder onto a folder next to it to give it that place, or right-click it and pick \
                 Move up or Move down. Subfolders move along.",
                vec![folder_order],
            ),
            entry(
                group,
                "Set up your phone",
                "Shows a QR code. Scan it with Rustle on your phone, and your accounts are there too: servers, \
                 names, signatures, passwords and sign-ins. It goes over your own Wi-Fi, not over the internet.",
                vec![
                    chip("set-up-phone".into(), "Show the QR code…", false)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::SetUpPhone))),
                ],
            ),
        ]
    }
}
