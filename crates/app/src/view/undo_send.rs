//! Undo send: a sent message waits a few seconds in the Outbox, with an Undo button
//! that takes it back into the compose screen.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{Context, div, px};
use rustle_domain::OutboxId;
use rustle_engine::{Command, Event};

use super::MailView;
use crate::account_form::button;
use crate::theme::{Theme, scaled};

/// A message that can still be taken back.
pub(super) struct UndoSend {
    /// Known once the engine has put it in the Outbox.
    id: Option<OutboxId>,
    /// When it goes out (Unix milliseconds).
    until: i64,
}

impl MailView {
    /// A message from the compose screen: unless it was sent for later, it waits the
    /// seconds of the "Undo send" setting before it goes out.
    pub(super) fn with_undo_delay(&mut self, mut cmd: Command) -> Command {
        let seconds = self.settings.undo_send_seconds;
        if let Command::Send { draft, .. } = &mut cmd
            && draft.send_at.is_none()
            && seconds > 0
        {
            let until = chrono::Utc::now().timestamp_millis() + i64::from(seconds) * 1000;
            draft.send_at = Some(until);
            self.undo_send = Some(UndoSend { id: None, until });
        }
        cmd
    }

    pub(super) fn undo_send_sees(&mut self, event: &Event, cx: &mut Context<Self>) {
        let Some(undo) = self.undo_send.as_mut() else { return };
        match event {
            Event::SendQueued { id, .. } if undo.id.is_none() => {
                undo.id = Some(*id);
                // Not "sends at 17:18": the wait is only there to undo it.
                self.state.status = crate::state::Status::Ok("Sending…".into());
                let left = (undo.until - chrono::Utc::now().timestamp_millis()).max(0) as u64;
                let id = *id;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(left)).await;
                    let _ = this.update(cx, |v, cx| {
                        if v.undo_send.as_ref().is_some_and(|u| u.id == Some(id)) {
                            v.undo_send = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
            }
            // It did not pass the checks: the compose screen is still open.
            // (An outbox retry of another mail failing says nothing about this one.)
            Event::SendFailed { kept: rustle_engine::Kept::No, .. } if undo.id.is_none() => {
                self.undo_send = None;
                cx.notify();
            }
            _ => {}
        }
    }

    /// The Undo button: the message leaves the Outbox and opens again to change it.
    pub(super) fn undo_send(&mut self, cx: &mut Context<Self>) {
        if self.compose.is_some() {
            // Only one message can be open to write: the bar stays until the time is up.
            self.state.status =
                crate::state::Status::Error("Close the message you are writing first, then press Undo.".into());
            cx.notify();
            return;
        }
        let Some(id) = self.undo_send.take().and_then(|u| u.id) else { return };
        tracing::info!(outbox = id.0, "send undone");
        self.outbox_edit(id, cx);
        if let Some(compose) = self.compose.as_deref().cloned() {
            // The wait was only there to undo it: sending again starts a new one.
            compose.update(cx, |c, _| c.forget_schedule());
            self.state.status = crate::state::Status::Ok("Not sent. You can change it and send it again.".into());
        }
        cx.notify();
    }

    pub(super) fn undo_send_showing(&self) -> bool {
        self.undo_send.as_ref().is_some_and(|u| u.id.is_some())
    }

    pub(super) fn render_undo_send(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        self.undo_send.as_ref().filter(|u| u.id.is_some())?;
        Some(
            div()
                .debug_selector(|| "undo-send".into())
                .flex()
                .flex_none()
                .items_center()
                .gap_3()
                .h(scaled(36.))
                .px(px(14.))
                .border_t_1()
                .border_color(Theme::border())
                .bg(Theme::accent_soft())
                .text_sm()
                .text_color(Theme::bright())
                .child(div().flex_1().child("Sending in a moment…"))
                .child(
                    button("undo-send-button", "Undo", true)
                        .debug_selector(|| "undo-send-button".into())
                        .on_click(cx.listener(|this, _, _, cx| this.undo_send(cx))),
                ),
        )
    }
}
