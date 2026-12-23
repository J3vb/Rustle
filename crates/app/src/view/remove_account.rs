//! Removing an account while a message is being written from it: ask first, and let no
//! editor keep an account that is gone.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, EntityId, FocusHandle, KeyBinding, Window, actions, div};
use rustle_domain::AccountId;
use rustle_engine::Command;

use super::MailView;
use super::problem_card::{question_buttons, question_card, question_overlay};
use crate::account_form::{AccountForm, button};
use crate::compose::ComposeView;
use crate::theme::Theme;

actions!(remove_account, [KeepAccount]);

/// Escape and Enter both take the safe answer.
pub(super) fn key_bindings() -> [KeyBinding; 2] {
    let ctx = Some("RemoveQuestion");
    [KeyBinding::new("escape", KeepAccount, ctx), KeyBinding::new("enter", KeepAccount, ctx)]
}

#[derive(Default)]
pub(super) struct Removal {
    ask: Option<RemoveAsk>,
    /// The editors the user said may be thrown away with their account.
    thrown_away: Vec<EntityId>,
}

/// "Remove this account?", while the account's dialog is open under it.
struct RemoveAsk {
    account: AccountId,
    form: Entity<AccountForm>,
    /// More than one message is being written from the account.
    several: bool,
    focus: FocusHandle,
    /// Where the keyboard was, for when the account stays.
    before: Option<FocusHandle>,
}

impl MailView {
    /// The messages being written from `account` that hold something the user typed.
    fn typed_from(&self, account: AccountId, cx: &mut Context<Self>) -> Vec<Entity<ComposeView>> {
        let mut editors = self.draft_editors(cx);
        editors.retain(|c| {
            let c = c.read(cx);
            c.sends_from(account) && c.holds_typed(cx)
        });
        editors
    }

    /// Before the account is removed. True when the question is asked first.
    pub(super) fn asks_before_removing(
        &mut self,
        account: AccountId,
        form: &Entity<AccountForm>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.removal.thrown_away.clear();
        let messages = self.typed_from(account, cx).len();
        if messages == 0 {
            return false;
        }
        tracing::info!(account = account.0, messages, "asked before removing: a message is being written from it");
        // Nothing is under way yet.
        form.update(cx, |f, cx| {
            f.busy = false;
            cx.notify();
        });
        self.removal.ask = Some(RemoveAsk {
            account,
            form: form.clone(),
            several: messages > 1,
            focus: cx.focus_handle(),
            before: None,
        });
        cx.notify();
        true
    }

    fn answer_remove_question(&mut self, remove: bool, cx: &mut Context<Self>) {
        let Some(ask) = self.removal.ask.take() else { return };
        self.pending_focus = ask.before.or_else(|| Some(self.focus.clone()));
        if remove {
            // Thrown away when the engine has removed the account, not before: that can fail.
            self.removal.thrown_away = self.typed_from(ask.account, cx).iter().map(Entity::entity_id).collect();
            ask.form.update(cx, |f, cx| {
                f.busy = true;
                cx.notify();
            });
            self.offer_setup(&ask.form, Command::RemoveAccount(ask.account), cx);
        } else {
            ask.form.update(cx, |f, cx| f.removal_called_off(cx));
        }
        cx.notify();
    }

    /// The account's dialog closed or was replaced: the question goes with it.
    pub(super) fn forget_remove_question(&mut self) {
        self.removal.ask = None;
    }

    /// The account is gone: every message being written lets go of it, in this window and
    /// in the others.
    pub(super) fn editors_lose_account(&mut self, account: AccountId, cx: &mut Context<Self>) {
        let thrown_away = self.removal.thrown_away.clone();
        let stays = |compose: &Entity<ComposeView>, cx: &mut Context<Self>| {
            let thrown = thrown_away.contains(&compose.entity_id());
            compose.update(cx, |c, cx| c.account_removed(account, thrown, cx))
        };
        let mut here: Vec<Entity<ComposeView>> = self.compose.as_deref().cloned().into_iter().collect();
        here.extend(self.popped.iter().map(|p| p.compose.clone()));
        for compose in here {
            if !stays(&compose, cx) {
                tracing::info!(account = account.0, "message being written closed with its account");
                self.close_compose_of(&compose, cx);
            }
        }
        for (_, reader) in self.readers.clone() {
            let Ok(Some(compose)) = reader.read(cx).map(|r| r.compose.as_deref().cloned()) else { continue };
            if !stays(&compose, cx) {
                tracing::info!(account = account.0, "reply in a mail window closed with its account");
                let _ = reader.update(cx, |view, _, cx| view.close_compose_of(&compose, cx));
            }
        }
    }

    /// Before a frame is drawn: the question takes the keyboard.
    pub(super) fn focus_remove_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The close question, on top of this one, keeps the keyboard until it is answered.
        if self.close_question_open() {
            return;
        }
        let Some(ask) = &mut self.removal.ask else { return };
        if !ask.focus.is_focused(window) {
            ask.before = window.focused(cx).or(ask.before.take());
            window.focus(&ask.focus, cx);
        }
    }

    pub(super) fn render_remove_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ask = self.removal.ask.as_ref()?;
        let (uses, goes) = if ask.several {
            ("Messages you are writing use it.", "Removing it also throws them away.")
        } else {
            ("A message you are writing uses it.", "Removing it also throws that message away.")
        };
        let card = question_card("remove-question", "Remove this account?", Theme::error())
            .child(div().text_color(Theme::muted()).child(uses))
            .child(div().debug_selector(|| "remove-question-also".into()).text_color(Theme::muted()).child(goes))
            .child(
                question_buttons()
                    .child(
                        button("remove-anyway", "Remove anyway", false)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_remove_question(true, cx))),
                    )
                    .child(
                        button("remove-keep", "Keep account", true)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_remove_question(false, cx))),
                    ),
            );
        Some(
            question_overlay("remove-question-overlay", "RemoveQuestion", &ask.focus, card)
                .on_action(cx.listener(|this, _: &KeepAccount, _, cx| this.answer_remove_question(false, cx)))
                .into_any_element(),
        )
    }
}
