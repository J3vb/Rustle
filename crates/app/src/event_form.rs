//! The dialog to create, change or delete a calendar event.

use crate::click::once;
use chrono::NaiveDate;
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, ScrollHandle, SharedString,
    Subscription, Window, actions, div, px,
};
use rustle_calendar::DisplayZone;
use rustle_domain::{Calendar, CalendarId};
use rustle_engine::calendar::EventTarget;
use rustle_engine::{Command, EventDraft};

use crate::account_form::button;
use crate::calendar_state::DayEvent;
use crate::event_draft::{FormValues, REMINDER_CHOICES, now_in, reminder_label};
use crate::input::{Changed, TextInput};
use crate::tab_inside::tab_inside;
use crate::textarea::TextArea;
use crate::theme::{Theme, scaled};

actions!(event_form, [FocusNext, FocusPrev, Submit, Cancel]);

// Where the rows with a field are among the rows that scroll (see `render_body`).
const TITLE_ROW: usize = 0;
const TIMES_ROW: usize = 1;
const LOCATION_ROW: usize = 3;
const NOTES_ROW: usize = 4;

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("EventForm");
    vec![
        KeyBinding::new("tab", FocusNext, ctx),
        KeyBinding::new("shift-tab", FocusPrev, ctx),
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("escape", Cancel, ctx),
    ]
}

/// What the dialog opens on.
#[derive(Debug, Clone)]
pub enum Target {
    /// `hour`: start at this hour; without it the form picks a usual time.
    New {
        day: NaiveDate,
        calendar: CalendarId,
        hour: Option<u32>,
    },
    Existing(Box<DayEvent>),
}

pub(crate) fn next_request() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub enum EventFormEvent {
    Send(Box<Command>),
    Close,
}

pub struct EventForm {
    pub calendar: CalendarId,
    calendars: Vec<Calendar>,
    /// The stored event file being changed; `None` for a new event.
    target: Option<Box<EventTarget>>,
    pub request: Option<u64>,
    /// A repeating event: only the text can change.
    pub repeats: bool,
    zone: DisplayZone,
    today: NaiveDate,
    title: Entity<TextInput>,
    start_date: Entity<TextInput>,
    start_time: Entity<TextInput>,
    end_date: Entity<TextInput>,
    end_time: Entity<TextInput>,
    location: Entity<TextInput>,
    notes: Entity<TextArea>,
    pub all_day: bool,
    /// Minutes before the start; `None` is no reminder.
    pub reminder: Option<u32>,
    reminder_was: Option<Option<u32>>,
    custom_reminder: bool,
    initial: FormValues,
    pub busy: bool,
    pub error: Option<String>,
    confirm_delete: bool,
    focus: FocusHandle,
    /// The fields between the title and the buttons, which scroll in a short window.
    scroll: ScrollHandle,
    /// The keyboard was moved here for this wait. Once is enough: a question on top keeps it.
    keys_moved: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<EventFormEvent> for EventForm {}

impl EventForm {
    pub fn new(
        target: Target,
        calendars: Vec<Calendar>,
        zone: DisplayZone,
        today: NaiveDate,
        cx: &mut Context<Self>,
    ) -> Self {
        let has_alarm = matches!(&target, Target::Existing(ev) if !ev.occurrence.reminders.is_empty());
        let (calendar, target, repeats, values) = match &target {
            Target::New { day, calendar, hour } => {
                let values = match hour {
                    Some(hour) => FormValues::for_new_at(*day, *hour),
                    // The calendar's own today (tests set one), at the clock's time.
                    None => FormValues::for_new(*day, today.and_time(now_in(&zone).time())),
                };
                (*calendar, None, false, values)
            }
            Target::Existing(ev) => (ev.calendar, ev.target.clone(), ev.repeats, FormValues::for_event(&ev.occurrence)),
        };
        let input = |cx: &mut Context<Self>, name: &'static str, placeholder: &'static str, tab: isize, text: &str| {
            let text = text.to_string();
            cx.new(|cx| {
                let mut i = TextInput::new(placeholder, tab, cx).named(name);
                i.set_text(text, cx);
                i
            })
        };
        let title = input(cx, "Title", "Title", 1, &values.title);
        let start_date = input(cx, "Start date", "dd/mm/yyyy", 2, &values.start_date);
        let start_time = input(cx, "Start time", "hh:mm", 3, &values.start_time);
        let end_date = input(cx, "End date", "dd/mm/yyyy", 4, &values.end_date);
        let end_time = input(cx, "End time", "hh:mm", 5, &values.end_time);
        let location = input(cx, "Location", "Location (optional)", 6, &values.location);
        let notes_text = values.notes.clone();
        let notes = cx.new(|cx| {
            let mut a = TextArea::new("Notes (optional)", 7, cx).named("Notes");
            a.set_text(notes_text, 0, cx);
            a
        });
        let mut subs = Vec::new();
        let fields = [
            (&title, TITLE_ROW),
            (&start_date, TIMES_ROW),
            (&start_time, TIMES_ROW),
            (&end_date, TIMES_ROW),
            (&end_time, TIMES_ROW),
            (&location, LOCATION_ROW),
        ];
        for (field, row) in fields {
            subs.push(cx.subscribe(field, move |this: &mut Self, _, _: &Changed, cx| {
                this.error = None;
                this.confirm_delete = false;
                // Typing in a field that was scrolled away brings it back.
                this.scroll.scroll_to_item(row);
                cx.notify();
            }));
        }
        subs.push(cx.subscribe(&notes, |this: &mut Self, _, _: &Changed, cx| {
            this.scroll.scroll_to_item(NOTES_ROW);
            cx.notify();
        }));
        Self {
            calendar,
            calendars,
            target,
            request: None,
            repeats,
            zone,
            today,
            title,
            start_date,
            start_time,
            end_date,
            end_time,
            location,
            notes,
            all_day: values.all_day,
            reminder: values.reminder,
            reminder_was: values.reminder_was,
            custom_reminder: has_alarm && values.reminder.is_none(),
            initial: values,
            busy: false,
            error: None,
            confirm_delete: false,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            keys_moved: false,
            _subs: subs,
        }
    }

