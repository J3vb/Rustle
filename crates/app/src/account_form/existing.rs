//! Changing an existing account in the account form: its name and, for
//! accounts with their own servers, the servers.

use gpui::Context;
use rustle_domain::{AccountConfig, AuthKind, Provider};

use super::{AccountForm, FormEvent, Mode};

impl AccountForm {
    /// Fill the fields of an existing account with how it is set up now.
    pub fn set_current(&mut self, cfg: &AccountConfig, cx: &mut Context<Self>) {
        self.name.update(cx, |i, cx| i.set_text(cfg.display_name.clone(), cx));
        self.imap_host.update(cx, |i, cx| i.set_text(cfg.imap.host.clone(), cx));
        self.imap_port.update(cx, |i, cx| i.set_text(cfg.imap.port.to_string(), cx));
        self.smtp_host.update(cx, |i, cx| i.set_text(cfg.smtp.host.clone(), cx));
        self.smtp_port.update(cx, |i, cx| i.set_text(cfg.smtp.port.to_string(), cx));
        self.current = Some(cfg.clone());
        self.name_saved = false;
    }

    /// Servers can be changed for accounts with their own servers and a password.
    pub(super) fn servers_editable(&self) -> bool {
        self.current.as_ref().is_some_and(|c| c.provider == Provider::Custom && c.auth == AuthKind::Password)
    }

    pub(super) fn save_name(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        let name = self.name.read(cx).text().trim().to_string();
        cx.emit(FormEvent::SaveName { account, name });
    }

    #[cfg(test)]
    pub fn set_name_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.name.update(cx, |i, cx| i.set_text(text.to_string(), cx));
    }

    #[cfg(test)]
    pub fn set_password_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.password.update(cx, |i, cx| i.set_text(text.to_string(), cx));
    }

    #[cfg(test)]
    pub fn set_servers_for_test(
        &mut self,
        imap: &str,
        imap_port: &str,
        smtp: &str,
        smtp_port: &str,
        cx: &mut Context<Self>,
    ) {
        for (field, text) in [
            (&self.imap_host, imap),
            (&self.imap_port, imap_port),
            (&self.smtp_host, smtp),
            (&self.smtp_port, smtp_port),
        ] {
            field.update(cx, |i, cx| i.set_text(text.to_string(), cx));
        }
    }

    /// The view stored the name.
    pub fn name_was_saved(&mut self, cx: &mut Context<Self>) {
        self.name_saved = true;
        cx.notify();
    }
}
