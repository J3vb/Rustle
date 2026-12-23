//! The Outbox: mail that was sent off and is not out yet.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_domain::{DraftContent, OutboxId, OutboxItem, OutboxState};
use rustle_engine::{Command, Event};

use super::{MailView, Screen, format_date};
use crate::compose_logic::local_time;
use crate::state::Status;
use crate::theme::{Theme, scaled};

/// What the outbox says about a message, in one line.
pub fn state_line(item: &OutboxItem) -> String {
    let why = item.last_error.as_deref().unwrap_or("no reason given");
    let later = item.scheduled_at().is_some_and(|at| at > chrono::Utc::now().timestamp_millis());
    match item.state {
        OutboxState::Sending => "Sending…".into(),
        OutboxState::Waiting if later && item.attempts == 0 => format!("Sends {}", local_time(item.send_at)),
        OutboxState::Waiting if item.attempts == 0 => "Waiting to be sent".into(),
        OutboxState::Waiting => {
            let next = chrono::DateTime::from_timestamp_millis(item.next_try_at)
                .map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string())
                .unwrap_or_default();
            format!("Not sent yet: {why}. Rustle tries again at {next}.")
        }
        OutboxState::SignIn => format!("Not sent: {why}. Sign in to the account again; it is sent after that."),
        OutboxState::Stopped => format!("Not sent: {why}"),
    }
}

/// The compose screen for a message taken back out of the outbox.
pub fn as_draft(item: &OutboxItem) -> DraftContent {
    let send_at = item.scheduled_at();
    if let Some(source) = &item.source {
        return DraftContent { send_at, ..source.clone() };
    }
    let d = &item.draft;
    DraftContent {
        kind: "new".into(),
        to: d.to.join(", "),
        cc: d.cc.join(", "),
        bcc: d.bcc.join(", "),
        subject: d.subject.clone(),
        body: d.body.clone(),
        in_reply_to: d.in_reply_to.clone(),
        references: d.references.clone(),
        replying_to: d.replying_to,
        attachments_from: d.attachments_from,
        files: d.files.clone(),
        send_at,
        from: d.from.clone(),
        ..Default::default()
    }
}

impl MailView {
    /// Read the outbox again after something in it changed.
    pub(super) fn refresh_outbox(&mut self, cx: &mut Context<Self>) {
        self.refresh_after_change(None, cx);
    }

    fn refresh_after_change(&mut self, changed: Option<OutboxId>, cx: &mut Context<Self>) {
        // Undo in a reader changes the main window's Outbox without an engine event.
        // Let the main window refresh all readers after this one's click has finished.
        if let Some(main) = self.main.clone() {
            cx.defer(move |cx| {
                let _ = main.update(cx, |main, cx| main.refresh_after_change(changed, cx));
            });
            return;
        }
        let items = self.state.store().outbox_list().inspect_err(|e| {
            tracing::error!(error = %e, "could not read the outbox");
        });
        self.update_schedules(items.as_deref().ok(), changed, cx);
        if let Ok(items) = items {
            self.outbox = items;
        } else if let Some(id) = changed {
            // The action succeeded. Drop the obsolete row even when the list cannot be reloaded.
            self.outbox.retain(|item| item.id != id);
        }
        if self.outbox.is_empty() {
            self.show_outbox = false;
        }
        self.prune_problems();
        self.confirm_outbox_delete = None;
        if self.close_question_open() {
            // After this update: the editors in other windows hear the same news first.
            let me = cx.entity();
            cx.defer(move |cx| me.update(cx, |view, cx| view.refresh_close_question(cx)));
        }
        cx.notify();
    }