    pub fn is_new(&self) -> bool {
        self.target.is_none()
    }

    fn exception(&self) -> bool {
        self.target.as_ref().is_some_and(|t| t.recurrence_id.is_some())
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        self.title.read(cx).focus_handle(cx)
    }

    pub fn values(&self, cx: &App) -> FormValues {
        let t = |e: &Entity<TextInput>| e.read(cx).text().to_string();
        FormValues {
            title: t(&self.title),
            start_date: t(&self.start_date),
            start_time: t(&self.start_time),
            end_date: t(&self.end_date),
            end_time: t(&self.end_time),
            all_day: self.all_day,
            repeats: self.repeats,
            location: t(&self.location),
            notes: self.notes.read(cx).text().to_string(),
            reminder: self.reminder,
            reminder_was: self.reminder_was,
            exact_reminder: self.initial.exact_reminder,
            original_utc: self.initial.original_utc,
            original_floating: self.initial.original_floating,
        }
    }

    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.request = None;
        self.error = Some(error);
        cx.notify();
    }

    pub fn set_all_day(&mut self, all_day: bool, cx: &mut Context<Self>) {
        if !self.repeats {
            self.all_day = all_day;
            self.error = None;
            cx.notify();
        }
    }

    pub fn set_reminder(&mut self, reminder: Option<u32>, cx: &mut Context<Self>) {
        // A day chip chooses a wall-clock day even if Outlook's original exact
        // minute count happens to have the same label. Untouched intervals stay exact.
        let exact_day = self.initial.exact_reminder && reminder.is_some_and(|m| m > 0 && m.is_multiple_of(1440));
        if self.custom_reminder || (exact_day && self.reminder_was == Some(reminder)) {
            self.reminder_was = None;
            self.custom_reminder = false;
        }
        self.reminder = reminder;
        self.error = None;
        self.confirm_delete = false;
        cx.notify();
    }

