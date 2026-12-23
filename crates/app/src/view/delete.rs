//! Deleting mail in the window: a delete waits a few seconds so it can be undone
//! (Ctrl+Z or the Undo button in the status bar), and a delete for good asks first
//! with a real question on screen.

use crate::click::once;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{Context, FontWeight, KeyContext, Window, div, px};
use rustle_domain::MessageId;
use rustle_engine::Command;

use super::{AnswerDeleteNo, AnswerDeleteYes, DeleteMessage, MailView, UndoDelete};
use crate::account_form::button;
use crate::state::Status;
use crate::theme::{Theme, scaled};

/// A delete waits this long before it goes to the mail server, so it can be undone.
pub(crate) const UNDO_TIME: Duration = Duration::from_secs(5);

/// A delete that has not gone to the mail server yet.
pub(super) struct HeldDelete {
    cmds: Vec<Command>,
    pub(super) ids: Vec<MessageId>,
    /// Sends it when the time is up. Dropped (and so stopped) when it is undone or sent earlier.
    _timer: gpui::Task<()>,
}

impl MailView {
    pub(super) fn delete_message(&mut self, _: &DeleteMessage, window: &mut Window, cx: &mut Context<Self>) {
        self.move_menu = false;
        if self.state.delete_question().is_some() {
            // The question is on screen: only its buttons, Enter or Escape answer it.
            return;
        }
        self.delete_now(cx);
        if self.state.delete_question().is_some() {
            // Enter answers the question only from here, not from a text field that had the keys.
            window.focus(&self.focus, cx);
        }
    }

    fn delete_now(&mut self, cx: &mut Context<Self>) {
        let cmds = self.state.delete_selected();
        if self.state.single_id().is_some() || cmds.is_empty() {
            // A one-mail window closes with its mail: nothing to undo from. (Or nothing was deleted yet.)
            self.send_all(cmds);
        } else {
            self.hold_delete(cmds, cx);
        }
        self.after_selection(self.state.selected_message, cx);
    }