    pub(super) fn update_schedules(
        &mut self,
        items: Option<&[OutboxItem]>,
        changed: Option<OutboxId>,
        cx: &mut Context<Self>,
    ) {
        let check = |view: &mut Self, cx: &mut Context<Self>| {
            if let Some(id) = changed {
                view.expire_undo(id, cx);
                // Deleting an unsent reply changes the invitation card without an engine event.
                if view.invite_shown.take().is_some() {
                    cx.notify();
                }
            }
            if let Some(old) = view.state.retire_schedule(items, changed) {
                // Idle hides a reader's status bar but reads as "Starting" in the main window.
                if !view.reader && view.state.status == Status::Idle {
                    view.state.status = Status::Ok("Ready".into());
                }
                if view.before_print.as_ref() == Some(&old) {
                    view.before_print = Some(Status::Idle);
                }
                cx.notify();
            }
        };
        check(self, cx);
        for (_, reader) in &self.readers {
            let _ = reader.update(cx, |view, _, cx| check(view, cx));
        }
    }

    pub(super) fn outbox_sees(&mut self, event: &Event, cx: &mut Context<Self>) {
        if matches!(
            event,
            Event::SendQueued { .. } | Event::OutboxChanged | Event::MessageSent { .. } | Event::SendFailed { .. }
        ) {
            self.refresh_outbox(cx);
        }
    }

    /// The Outbox button: show or hide the list.
    pub(super) fn toggle_outbox(&mut self, cx: &mut Context<Self>) {
        self.refresh_outbox(cx);
        self.close_pickers();
        self.show_outbox = !self.show_outbox && !self.outbox.is_empty();
        self.show_drafts = false;
        self.show_snoozed = false;
        self.show_screen(Screen::Mail, cx);
        // A message being written has the same place as the list: it goes on in its own window.
        if self.show_outbox && self.compose.is_some() {
            self.pop_out_compose(cx);
        }
    }

    /// "Send now": do not wait for the next try.
    pub(super) fn outbox_send_now(&mut self, id: OutboxId, cx: &mut Context<Self>) {
        match self.state.store().outbox_retry_now(id) {
            Ok(true) => {
                tracing::info!(outbox = id.0, "send now asked for");
                self.engine.send(Command::SendOutbox);
                self.refresh_after_change(Some(id), cx);
                return;
            }
            Ok(false) => {}
            Err(e) => self.state.status = Status::Error(format!("Could not read the Outbox: {e}")),
        }
        self.refresh_outbox(cx);
    }

    /// Take a message out of the outbox. `None` (with a status line) when that is not possible.
    fn take_from_outbox(&mut self, id: OutboxId) -> Option<OutboxItem> {
        match self.state.store().outbox_take(id) {
            Ok(Some(item)) => Some(item),
            Ok(None) => {
                self.state.status = Status::Error("That message is being sent or has left the Outbox.".into());
                None
            }
            Err(e) => {
                self.state.status = Status::Error(format!("Could not read the Outbox: {e}"));
                None
            }
        }
    }

    /// "Change": the message leaves the outbox and opens as a draft.
    pub(super) fn outbox_edit(&mut self, id: OutboxId, cx: &mut Context<Self>) {
        if self.compose.is_some() {
            return;
        }
        self.take_as_draft(id, false, cx);
    }

    pub(super) fn take_as_draft(&mut self, id: OutboxId, undo: bool, cx: &mut Context<Self>) {
        let result = self.state.store().outbox_to_draft(id, |item| {
            let mut draft = as_draft(item);
            if undo {
                draft.send_at = None;
            }
            draft
        });
        match result {
            Ok(Some(draft)) => {
                tracing::info!(outbox = id.0, draft = draft.0, "message taken back to change it");
                self.refresh_drafts(cx);
                self.resume_draft(draft, cx);
                self.refresh_after_change(Some(id), cx);
                return;
            }
            Ok(None) => {
                self.state.status = Status::Error("That message is no longer available to change.".into());
            }
            Err(e) => {
                tracing::error!(error = %e, "could not make a draft of an outbox message");
                self.state.status = Status::Error(format!("Could not open it as a draft: {e}"));
            }
        }
        self.refresh_outbox(cx);
    }