    /// The usual choices, plus the event's own when it is another one.
    fn reminder_choices(&self) -> Vec<Option<u32>> {
        let mut minutes: Vec<u32> = REMINDER_CHOICES.to_vec();
        for own in [self.initial.reminder, self.reminder].into_iter().flatten() {
            if !minutes.contains(&own) {
                minutes.push(own);
            }
        }
        minutes.sort_unstable();
        std::iter::once(None).chain(minutes.into_iter().map(Some)).collect()
    }

    fn render_reminder(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut chips = div().flex().flex_wrap().gap(px(6.));
        if self.custom_reminder {
            chips = chips.child(chip("event-reminder-custom".into(), true).child("Custom reminder (kept)"));
        }
        for choice in self.reminder_choices() {
            let chosen = !self.custom_reminder && choice == self.reminder;
            let (key, text) = match choice {
                None => ("none".to_string(), "None".to_string()),
                Some(m) => (m.to_string(), reminder_label(m)),
            };
            chips = chips.child(
                chip(SharedString::from(format!("event-reminder-{key}")), chosen)
                    .child(text)
                    .on_click(cx.listener(move |t, _, _, cx| t.set_reminder(choice, cx))),
            );
        }
        chips
    }

    pub fn set_calendar(&mut self, calendar: CalendarId, cx: &mut Context<Self>) {
        if self.is_new() {
            self.calendar = calendar;
            cx.notify();
        }
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let values = self.values(cx);
        let changed = values.all_day != self.initial.all_day
            || values.start_date != self.initial.start_date
            || values.end_date != self.initial.end_date
            || values.start_time != self.initial.start_time
            || values.end_time != self.initial.end_time;
        match values.to_fields(&self.zone, self.today) {
            Err(e) => self.set_error(e, cx),
            Ok(fields) => {
                self.busy = true;
                self.error = None;
                let request = next_request();
                self.request = Some(request);
                let draft = EventDraft {
                    calendar: self.calendar,
                    target: self.target.clone(),
                    fields,
                    change_times: !self.repeats && (self.is_new() || changed),
                    request,
                };
                tracing::info!(new = draft.target.is_none(), "event form: save");
                cx.emit(EventFormEvent::Send(Box::new(Command::SaveEvent(draft))));
                cx.notify();
            }
        }
    }

    /// First click asks to confirm, the second deletes.
    pub fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else { return };
        if self.busy || self.exception() {
            return;
        }
        if !self.confirm_delete {
            self.confirm_delete = true;
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        tracing::info!("event form: delete");
        let request = next_request();
        self.request = Some(request);
        let command = Command::DeleteEvent { calendar: self.calendar, target: *target, series: self.repeats, request };
        cx.emit(EventFormEvent::Send(Box::new(command)));
        cx.notify();
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        self.save(cx);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(EventFormEvent::Close);
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        tab_inside(&self.focus, true, window, cx);
        self.show_focused(window, cx);
    }

    fn focus_prev(&mut self, _: &FocusPrev, window: &mut Window, cx: &mut Context<Self>) {
        tab_inside(&self.focus, false, window, cx);
        self.show_focused(window, cx);
    }

    /// Scroll to the field the keys just went to.
    fn show_focused(&self, window: &Window, cx: &mut Context<Self>) {
        let focused = |field: &Entity<TextInput>| field.focus_handle(cx).is_focused(window);
        let times = [&self.start_date, &self.start_time, &self.end_date, &self.end_time];
        let row = if focused(&self.title) {
            TITLE_ROW
        } else if times.into_iter().any(focused) {
            TIMES_ROW
        } else if focused(&self.location) {
            LOCATION_ROW
        } else if self.notes.focus_handle(cx).is_focused(window) {
            NOTES_ROW
        } else {
            return;
        };
        self.scroll.scroll_to_item(row);
        cx.notify();
    }

