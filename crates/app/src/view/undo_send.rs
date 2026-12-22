//! Undo send: a sent message waits a few seconds in the Outbox, with an Undo button
//! that takes it back into the compose screen.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{App, Context, div, px};
use rustle_domain::{AccountId, OutboxId, OutboxState};
use rustle_engine::{Command, Event};

use super::MailView;
use crate::account_form::button;
use crate::state::Status;
use crate::theme::{Theme, scaled};

/// A new send can still be checked while other Undo buttons are counting down.
#[derive(Default)]
pub(super) struct UndoSend {
    pending: Option<(AccountId, i64, String)>,
    ready: Vec<(OutboxId, String)>,
}

impl UndoSend {
    fn forget(&mut self, id: OutboxId) {
        self.ready.retain(|(queued, _)| *queued != id);
    }
}

impl MailView {
    /// A message from the compose screen: unless it was sent for later, it waits the
    /// seconds of the "Undo send" setting before it goes out.
    pub(super) fn offer_with_undo_delay(&mut self, mut cmd: Command) -> bool {
        let seconds = self.settings.undo_send_seconds;
        let mut pending = None;
        if let Command::Send { account, draft, .. } = &mut cmd
            && draft.send_at.is_none()
            && seconds > 0
        {
            let until = chrono::Utc::now().timestamp_millis() + i64::from(seconds) * 1000;
            draft.send_at = Some(until);
            draft.undo_delay = true;
            let name = if draft.subject.trim().is_empty() { draft.to.join(", ") } else { draft.subject.clone() };
            pending = Some((*account, until, name));
        }
        // A refusal has no queue acknowledgement. Leave earlier Undo buttons and their timers alone.
        if !self.engine.offer(cmd) {
            return false;
        }
        if pending.is_some() {
            self.undo_send.get_or_insert_default().pending = pending;
        }
        true
    }

    pub(super) fn expire_undo(&mut self, id: OutboxId, cx: &mut Context<Self>) {
        if let Some(undo) = self.undo_send.as_mut() {
            undo.forget(id);
            if undo.ready.is_empty() && undo.pending.is_none() {
                self.undo_send = None;
            }
            cx.notify();
        }
    }

    /// A one-mail window is gone: the Undo buttons it still had move to the main window.
    pub(super) fn hand_over_undo(&mut self, cx: &mut App) {
        let (Some(main), Some(undo)) = (self.main.clone(), self.undo_send.take()) else { return };
        if undo.ready.is_empty() {
            return;
        }
        // The window can be closing from inside the main window's own update.
        cx.defer(move |cx| {
            let _ = main.update(cx, |main, cx| main.take_over_undo(undo.ready, cx));
        });
    }

    fn take_over_undo(&mut self, handed: Vec<(OutboxId, String)>, cx: &mut Context<Self>) {
        for (id, name) in handed {
            let Some(item) = self.state.store().outbox_get(id).ok().flatten() else { continue };
            if item.state != OutboxState::Waiting || item.send_at <= chrono::Utc::now().timestamp_millis() {
                continue;
            }
            self.undo_send.get_or_insert_default().ready.push((id, name));
            self.expire_undo_at(id, item.send_at, cx);
        }
        cx.notify();
    }

    /// Takes the Undo button away when the message goes out (`until`, Unix milliseconds).
    fn expire_undo_at(&mut self, id: OutboxId, until: i64, cx: &mut Context<Self>) {
        let left = until.saturating_sub(chrono::Utc::now().timestamp_millis()).max(0) as u64;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(left)).await;
            let _ = this.update(cx, |v, cx| v.expire_undo(id, cx));
        })
        .detach();
    }

    pub(super) fn undo_send_sees(&mut self, event: &Event, cx: &mut Context<Self>) {
        let Some(undo) = self.undo_send.as_mut() else { return };
        let Some((owner, _, _)) = undo.pending.as_ref() else { return };
        match event {
            Event::SendQueued { account, id } if account == owner => {
                let Some((_, requested, name)) = undo.pending.take() else { return };
                // The engine moves the deadline past the attachment checks. Use its persisted time.
                let queued = self.state.store().outbox_get(*id).ok().flatten();
                if queued.as_ref().is_some_and(|item| item.state == OutboxState::Stopped) {
                    if undo.ready.is_empty() {
                        self.undo_send = None;
                    }
                    cx.notify();
                    return;
                }
                let until = queued.map_or(requested, |item| item.send_at);
                undo.ready.push((*id, name));
                // The reader handles its own admission with or without an Undo delay.
                if !self.reader {
                    self.state.status = self.state.queued_status(*id, "Sending…");
                }
                self.expire_undo_at(*id, until, cx);
                cx.notify();
            }
            // It did not pass the checks: the compose screen is still open.
            // (An outbox retry of another mail failing says nothing about this one.)
            Event::SendFailed { account, kept: rustle_engine::Kept::No, .. } if account == owner => {
                undo.pending = None;
                if undo.ready.is_empty() {
                    self.undo_send = None;
                }
                cx.notify();
            }
            _ => {}
        }
    }

    /// The Undo button: the message leaves the Outbox and opens again to change it.
    fn undo_send(&mut self, id: OutboxId, cx: &mut Context<Self>) {
        if self.compose.is_some() {
            // Only one message can be open to write: the bar stays until the time is up.
            self.state.status = Status::Error("Close the message you are writing first, then press Undo.".into());
            cx.notify();
            return;
        }
        if !self.undo_send.as_ref().is_some_and(|u| u.ready.iter().any(|(queued, _)| *queued == id)) {
            return;
        }
        self.take_as_draft(id, true, cx);
        if let Some(compose) = self.compose.as_deref().cloned() {
            tracing::info!(outbox = id.0, "send undone");
            // The wait was only there to undo it: sending again starts a new one.
            compose.update(cx, |c, _| c.forget_schedule());
            self.state.status = Status::Ok("Not sent. You can change it and send it again.".into());
        }
        cx.notify();
    }

    pub(super) fn undo_send_showing(&self) -> bool {
        self.undo_send.as_ref().is_some_and(|u| !u.ready.is_empty())
    }

    pub(super) fn render_undo_send(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let undo = self.undo_send.as_ref().filter(|u| !u.ready.is_empty())?;
        let mut bars = div().debug_selector(|| "undo-send".into()).flex().flex_none().flex_col();
        for (id, name) in &undo.ready {
            let id = *id;
            bars = bars.child(
                div()
                    .id(gpui::SharedString::from(format!("undo-row-{}", id.0)))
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
                    .child(div().flex_1().truncate().child(format!("Sending in a moment… {name}")))
                    .child(
                        button("undo-send-button", "Undo", true)
                            .on_click(cx.listener(move |this, _, _, cx| this.undo_send(id, cx))),
                    ),
            );
        }
        Some(bars)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_timer_cannot_discard_another_button_or_a_pending_check() {
        let mut undo = UndoSend {
            pending: Some((AccountId(1), 100, "Third".into())),
            ready: vec![(OutboxId(1), "First".into()), (OutboxId(2), "Second".into())],
        };
        undo.forget(OutboxId(1));
        undo.forget(OutboxId(1));
        assert_eq!(undo.ready, [(OutboxId(2), "Second".to_string())]);
        assert!(undo.pending.is_some());
    }
}
