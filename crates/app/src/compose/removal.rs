//! What happens to a message being written when an account is removed. Its draft and its
//! sender go with the account, so no editor may keep pointing at it: it could not save,
//! and a window that cannot save does not close.

use gpui::{App, Context};
use rustle_domain::{AccountId, Address};

use super::ComposeView;

const SENDER_GONE: &str = "The original sender is unavailable. Click From to choose a new address.";

impl ComposeView {
    pub fn sends_from(&self, account: AccountId) -> bool {
        self.draft_account() == Some(account)
    }

    /// Throwing it away would lose something the user typed: changed since it was opened,
    /// on its way out, or a draft that was opened again.
    pub fn holds_typed(&self, cx: &App) -> bool {
        self.busy || self.resumed || self.is_edited(cx)
    }

    /// The account is gone. False: this editor has to close, because it sent from that
    /// account and the user said so (`thrown_away`) or had typed nothing, or because no
    /// account is left to keep it in.
    pub fn account_removed(&mut self, account: AccountId, thrown_away: bool, cx: &mut Context<Self>) -> bool {
        let from_it = self.sends_from(account);
        let current = self.senders.get(self.sender_ix).cloned();
        let typed_only = from_it && !thrown_away && self.holds_typed(cx);
        self.senders.retain(|s| s.account != account);
        if (from_it && !typed_only) || self.senders.is_empty() {
            // No late autosave.
            self.save_round += 1;
            return false;
        }
        self.sender_ix = current.as_ref().and_then(|c| self.senders.iter().position(|s| s == c)).unwrap_or(0);
        // A copy in that account's Drafts folder can no longer be reached.
        if self.server_account == Some(account) {
            self.server_account = None;
            self.server_token = None;
            if let Some(sent) = &mut self.sending {
                sent.server_account = None;
                sent.server_token = None;
            }
        }
        if from_it {
            // Typed after the removal was asked for. Keep it, under an account that is
            // left, and never send from that one without the user picking it.
            let address = match self.missing_sender.take() {
                Some((_, address)) => address,
                None => current
                    .as_ref()
                    .map(|c| Address { name: Some(c.name.clone()).filter(|n| !n.is_empty()), email: c.email.clone() }),
            };
            let kept_in = &self.senders[self.sender_ix];
            let new_signature = kept_in.signature.clone();
            self.missing_sender = Some((kept_in.account, address));
            self.error = Some(SENDER_GONE.into());
            self.change_signature(&current.map(|c| c.signature).unwrap_or_default(), &new_signature, cx);
            self.save_soon(cx);
        }
        cx.notify();
        true
    }
}