    fn render_times(&self, cx: &mut Context<Self>) -> impl IntoElement {
        if self.repeats {
            let v = self.values(cx);
            let when = if v.all_day {
                format!("{} – {}", v.start_date, v.end_date)
            } else {
                format!("{} {} – {} {}", v.start_date, v.start_time, v.end_date, v.end_time)
            };
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_family(Theme::mono_family()).text_xs().child(when))
                .child(div().debug_selector(|| "event-repeats".into()).text_xs().text_color(Theme::muted()).child(
                    if self.exception() {
                        "Save changes only this occurrence. Delete it in the original calendar."
                    } else {
                        "Save changes the series. Delete removes every date, including moved meetings."
                    },
                ));
        }
        let date_time = |date: &Entity<TextInput>, time: &Entity<TextInput>, all_day: bool| {
            div()
                .flex()
                .gap_2()
                // The date box gives the few pixels the two columns are short: what
                // sticks out of the fields is cut off.
                .child(div().w(scaled(130.)).min_w_0().flex_shrink(1.).child(date.clone()))
                .when(!all_day, |d| d.child(div().w(scaled(80.)).flex_none().child(time.clone())))
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_4()
                    .child(
                        div()
                            .min_w_0()
                            .child(label("Starts", date_time(&self.start_date, &self.start_time, self.all_day))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "event-ends".into())
                            .min_w_0()
                            .child(label("Ends", date_time(&self.end_date, &self.end_time, self.all_day))),
                    ),
            )
            .child(
                div()
                    .id("event-all-day")
                    .debug_selector(|| "event-all-day".into())
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .cursor_pointer()
                    .child(
                        div()
                            .size(scaled(14.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(Theme::input_border())
                            .when(self.all_day, |d| d.bg(Theme::accent()).border_color(Theme::accent())),
                    )
                    .child("All day")
                    .on_click(cx.listener(|t, _, _, cx| {
                        let next = !t.all_day;
                        t.set_all_day(next, cx);
                    })),
            )
    }
}

/// A choice in a row of choices. `name` is also its test selector.
fn chip(name: SharedString, chosen: bool) -> gpui::Stateful<gpui::Div> {
    let selector = name.to_string();
    div()
        .id(name)
        .debug_selector(move || selector)
        .h(scaled(26.))
        .px_3()
        .flex()
        .items_center()
        .rounded(px(4.))
        .border_1()
        .text_xs()
        .cursor_pointer()
        .when(chosen, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
        .when(!chosen, |d| {
            d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover()))
        })
}

fn label(text: &'static str, field: impl IntoElement) -> impl IntoElement {
    div().flex().flex_col().gap_1().text_xs().text_color(Theme::muted()).child(text).child(field)
}

impl Focusable for EventForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl EventForm {
    /// The fields, between the title and the buttons. They scroll when the window is
    /// too short for them.
    fn render_body(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut body = div()
            .id("event-body")
            .debug_selector(|| "event-body".into())
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .gap_3()
            .px(px(20.))
            // With an error under it, the error keeps the space at the bottom.
            .pb(px(if self.error.is_some() && !self.busy { 12. } else { 18. }))
            .text_sm();
        // Keep the submitted values visible without accepting edits that a successful write would discard.
        if self.busy {
            let v = self.values(cx);
            let when = if v.all_day {
                format!("{} – {} (all day)", v.start_date, v.end_date)
            } else {
                format!("{} {} – {} {}", v.start_date, v.start_time, v.end_date, v.end_time)
            };
            let reminder = if self.custom_reminder {
                "Custom reminder (kept)".into()
            } else {
                v.reminder.map(reminder_label).unwrap_or_else(|| "None".into())
            };
            let value = |text: String| div().truncate().text_color(Theme::text()).child(text);
            if let Some(cal) = self.calendars.iter().find(|c| c.id == self.calendar) {
                body = body.child(label("Calendar", value(cal.name.clone())));
            }
            return body
                .child(label("Title", value(v.title)))
                .child(label("When", value(when)))
                .child(label("Reminder", value(reminder)))
                .child(label("Location", value(v.location)))
                .child(label("Notes", value(v.notes)))
                .child(
                    div().debug_selector(|| "event-busy".into()).text_xs().child("Sending to the calendar server…"),
                );
        }
        body = body
            .child(label("Title", div().debug_selector(|| "event-title".into()).child(self.title.clone())))
            .child(self.render_times(cx))
            .child(label("Reminder", self.render_reminder(cx)))
            .child(label("Location", div().debug_selector(|| "event-location".into()).child(self.location.clone())))
            .child(label(
                "Notes",
                div().debug_selector(|| "event-notes".into()).h(scaled(90.)).flex_none().child(self.notes.clone()),
            ));

        if self.is_new() && self.calendars.len() > 1 {
            let mut chips = div().flex().flex_wrap().gap(px(6.));
            for (ix, cal) in self.calendars.iter().enumerate() {
                let chosen = cal.id == self.calendar;
                let id = cal.id;
                chips = chips.child(
                    chip(SharedString::from(format!("event-calendar-{ix}")), chosen)
                        .child(cal.name.clone())
                        .on_click(cx.listener(move |t, _, _, cx| t.set_calendar(id, cx))),
                );
            }
            body = body.child(label("Calendar", chips));
        }

        body
    }

