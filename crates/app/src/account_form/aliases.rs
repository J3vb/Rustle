//! Send-as addresses in the account form: showing, checking and saving them.

use gpui::Context;

use super::{AccountForm, FormEvent, Mode};

impl AccountForm {
    /// Show the send-as addresses that are stored for this account.
    pub fn set_aliases(&mut self, list: &[rustle_domain::Address], cx: &mut Context<Self>) {
        let text = list.iter().map(crate::compose_logic::fmt).collect::<Vec<_>>().join("\n");
        self.aliases.update(cx, |a, cx| a.set_text(text, 0, cx));
        self.aliases_saved = false;
    }

    pub(super) fn save_aliases(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, email, .. } = &self.mode else { return };
        let text = self.aliases.read(cx).text().to_string();
        match crate::compose_logic::parse_aliases(&text, email) {
            Ok(aliases) => {
                self.error = None;
                cx.emit(FormEvent::SaveAliases { account: *account, aliases });
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    /// The view stored the send-as addresses.
    pub fn aliases_were_saved(&mut self, cx: &mut Context<Self>) {
        self.aliases_saved = true;
        cx.notify();
    }
}
