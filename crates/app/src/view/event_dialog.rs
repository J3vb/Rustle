//! The event dialog (new or changed event) and what calendar events from the
//! engine do to the calendar screen and that dialog.

use gpui::prelude::*;
use gpui::{Context, Focusable};

use super::{MailView, Open};
use crate::event_form::{EventForm, EventFormEvent};

impl MailView {
    pub fn open_event_form(&mut self, target: crate::event_form::Target, cx: &mut Context<Self>) {
        // The open dialog holds what was typed: a second ask never throws that away.
        if self.event_form.is_some() {
            return;
        }
        let (calendars, zone, today) = {
            let c = self.calendar.read(cx);
            (c.state.calendars.iter().filter(|cal| !cal.web).cloned().collect(), c.state.zone(), c.state.today)
        };
        let form = cx.new(|cx| EventForm::new(target, calendars, zone, today, cx));
        let events = cx.subscribe(&form, |this: &mut Self, _, ev: &EventFormEvent, cx| match ev {
            EventFormEvent::Send(cmd) => this.engine.send((**cmd).clone()),
            EventFormEvent::Close => this.close_event_form(cx),
        });
        self.pending_focus = Some(form.read(cx).first_field(cx));
        self.event_form = Some(Open::new(form, events));
        cx.notify();
    }

    pub(super) fn close_event_form(&mut self, cx: &mut Context<Self>) {
        self.event_form = None;
        self.pending_focus = Some(self.calendar.read(cx).focus_handle(cx));
        cx.notify();
    }

    /// Close the dialog when its job is done, or show why it failed.
    pub(super) fn calendar_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        self.stale_calendars_see(event, cx);
        match event {
            Event::CalendarSynced { account, changed } => self.calendar.update(cx, |c, cx| {
                c.problems.remove(account);
                if *changed || !c.state.has_calendars() {
                    c.reload(cx);
                }
                cx.notify();
            }),
            Event::AccountRemoved { account } => self.calendar.update(cx, |c, cx| {
                c.problems.remove(account);
                c.reload(cx);
            }),
            Event::InviteAnswerWritten { .. } | Event::WebCalendarAdded { .. } | Event::WebCalendarsChanged { .. } => {
                self.calendar.update(cx, |c, cx| c.reload(cx));
            }
            Event::EventSaved { request, .. } => {
                self.calendar.update(cx, |c, cx| c.reload(cx));
                if self.event_form.as_ref().is_some_and(|form| form.read(cx).request == Some(*request)) {
                    self.close_event_form(cx);
                }
            }
            Event::EventFailed { error, needs_sign_in, request } => {
                let text = if *needs_sign_in {
                    "The calendar server refused the login. Sign in to this account again, then retry.".to_string()
                } else {
                    format!("Not saved: {error}")
                };
                if let Some(form) = &self.event_form
                    && form.read(cx).request == Some(*request)
                {
                    form.update(cx, |f, cx| f.set_error(text, cx));
                }
            }
            // An account removed while it was syncing has nothing to report.
            Event::CalendarFailed { account, .. } if self.state.accounts.iter().all(|a| a.account.id != *account) => {}
            Event::CalendarFailed { account, error, needs_sign_in } => {
                let email = self.state.account_email(*account);
                let text = if let Some(advice) = self.state.permission_advice(*account, error) {
                    format!("{email}: {advice}")
                } else if *needs_sign_in {
                    format!("{email}: sign in again to allow calendar access.")
                } else {
                    format!("{email}: {error}")
                };
                self.calendar.update(cx, |c, cx| {
                    c.problems.insert(*account, text);
                    // Other calendars and web subscriptions may already have changed.
                    c.reload(cx);
                });
            }
            _ => {}
        }
    }
}