    /// "Delete": the first click asks, the second deletes.
    pub(super) fn outbox_delete(&mut self, id: OutboxId, cx: &mut Context<Self>) {
        if self.confirm_outbox_delete != Some(id) {
            self.confirm_outbox_delete = Some(id);
            cx.notify();
            return;
        }
        // The Outbox ID cannot be reused. On deletion the pending answer
        // disappears too, so check before taking it. Be cautious on read errors.
        let deferred = self.state.store().calendar_reply_deferred(id).unwrap_or(false);
        if let Some(item) = self.take_from_outbox(id) {
            tracing::info!(outbox = id.0, "unsent message deleted");
            let note = if deferred {
                "Reply removed. Rustle did not update your calendar for this answer."
            } else if item.draft.calendar.as_ref().is_some_and(|part| part.method == "REPLY") {
                "Reply removed. Check your calendar. An earlier version may already have updated it."
            } else {
                "Deleted. It was not sent."
            };
            self.state.status = Status::Ok(note.into());
            self.refresh_after_change(Some(id), cx);
            return;
        }
        self.refresh_outbox(cx);
    }

    pub(super) fn render_outbox(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut pane = div()
            .id("outbox")
            .debug_selector(|| "outbox".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(14.))
            .gap_1()
            .text_sm()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child("Outbox"))
            .child(div().pb_2().text_xs().text_color(Theme::muted()).child(
                "Mail you sent that is not out yet. Rustle keeps trying by itself, also after you close and open it again.",
            ));
        let link = |name: String, label: &'static str, warn: bool| {
            div()
                .id(gpui::SharedString::from(name.clone()))
                .debug_selector(move || name.clone())
                .flex_none()
                .px_2()
                .text_xs()
                .cursor_pointer()
                .text_color(if warn { Theme::error() } else { Theme::muted() })
                .hover(move |s| s.text_color(if warn { Theme::error() } else { Theme::bright() }))
                .child(label)
        };
        for (ix, item) in self.outbox.iter().enumerate() {
            let id = item.id;
            let d = &item.draft;
            let subject = if d.subject.trim().is_empty() { "(no subject)".to_string() } else { d.subject.clone() };
            let to: Vec<&str> = d.to.iter().chain(&d.cc).chain(&d.bcc).map(String::as_str).collect();
            let sending = item.state == OutboxState::Sending;
            let trouble = item.attempts > 0 && !sending;
            let asking = self.confirm_outbox_delete == Some(id);
            let mut row = div()
                .debug_selector(move || format!("outbox-{ix}"))
                .flex()
                .flex_none()
                .items_center()
                .gap_2()
                .min_h(scaled(58.))
                .py_1()
                .px_2()
                .rounded(px(4.))
                .border_1()
                .border_color(Theme::border())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .child(div().truncate().text_color(Theme::bright()).child(subject))
                        .child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(Theme::muted())
                                .child(format!("To: {}", to.join(", "))),
                        )
                        .child(
                            div()
                                .debug_selector(move || format!("outbox-state-{ix}"))
                                .text_xs()
                                .text_color(if trouble { Theme::error() } else { Theme::muted() })
                                .child(state_line(item)),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .text_color(Theme::muted())
                        .child(format_date(item.created_at)),
                );
            if !sending {
                row = row
                    .child(
                        link(format!("outbox-send-{ix}"), "Send now", false)
                            .on_click(once(cx.listener(move |this, _, _, cx| this.outbox_send_now(id, cx)))),
                    )
                    // An answer to an invitation is changed on the invitation itself.
                    .when(d.calendar.is_none(), |row| {
                        row.child(
                            link(format!("outbox-edit-{ix}"), "Change", false)
                                .on_click(cx.listener(move |this, _, _, cx| this.outbox_edit(id, cx))),
                        )
                    })
                    .child(
                        link(
                            format!("outbox-delete-{ix}"),
                            if asking { "Delete? Click again" } else { "Delete" },
                            asking,
                        )
                        .on_click(once(cx.listener(move |this, _, _, cx| this.outbox_delete(id, cx)))),
                    );
            }
            pane = pane.child(row);
        }
        pane
    }
}