    /// What went wrong. Under the fields and outside what scrolls, so it is always in sight.
    fn render_error(&self) -> Option<gpui::Div> {
        let err = self.error.clone().filter(|_| !self.busy)?;
        Some(
            div()
                .debug_selector(|| "event-error".into())
                .flex_none()
                .px(px(20.))
                .pb(px(18.))
                .text_xs()
                .text_color(Theme::error())
                .child(err),
        )
    }
}

impl Render for EventForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let heading: SharedString = if self.is_new() { "New event".into() } else { "Edit event".into() };
        if self.busy && !self.keys_moved {
            window.focus(&self.focus, cx);
        } else if !self.busy && self.focus.is_focused(window) {
            window.focus(&self.first_field(cx), cx);
            // Back from the server: show the field the keys are in.
            if self.keys_moved {
                self.scroll.scroll_to_item(TITLE_ROW);
            }
        }
        self.keys_moved = self.busy;
        let body = self.render_body(cx);
        let mut buttons = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px(px(20.))
            .py(px(14.))
            .border_t_1()
            .border_color(Theme::border());
        if !self.busy && !self.is_new() && !self.exception() {
            let text = match (self.repeats, self.confirm_delete) {
                (true, false) => "Delete series",
                (true, true) => "Delete all dates?",
                (false, true) => "Click again to delete",
                (false, false) => "Delete",
            };
            buttons = buttons
                .child(button("event-delete", text, false).on_click(once(cx.listener(|t, _, _, cx| t.delete(cx)))));
        }
        let close = if self.busy { "Close" } else { "Cancel" };
        let cancel = button("event-cancel", close, false).on_click(cx.listener(|_, _, _, cx| {
            cx.emit(EventFormEvent::Close);
        }));
        buttons = buttons.child(div().flex_1()).child(cancel);
        if !self.busy {
            let save = button("event-save", "Save", true).on_click(cx.listener(|t, _, _, cx| t.save(cx)));
            buttons = buttons.child(save);
        }

        div()
            .id("event-form")
            .role(gpui::Role::Dialog)
            .aria_label("Event")
            .debug_selector(|| "event-form".into())
            .key_context("EventForm")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_prev))
            .w(scaled(460.))
            .max_h(gpui::relative(0.94))
            .flex()
            .flex_col()
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::input_border())
            .rounded(px(6.))
            .shadow_lg()
            .text_color(Theme::text())
            .child(
                div()
                    .debug_selector(|| "event-heading".into())
                    .flex_none()
                    .px(px(20.))
                    .pt(px(16.))
                    // The space under the title stays when the fields below it scroll.
                    .pb(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child(heading),
            )
            .child(body)
            .children(self.render_error())
            .child(buttons)
    }
}