    /// Keep a delete back for [`UNDO_TIME`]. The mail is out of the list already; Undo brings it
    /// back without the mail server ever hearing of it. A delete that was still waiting goes out now.
    fn hold_delete(&mut self, cmds: Vec<Command>, cx: &mut Context<Self>) {
        let ids: Vec<MessageId> = cmds
            .iter()
            .flat_map(|c| match c {
                Command::Delete(ids) | Command::Expunge(ids) => ids.clone(),
                _ => Vec::new(),
            })
            .collect();
        // Held first: when the delete before this one is refused, the list is read again.
        self.state.hold_back(&ids);
        if self.send_held_delete() {
            let noun = if ids.len() == 1 { "message" } else { "messages" };
            self.state.status = Status::Ok(format!("Deleted {} {noun}", ids.len()));
        }
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UNDO_TIME).await;
            let _ = this.update(cx, |view, cx| {
                let _ = view.send_held_delete();
                cx.notify();
            });
        });
        self.held_delete = Some(HeldDelete { cmds, ids, _timer: timer });
    }

    /// Send the delete that waits for a possible undo, if there is one. Also called when the
    /// window closes. `false`: there was one and the engine did not take it.
    pub fn send_held_delete(&mut self) -> bool {
        let Some(held) = self.held_delete.take() else { return true };
        // What is gone from the store already is forgotten here: no answer will come for it.
        self.a_delete_ended(&[]);
        // Mail that went another way meanwhile (deleted in its own window, Trash emptied)
        // is left out: one unknown mail would make the engine refuse the whole delete.
        // So is a row number the store gave to a new mail meanwhile.
        let cmds: Vec<Command> = held
            .cmds
            .into_iter()
            .filter_map(|cmd| match cmd {
                Command::Delete(ids) => {
                    let ids = self.state.still_held(&ids);
                    (!ids.is_empty()).then_some(Command::Delete(ids))
                }
                Command::Expunge(ids) => {
                    let ids = self.state.still_held(&ids);
                    (!ids.is_empty()).then_some(Command::Expunge(ids))
                }
                other => Some(other),
            })
            .collect();
        tracing::debug!(asked = held.ids.len(), commands = cmds.len(), "held delete sent");
        let mut taken = true;
        for cmd in cmds {
            taken &= self.engine.offer(cmd);
        }
        if !taken {
            // No answer will come for it: show the mail again instead of hiding it for good.
            tracing::warn!("held delete was not taken by the engine");
            self.state.show_again(&held.ids);
            self.state.reload();
            self.state.status = Status::Error("Could not delete: Rustle's mail engine is not running".into());
        }
        taken
    }

    /// The engine finished a move or delete, or gave up on the one about `failed`.
    pub(super) fn a_delete_ended(&mut self, failed: &[MessageId]) {
        let waiting = self.held_delete.as_ref().map(|h| h.ids.as_slice()).unwrap_or_default();
        self.state.a_delete_ended(failed, waiting);
    }

    pub(super) fn undo_delete(&mut self, _: &UndoDelete, _: &mut Window, cx: &mut Context<Self>) {
        let Some(held) = self.held_delete.take() else { return };
        self.state.bring_back(&held.ids);
        self.after_selection(self.state.selected_message, cx);
    }

    /// Answer the question before a delete for good. `false` when no question was open.
    pub(super) fn answer_delete_question(&mut self, delete: bool, cx: &mut Context<Self>) -> bool {
        if self.state.delete_question().is_none() {
            return false;
        }
        if delete {
            self.delete_now(cx);
        } else {
            self.state.forget_delete_question();
            cx.notify();
        }
        true
    }

    pub(super) fn answer_delete_yes(&mut self, _: &AnswerDeleteYes, _: &mut Window, cx: &mut Context<Self>) {
        self.answer_delete_question(true, cx);
    }

    pub(super) fn answer_delete_no(&mut self, _: &AnswerDeleteNo, _: &mut Window, cx: &mut Context<Self>) {
        self.answer_delete_question(false, cx);
    }

    pub(super) fn has_blocking_dialog(&self) -> bool {
        self.folder_dialog.is_some()
            || self.settings_view.is_some()
            || self.event_form.is_some()
            || self.form.is_some()
            || self.password_dialog.is_some()
            || self.rules_dialog.is_some()
            || self.web_form.is_some()
            || self.pdf_big.is_some()
    }

    /// Which keys work now. While the question before a delete for good or a modal dialog is
    /// on screen, main-window shortcuts do not reach the mail behind it. The keys that write,
    /// delete or move mail need the mail itself on screen (`MailScreen`).
    pub(super) fn key_context(&self) -> KeyContext {
        let mut keys = KeyContext::default();
        if self.close_question_open() {
            keys.add("CloseQuestion");
            return keys;
        }
        if self.state.delete_question().is_some() {
            keys.add("DeleteQuestion");
            return keys;
        }
        // Blocking dialogs handle their own keys and Esc.
        if self.has_blocking_dialog() {
            return keys;
        }
        // MailView-owned overlays: only Esc (and ?/F1 for the key list) work until dismissed.
        if self.link_warning.is_some() || self.unsubscribe_ask.is_some() {
            keys.add("MailOverlay");
            return keys;
        }
        if self.keys_open {
            keys.add("KeyList");
            return keys;
        }
        keys.add("MailView");
        if self.shows_actions() && self.menu.is_none() {
            keys.add("MailScreen");
        }
        keys
    }

    pub(super) fn render_undo_button(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        self.held_delete.as_ref()?;
        Some(
            div()
                .id("undo-delete")
                .debug_selector(|| "undo-delete".into())
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .px_2()
                .rounded(px(4.))
                .border_1()
                .border_color(Theme::accent())
                .text_color(Theme::bright())
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()))
                .child("Undo")
                .child(div().text_color(Theme::muted()).child("Ctrl+Z"))
                .on_click(cx.listener(|this, _, w, cx| this.undo_delete(&UndoDelete, w, cx)))
                .into_any_element(),
        )
    }

    pub(super) fn render_delete_question(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let question = self.state.delete_question()?.to_string();
        let card = div()
            .id("delete-question")
            .debug_selector(|| "delete-question".into())
            .w(scaled(400.))
            .max_w_full()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(px(6.))
            .border_1()
            .border_color(Theme::error())
            .bg(Theme::sidebar())
            .child(
                div()
                    .debug_selector(|| "delete-question-text".into())
                    .text_base()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child(question),
            )
            .child(div().text_sm().text_color(Theme::muted()).child("Mail deleted for good is not kept in Trash."))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_xs().text_color(Theme::muted()).child("Enter deletes, Esc cancels"))
                    .child(button("delete-question-no", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                        this.answer_delete_question(false, cx);
                    })))
                    .child(button("delete-question-yes", "Delete", true).on_click(once(cx.listener(
                        |this, _, _, cx| {
                            this.answer_delete_question(true, cx);
                        },
                    )))),
            );
        Some(
            div()
                .id("delete-question-overlay")
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(gpui::hsla(0., 0., 0., 0.55))
                .child(card)
                .into_any_element(),
        )
    }
}
