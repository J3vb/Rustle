//! The Accounts and folders tab of Settings: the order of the folder list, and "Set up your phone".

use gpui::Context;
use gpui::prelude::*;

use super::{Entry, SettingsEvent, SettingsView, chip, entry};

/// The phone app is not out yet, so a released Rustle does not offer the QR code. For a test
/// with a released Rustle: start it with `RUSTLE_PHONE=1`.
fn phone_offered() -> bool {
    cfg!(debug_assertions) || std::env::var_os("RUSTLE_PHONE").is_some_and(|on| on == "1")
}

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
        let mut entries = vec![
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
        ];
        if phone_offered() {
            entries.push(entry(
                group,
                "Set up your phone",
                "Shows a QR code. Scan it with Rustle on your phone, and your accounts are there too: servers, \
                 names, signatures, passwords and sign-ins. It goes over your own Wi-Fi, not over the internet.",
                vec![
                    chip("set-up-phone".into(), "Show the QR code…", false)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::SetUpPhone))),
                ],
            ));
        }
        entries
    }
}
