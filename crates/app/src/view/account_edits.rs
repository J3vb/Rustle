//! Account details the main window keeps: signatures, colours, send-as addresses,
//! and the list of addresses mail can go out as.

use gpui::Context;

use super::MailView;
use crate::account_colour::AccountColour;
use crate::compose::Sender;
use crate::state::Status;

impl MailView {
    pub(super) fn save_account_name(&mut self, account: rustle_domain::AccountId, name: &str, cx: &mut Context<Self>) {
        match self.state.store().set_display_name(account, name) {
            Ok(()) => {
                self.state.status = Status::Ok("Name saved".into());
                self.state.reload();
                if let Some(form) = &self.form {
                    form.update(cx, |f, cx| f.name_was_saved(cx));
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not save the account name");
                self.state.status = Status::Error(format!("Could not save the name: {e}"));
            }
        }
        cx.notify();
    }

    pub(super) fn save_aliases(
        &mut self,
        account: rustle_domain::AccountId,
        list: &[rustle_domain::Address],
        cx: &mut Context<Self>,
    ) {
        match self.state.store().set_aliases(account, list) {
            Ok(()) => {
                self.state.status = Status::Ok("Send-as addresses saved".into());
                self.state.reload();
                if let Some(form) = &self.form {
                    form.update(cx, |f, cx| f.aliases_were_saved(cx));
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not save the send-as addresses");
                self.state.status = Status::Error(format!("Could not save the addresses: {e}"));
            }
        }
        cx.notify();
    }

    pub(super) fn save_signature(&mut self, account: rustle_domain::AccountId, text: &str, cx: &mut Context<Self>) {
        match self.state.store().set_signature(account, text) {
            Ok(()) => {
                self.state.status = Status::Ok("Signature saved".into());
                if let Some(form) = &self.form {
                    form.update(cx, |f, cx| f.signature_was_saved(cx));
                }
            }
            Err(e) => {
                tracing::error!(error = %e, "could not save the signature");
                self.state.status = Status::Error(format!("Could not save the signature: {e}"));
            }
        }
        cx.notify();
    }

    pub(super) fn save_account_colour(
        &mut self,
        account: rustle_domain::AccountId,
        colour: AccountColour,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.state.accounts.iter().find(|t| t.account.id == account) else { return };
        let email = tree.account.config.email.clone();
        if !self.state.colours.choose(&email, colour) {
            return;
        }
        tracing::info!(account = account.0, colour = colour.name(), "account colour chosen");
        let colours = self.state.colours.clone();
        self.contacts.update(cx, |c, cx| c.set_colours(colours, cx));
        self.remember_sidebar(cx);
    }

    /// Every address mail can go out as: each account, followed by its send-as addresses.
    pub(super) fn senders(&self) -> Vec<Sender> {
        let store = self.state.store();
        let mut out = Vec::new();
        for t in &self.state.accounts {
            let signature = store.signature(t.account.id).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "could not read the signature");
                String::new()
            });
            let own = Sender {
                account: t.account.id,
                name: t.account.config.display_name.clone(),
                email: t.account.config.email.clone(),
                signature,
                alias: false,
            };
            let aliases = store.aliases(t.account.id).unwrap_or_else(|e| {
                tracing::warn!(error = %e, "could not read the send-as addresses");
                Vec::new()
            });
            let aliases: Vec<Sender> = aliases
                .into_iter()
                .map(|a| Sender {
                    name: a.name.unwrap_or_else(|| own.name.clone()),
                    email: a.email,
                    alias: true,
                    ..own.clone()
                })
                .collect();
            out.push(own);
            out.extend(aliases);
        }
        out
    }
}
