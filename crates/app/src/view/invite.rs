//! The invitation card above a mail that carries a meeting invitation, and
//! the Accept / Maybe / Decline buttons. The rules live in `crate::invite`.

use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_calendar::{Answer, Method};
use rustle_domain::{Account, MessageBody, MessageId};
use rustle_engine::Command;

use super::{MailView, Screen};
use crate::invite::{InviteCard, answer_draft, answer_word, card, current_answer};
use crate::state::Status;
use crate::theme::{Theme, scaled};

/// What the card needs, read once when the mail is opened and again after
/// an answer or a calendar change (not on every frame).
#[derive(Clone)]
pub(super) struct InviteShown {
    pub(super) card: InviteCard,
    /// The answer given before, with the version of the meeting it was for.
    pub(super) answered: Option<(Answer, u32)>,
    pub(super) in_calendar: bool,
}

impl MailView {
    /// The account that holds this message.
    pub(super) fn account_of_message(&self, id: MessageId) -> Option<&Account> {
        let folder = self.state.messages.iter().find(|m| m.id == id)?.folder_id;
        self.state.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == folder)).map(|t| &t.account)
    }

    /// The invitation in this mail, if it has one.
    fn read_invite(&self, id: MessageId, body: &MessageBody, cx: &gpui::App) -> Option<InviteShown> {
        let ics = body.invite.as_deref()?;
        let account = self.account_of_message(id);
        let me = account.map(|a| a.config.email.clone()).unwrap_or_default();
        let card = card(ics, &self.calendar.read(cx).state.zone(), &me)?;
        let (account, store) = (account.map(|a| a.id), self.state.store());
        let answered = account
            .and_then(|a| store.invite_answer(a, &card.event.uid).ok().flatten())
            .and_then(|a| Some((Answer::from_name(&a.answer)?, a.sequence)));
        let in_calendar = account.is_some_and(|a| store.calendar_has_uid(a, &card.event.uid).unwrap_or(false));
        Some(InviteShown { card, answered, in_calendar })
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
        if matches!(
            event,
            Event::CalendarSynced { changed: true, .. } | Event::EventSaved { .. } | Event::AccountRemoved { .. }
        ) {
            self.invite_shown.take();
        }
    }

    /// Send the answer to the organizer and remember it.
    fn answer_invite(&mut self, id: MessageId, invite: &InviteCard, answer: Answer, cx: &mut Context<Self>) {
        let Some(account) = self.account_of_message(id).cloned() else { return };
        let config = &account.config;
        let Some(draft) = answer_draft(invite, &config.email, &config.display_name, answer, id, chrono::Utc::now())
        else {
            return;
        };
        let organizer = draft.to.first().cloned().unwrap_or_default();
        tracing::info!(account = account.id.0, answer = answer.as_str(), "invitation answered");
        self.engine.send(Command::Send { account: account.id, draft, source: None });
        let now = chrono::Utc::now().timestamp();
        let store = self.state.store();
        if let Err(e) =
            store.set_invite_answer(account.id, &invite.event.uid, invite.event.sequence, answer.as_str(), now)
        {
            tracing::error!(error = %e, "could not save the answer to the invitation");
        }
        self.state.status = Status::Ok(format!("You {}. Your answer goes to {organizer}.", answer_word(answer)));
        self.invite_shown.take();
        cx.notify();
    }

    fn show_invite_day(&mut self, day: chrono::NaiveDate, cx: &mut Context<Self>) {
        self.show_screen(Screen::Calendar, cx);
        self.calendar.update(cx, |c, cx| {
            c.state.select(day);
            cx.notify();
        });
    }

    /// The card above the mail text. `None` for a mail without an invitation.
    pub(super) fn render_invite(&self, id: MessageId, body: &MessageBody, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let InviteShown { card: invite, answered, in_calendar } = self.invite_shown(id, body, cx)?;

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
                        .on_click(cx.listener(move |this, _, _, cx| this.answer_invite(id, &invite, answer, cx))),
                );
            }
            let note = match current {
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