#[cfg(test)]
mod tests {
    use rustle_domain::{AccountId, OutgoingDraft};

    use super::*;

    fn item(state: OutboxState, attempts: u32, error: Option<&str>) -> OutboxItem {
        OutboxItem {
            id: OutboxId(1),
            account: AccountId(1),
            draft: OutgoingDraft {
                to: vec!["Anna <anna@example.be>".into(), "bart@example.be".into()],
                cc: vec!["cc@example.be".into()],
                subject: "Plans".into(),
                body: "Hello".into(),
                in_reply_to: Some("<a@x>".into()),
                ..Default::default()
            },
            source: None,
            state,
            attempts,
            last_error: error.map(str::to_string),
            next_try_at: 0,
            created_at: 0,
            send_at: 0,
        }
    }

    #[test]
    fn the_outbox_says_in_plain_words_where_a_message_stands() {
        assert_eq!(state_line(&item(OutboxState::Waiting, 0, None)), "Waiting to be sent");
        let mut later = item(OutboxState::Waiting, 0, None);
        later.send_at = chrono::Utc::now().timestamp_millis() + 3_600_000;
        assert_eq!(state_line(&later), format!("Sends {}", local_time(later.send_at)));
        later.send_at = 1;
        assert_eq!(state_line(&later), "Waiting to be sent", "the time has come");
        assert_eq!(state_line(&item(OutboxState::Sending, 2, Some("old"))), "Sending…");
        let waiting = state_line(&item(OutboxState::Waiting, 1, Some("server: no connection")));
        assert!(waiting.starts_with("Not sent yet: server: no connection. Rustle tries again at "), "{waiting}");
        assert_eq!(state_line(&item(OutboxState::Stopped, 1, Some("bad address"))), "Not sent: bad address");
        assert!(
            state_line(&item(OutboxState::SignIn, 1, Some("login failed"))).contains("Sign in to the account again")
        );
    }

    #[test]
    fn change_distinguishes_identical_deadlines_even_without_the_editor() {
        let mut it = item(OutboxState::Waiting, 0, None);
        let at = chrono::Utc::now().timestamp_millis() + 10_000;
        it.send_at = at;
        it.draft.send_at = Some(at);
        assert_eq!(as_draft(&it).send_at, Some(at));

        it.draft.undo_delay = true;
        assert_eq!(as_draft(&it).send_at, None);
        assert_eq!(state_line(&it), "Waiting to be sent");

        // Outbox → Send now clears only the row, leaving both saved times behind.
        it.send_at = 0;
        it.draft.undo_delay = false;
        it.source = Some(DraftContent { send_at: Some(at), ..Default::default() });
        assert_eq!(as_draft(&it).send_at, None);
    }

    #[test]
    fn a_message_without_its_compose_screen_can_still_be_changed() {
        let mut it = item(OutboxState::Stopped, 1, None);
        let made = as_draft(&it);
        assert_eq!((made.to.as_str(), made.cc.as_str()), ("Anna <anna@example.be>, bart@example.be", "cc@example.be"));
        assert_eq!((made.subject.as_str(), made.body.as_str(), made.kind.as_str()), ("Plans", "Hello", "new"));
        assert_eq!(made.in_reply_to.as_deref(), Some("<a@x>"));
        // With the compose screen kept, that is what comes back (bold and all).
        let kept = DraftContent { subject: "Plans".into(), marks: vec![(0, 2, 1)], ..Default::default() };
        it.source = Some(kept.clone());
        assert_eq!(as_draft(&it), kept);
    }
}
