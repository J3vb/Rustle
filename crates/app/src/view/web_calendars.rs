//! Web calendars on the calendar screen: the subscribe dialog and removing
//! one. The engine downloads; this only opens, closes and reports.

use gpui::{AppContext, Context, Focusable};
use rustle_engine::{Command, Event};

use super::{MailView, Open};
use crate::calendar_view::WebCalendarRequest;
use crate::state::Status;
use crate::web_calendar_form::{WebCalendarForm, WebCalendarFormEvent};

impl MailView {
    pub(super) fn web_calendar_request(&mut self, request: &WebCalendarRequest, cx: &mut Context<Self>) {
        match request {
            WebCalendarRequest::Subscribe => self.open_web_form(cx),
            WebCalendarRequest::Remove(calendar) => {
                tracing::info!(calendar = calendar.0, "web calendar remove asked");
                self.engine.send(Command::RemoveWebCalendar(*calendar));
            }
        }
    }

    pub(super) fn open_web_form(&mut self, cx: &mut Context<Self>) {
        if self.web_form.is_some() || self.event_form.is_some() || self.form.is_some() {
            return;
        }
        let accounts = self.state.accounts.iter().map(|t| t.account.clone()).collect();
        let form = cx.new(|cx| WebCalendarForm::new(accounts, cx));
        let events = cx.subscribe(&form, |this: &mut Self, _, ev: &WebCalendarFormEvent, cx| match ev {
            WebCalendarFormEvent::Send(cmd) => this.engine.send((**cmd).clone()),
            WebCalendarFormEvent::Close => this.close_web_form(cx),
        });
        self.pending_focus = Some(form.read(cx).first_field(cx));
        self.web_form = Some(Open::new(form, events));
        cx.notify();
    }

    pub(super) fn close_web_form(&mut self, cx: &mut Context<Self>) {
        self.web_form = None;
        self.pending_focus = Some(self.calendar.read(cx).focus_handle(cx));
        cx.notify();
    }

    pub(super) fn web_calendars_see(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::WebCalendarAdded { name, request, .. } => {
                self.state.status = Status::Ok(format!("Web calendar \"{name}\" added"));
                if self.web_form.as_ref().is_some_and(|form| form.read(cx).request == Some(*request)) {
                    self.close_web_form(cx);
                }
            }
            Event::WebCalendarFailed { error, request } => {
                if let (Some(form), Some(request)) = (&self.web_form, request)
                    && form.read(cx).request == Some(*request)
                {
                    form.update(cx, |f, cx| f.set_error(format!("Not added: {error}"), cx));
                } else {
                    self.state.status = Status::Error(format!("Web calendar: {error}"));
                }
            }
            _ => {}
        }
    }
}

/// The subscribe dialog, centred over a dimmed window.
pub(super) fn overlay(form: gpui::Entity<WebCalendarForm>) -> impl gpui::IntoElement {
    use gpui::{InteractiveElement, ParentElement, Styled};
    gpui::div()
        .id("webcal-form-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::hsla(0., 0., 0., 0.55))
        .child(form)
}
