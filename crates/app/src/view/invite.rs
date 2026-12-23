//! The invitation card above a mail that carries a meeting invitation, and
//! the Accept / Maybe / Decline buttons. The rules live in `crate::invite`.

use crate::click::once;
use std::cell::Cell;

use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_calendar::{Answer, Method};
use rustle_domain::{Account, Address, MessageBody, MessageId, MessageSummary};
use rustle_engine::Command;

use super::{MailView, Screen};
use crate::invite::{InviteCard, answer_draft, answer_word, card, current_answer, sender_differs};
use crate::state::{BodyView, Status};
use crate::theme::{Theme, scaled};

const ADDING_ANSWER: &str = "Adding your answer to the Outbox…";

/// What the card needs, read once when the mail is opened and again after
/// an answer or a calendar change (not on every frame).
#[derive(Clone)]
pub(super) struct InviteShown {
    pub(super) card: InviteCard,
    /// The answer given before, with the version of the meeting it was for.
    pub(super) answered: Option<(Answer, u32)>,
    pub(super) pending: bool,
    pub(super) in_calendar: bool,
    /// The mail came from this address, not from the organizer the answer goes to.
    pub(super) other_sender: Option<String>,
}

/// An answer waiting for "Send anyway" (the mail is not from the organizer),
/// and which mail the reading pane showed last. The question belongs to one
/// visit of one mail: show another mail, nothing, or another screen, and it
/// is gone instead of waiting for the way back.
#[derive(Default)]
pub(super) struct InviteConfirm {
    submitting: Option<rustle_domain::AccountId>,
    waiting: Cell<Option<(MessageId, Answer)>>,
    drawn_for: Cell<Option<MessageId>>,
    drawn_now: Cell<Option<MessageId>>,
}

impl InviteConfirm {
    /// A mail is drawn (also while its text loads). Another mail drops the question.
    pub(super) fn seen(&self, id: MessageId) {
        self.drawn_now.set(Some(id));
        if self.drawn_for.replace(Some(id)) != Some(id) {
            self.waiting.set(None);
        }
    }

    /// The reading pane is drawn. When it showed no mail this time (no
    /// selection, several selected, drafts), the question is dropped.
    pub(super) fn pane_drawn(&self) {
        let now = self.drawn_now.take();
        if self.drawn_for.replace(now) != now {
            self.waiting.set(None);
        }
    }

    /// The open question for this mail.
    fn for_mail(&self, id: MessageId) -> Option<Answer> {
        self.seen(id);
        self.waiting.get().filter(|(waiting, _)| *waiting == id).map(|(_, answer)| answer)
    }

    fn ask(&self, id: MessageId, answer: Answer) {
        self.drawn_for.set(Some(id));
        self.waiting.set(Some((id, answer)));
    }

    pub(super) fn clear(&self) {
        self.waiting.set(None);
    }
}

impl MailView {
    /// The message's list row, or the store's when it is not in the visible
    /// list (folded into a conversation, or the list changed since).
    pub(super) fn message_summary(&self, id: MessageId) -> Option<MessageSummary> {
        match self.state.messages.iter().find(|m| m.id == id) {
            Some(m) => Some(m.clone()),
            None => self.state.store().message_summary(id).ok().flatten(),
        }
    }

