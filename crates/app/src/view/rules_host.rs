//! Where the mail rules dialog (`crate::rules_dialog`) opens from the main window: the
//! account menu ("Mail rules…", "Make a rule…") and the dark layer it sits on.

use gpui::prelude::*;
use gpui::{Context, div};
use rustle_domain::{AccountId, MessageId};
use rustle_engine::Command;

use super::{MailView, MenuItem, Open};
use crate::state::Status;

impl MailView {
    pub(super) fn open_rules(&mut self, account: AccountId, from_mail: Option<MessageId>, cx: &mut Context<Self>) {
        if self.rules_dialog.is_some()
            || self.folder_dialog.is_some()
            || self.form.is_some()
            || self.settings_view.is_some()
        {
            return;
        }
        let Some(tree) = self.state.accounts.iter().find(|t| t.account.id == account) else { return };
        let (email, folders) = (tree.account.config.email.clone(), tree.folders.clone());
        let store = self.state.store().clone();
        let sender = from_mail
            .and_then(|id| self.state.messages.iter().find(|m| m.id == id))
            .and_then(|m| m.from.as_ref())
            .map(|a| a.email.clone());
        let start = sender.map(|s| (rustle_domain::RuleField::From, s));
        let dialog = cx.new(|cx| crate::rules_dialog::RulesDialog::new(store, account, email, &folders, start, cx));
        let sub = cx.subscribe(&dialog, |this: &mut Self, _, ev: &crate::rules_dialog::RulesEvent, cx| {
            if let crate::rules_dialog::RulesEvent::Run(folder) = ev {
                this.engine.send(Command::RunRules(*folder));
                this.state.status = Status::Ok("Running the rules on the Inbox…".into());
            }
            this.rules_dialog = None;
            this.pending_focus = Some(this.focus.clone());
            cx.notify();
        });
        tracing::info!("mail rules opened");
        self.pending_focus = Some(dialog.read(cx).first_field(cx));
        self.rules_dialog = Some(Open::new(dialog, sub));
        cx.notify();
    }

    /// "Make a rule…" in the menu of one selected mail (not in a pop-out reader).
    pub(super) fn make_rule_item(&self) -> Option<(MenuItem, &'static str, &'static str)> {
        if self.reader || self.state.selection_len() != 1 {
            return None;
        }
        let m = self.state.selected()?;
        let account = self.state.folder(m.folder_id)?.account_id;
        Some((MenuItem::Rules(account, Some(m.id)), "menu-make-rule", "Make a rule…"))
    }

    pub(super) fn render_rules_dialog(&self) -> Option<impl IntoElement + use<>> {
        let dialog = self.rules_dialog.as_deref()?.clone();
        Some(
            div()
                .id("rules-dialog-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::hsla(0., 0., 0., 0.55))
                .child(dialog),
        )
    }
}