    /// The account that holds this message.
    pub(super) fn account_of_message(&self, id: MessageId) -> Option<&Account> {
        let folder = self.message_summary(id)?.folder_id;
        self.state.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)).map(|t| &t.account)
    }

    /// Use the same invited address for the remembered answer and the outgoing mail.
    fn invited_alias(
        &self,
        id: MessageId,
        account: &Account,
        invite: &InviteCard,
    ) -> rustle_storage::Result<Option<Address>> {
        let invited =
            |email: &str| invite.event.attendees.iter().any(|a| a.who.email.trim().eq_ignore_ascii_case(email.trim()));
        // Copies sent to different attendees can carry identical calendar parts.
        // Prefer our invited To addresses, then Cc from this copy's MIME headers.
        let to = self.message_summary(id).map(|m| m.to).unwrap_or_default();
        let cc = match &self.state.body {
            BodyView::Ready(shown, body) if *shown == id => body.cc.as_slice(),
            _ => &[],
        };
        let primary = invited(&account.config.email);
        let mut aliases = self.state.store().aliases(account.id)?;
        aliases.retain(|a| invited(&a.email));
        for recipients in [to.as_slice(), cc] {
            let addressed = |email: &str| recipients.iter().any(|a| a.email.trim().eq_ignore_ascii_case(email.trim()));
            if primary && addressed(&account.config.email) {
                return Ok(None);
            }
            if let Some(alias) = aliases.iter().find(|a| addressed(&a.email)) {
                return Ok(Some(alias.clone()));
            }
        }
        Ok(if primary { None } else { aliases.into_iter().next() })
    }

    /// The invitation in this mail, if it has one.
    fn read_invite(&self, id: MessageId, body: &MessageBody, cx: &gpui::App) -> Option<InviteShown> {
        let ics = body.invite.as_deref()?;
        let account = self.account_of_message(id);
        let me = account.map(|a| a.config.email.clone()).unwrap_or_default();
        let card = card(ics, &self.calendar.read(cx).state.zone(), &me)?;
        let store = self.state.store();
        let (answered, pending) = account
            .and_then(|a| {
                let alias = self.invited_alias(id, a, &card).ok()?;
                // An answer from before the organizer became part of the key is still shown.
                let keys = [rustle_calendar::answer_key(&card.event), rustle_calendar::old_answer_key(&card.event)];
                let (saved, pending) = keys.iter().find_map(|uid| {
                    let key = rustle_storage::InviteAnswer::key_for(uid, alias.as_ref());
                    store.invite_answer_status(a.id, &key).ok().flatten()
                })?;
                Some((Some((Answer::from_name(&saved.answer)?, saved.sequence)), pending))
            })
            .unwrap_or_default();
        let in_calendar = account.is_some_and(|a| store.calendar_has_uid(a.id, &card.event.uid).unwrap_or(false));
        let other_sender = if card.can_answer { self.other_sender(id, &card) } else { None };
        Some(InviteShown { card, answered, pending, in_calendar, other_sender })
    }

    fn invite_shown(&self, id: MessageId, body: &MessageBody, cx: &gpui::App) -> Option<InviteShown> {
        let mut cache = self.invite_shown.borrow_mut();
        if cache.as_ref().map(|(shown, _)| *shown) != Some(id) {
            *cache = Some((id, self.read_invite(id, body, cx)));
        }
        cache.as_ref().and_then(|(_, shown)| shown.clone())
    }

    /// The calendar changed: "in your calendar" may be true now.
    pub(super) fn invite_sees(&mut self, event: &rustle_engine::Event) {
        use rustle_engine::Event;
        // Only one send at a time can wait for admission to the Outbox across windows.
        let submitting = self.invite_confirm.submitting;
        match event {
            Event::SendQueued { account, id } if submitting == Some(*account) => {
                self.invite_confirm.submitting = None;
                if self.reader {
                    let queued = self.state.queued_status(*id, "Your answer was queued.");
                    for status in std::iter::once(&mut self.state.status).chain(&mut self.before_print) {
                        if matches!(status, Status::Ok(s) if s == ADDING_ANSWER) {
                            *status = queued.clone();
                        }
                    }
                }
            }
            Event::SendFailed { account, kept: rustle_engine::Kept::No, .. } if submitting == Some(*account) => {
                self.invite_confirm.submitting = None;
            }
            _ => {}
        }
        if matches!(
            event,
            Event::CalendarSynced { changed: true, .. }
                | Event::CalendarFailed { .. }
                | Event::EventSaved { .. }
                | Event::SendQueued { .. }
                | Event::MessageSent { .. }
                | Event::InviteAnswerWritten { .. }
                | Event::AccountRemoved { .. }
        ) {
            self.invite_shown.take();
        }
    }

    /// The mail's sender, when it is not the organizer the answer goes to.
    pub(super) fn other_sender(&self, id: MessageId, card: &InviteCard) -> Option<String> {
        let sender = self.message_summary(id).and_then(|m| m.from);
        sender_differs(card, sender.as_ref().map(|a| a.email.as_str()))
    }

    /// A button was pressed. When the mail is not from the organizer, only
    /// ask: the answer would go to an address the sender chose. Decided from
    /// the card itself, never from what was drawn last.
    fn press_answer(&mut self, id: MessageId, invite: &InviteCard, answer: Answer, cx: &mut Context<Self>) {
        if self.other_sender(id, invite).is_some() {
            self.invite_confirm.ask(id, answer);
            cx.notify();
        } else {
            self.answer_invite(id, invite, answer, cx);
        }
    }

    fn cancel_answer(&mut self, cx: &mut Context<Self>) {
        self.invite_confirm.clear();
        cx.notify();
    }

    /// Send the answer to the organizer and remember it.
    fn answer_invite(&mut self, id: MessageId, invite: &InviteCard, answer: Answer, cx: &mut Context<Self>) {
        let Some(account) = self.account_of_message(id).cloned() else { return };
        let config = &account.config;
        let alias = match self.invited_alias(id, &account, invite) {
            Ok(alias) => alias,
            Err(e) => {
                self.state.status = Status::Error(format!("Could not check the invited address: {e}"));
                cx.notify();
                return;
            }
        };
        let email = alias.as_ref().map_or(config.email.as_str(), |a| a.email.as_str());
        let name = alias.as_ref().and_then(|a| a.name.as_deref()).unwrap_or(&config.display_name);
        let Some(mut draft) = answer_draft(invite, email, name, answer, id, chrono::Utc::now()) else { return };
        draft.from = alias;
        let cmd = Command::WriteInviteAnswer {
            account: account.id,
            invite: invite.ics.clone(),
            answer,
            draft: Box::new(draft),
        };
        if !self.offer_direct_send(cmd, cx) {
            return;
        }
        tracing::info!(account = account.id.0, answer = answer.as_str(), "queueing invitation answer");
        self.invite_confirm.submitting = Some(account.id);
        self.state.status = Status::Ok(ADDING_ANSWER.into());
        self.invite_confirm.clear();
        cx.notify();
    }

    fn show_invite_day(&mut self, day: chrono::NaiveDate, cx: &mut Context<Self>) {
        if let Some(main) = self.main.clone() {
            cx.defer(move |cx| {
                let _ = main.update(cx, |view, cx| view.show_invite_day(day, cx));
            });
            return;
        }
        self.show_screen(Screen::Calendar, cx);
        self.calendar.update(cx, |c, cx| {
            c.state.select(day);
            cx.notify();
        });
    }

    /// The card above the mail text. `None` for a mail without an invitation.
    pub(super) fn render_invite(&self, id: MessageId, body: &MessageBody, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let confirm = self.invite_confirm.for_mail(id);
        let InviteShown { card: invite, answered, pending, in_calendar, other_sender } =
            self.invite_shown(id, body, cx)?;

        let line = |label: &'static str, text: String| {
            div()
                .flex()
                .gap_2()
                .child(div().flex_none().w(scaled(56.)).text_color(Theme::muted()).child(label))
                .child(div().flex_1().min_w_0().child(text))
        };
        let mut box_ = div()
            .debug_selector(|| "invite-card".into())
            .flex()
            .flex_col()
            .gap_1()
            .mb_3()
            .px(px(14.))
            .py(px(10.))
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::border())
            .bg(Theme::bar())
            .text_sm()
            .child(div().text_xs().text_color(Theme::muted()).child(format!("📅 {}", invite.headline)))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(invite.title.clone()));
        if !invite.when.is_empty() {
            box_ = box_.child(line("When", invite.when.clone()));
        }
        if !invite.place.is_empty() {
            box_ = box_.child(line("Where", invite.place.clone()));
        }
        if let Some(organizer) = &invite.organizer {
            box_ = box_.child(line("Organizer", organizer.clone()).debug_selector(|| "invite-organizer".into()));
        }
        if let (true, Some(sender)) = (invite.can_answer, &other_sender) {
            box_ = box_.child(
                div()
                    .debug_selector(|| "invite-other-sender".into())
                    .text_xs()
                    .text_color(Theme::error())
                    .child(format!(
                        "⚠ This mail came from {sender}, not from the organizer. An answer goes to the organizer's address above."
                    )),
            );
        }
        if invite.method == Method::Request && invite.guests > 1 {
            box_ = box_.child(line("Guests", format!("{} people are invited", invite.guests)));
        }

        let mut actions = div().flex().flex_wrap().items_center().gap_2().pt_1();
        if invite.can_answer {
            let (current, changed_since) = current_answer(answered, invite.event.sequence);
            for (name, label, answer) in [
                ("invite-accept", "Accept", Answer::Accept),
                ("invite-maybe", "Maybe", Answer::Maybe),
                ("invite-decline", "Decline", Answer::Decline),
            ] {
                let chosen = current == Some(answer);
                let invite = invite.clone();
                actions = actions.child(
                    div()
                        .id(name)
                        .debug_selector(move || name.to_string())
                        .flex()
                        .items_center()
                        .h(scaled(26.))
                        .px_3()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if chosen { Theme::accent() } else { Theme::input_border() })
                        .when(chosen, |d| d.bg(Theme::selected()).text_color(Theme::bright()))
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        // Not by colour alone: the chosen answer has a check mark.
                        .when(chosen, |d| {
                            d.child(div().debug_selector(move || format!("{name}-chosen")).pr_1().child("✓"))
                        })
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.press_answer(id, &invite, answer, cx))),
                );
            }
            if let (Some(answer), Some(organizer)) = (confirm, &invite.organizer) {
                let send = invite.clone();
                actions = actions.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(div().text_xs().child(format!("Send \"{}\" to {organizer}?", answer_word(answer))))
                        .child(
                            crate::account_form::button("invite-confirm", "Send anyway", true)
                                .debug_selector(|| "invite-confirm".into())
                                .on_click(once(
                                    cx.listener(move |this, _, _, cx| this.answer_invite(id, &send, answer, cx)),
                                )),
                        )
                        .child(
                            crate::account_form::button("invite-cancel", "Don't send", false)
                                .debug_selector(|| "invite-cancel".into())
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_answer(cx))),
                        ),
                );
            }
            let note = match current {
                Some(_) if pending => "Your answer is in the Outbox.".into(),
                Some(answer) => format!("You {}. Press another button to change your answer.", answer_word(answer)),
                None if changed_since => {
                    "The organizer changed this meeting after your answer. Please answer again.".into()
                }
                None => "Your answer is sent to the organizer by mail.".into(),
            };
            actions = actions.child(
                div().debug_selector(|| "invite-answer".into()).text_xs().text_color(Theme::muted()).child(note),
            );
        }
        if let (true, Some(day)) = (in_calendar || invite.method == Method::Reply, invite.day) {
            actions = actions.child(
                div()
                    .id("invite-show")
                    .debug_selector(|| "invite-show".into())
                    .text_xs()
                    .cursor_pointer()
                    .text_color(Theme::accent())
                    .hover(|s| s.text_color(Theme::bright()))
                    .child(if in_calendar { "In your calendar: show the day" } else { "Show the day in the calendar" })
                    .on_click(cx.listener(move |this, _, _, cx| this.show_invite_day(day, cx))),
            );
        }
        Some(box_.child(actions))
    }
}
