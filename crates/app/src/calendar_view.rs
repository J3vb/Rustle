//! The calendar screen: calendars on the left, the month in the middle, the
//! chosen day's events on the right.

use chrono::{Datelike, NaiveDate};
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, KeyBinding,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, actions, div,
    prelude::FluentBuilder, px, rgb,
};
use rustle_calendar::DisplayZone;
use rustle_domain::{Calendar, CalendarId};
use rustle_storage::Store;

use crate::calendar_state::{CalendarState, DayEvent};
use crate::event_form::Target;
use crate::theme::{Theme, scaled};

actions!(calendar, [DayLeft, DayRight, WeekUp, WeekDown, PrevMonth, NextMonth, Today, NewEvent]);

/// Asks the window to open the event dialog.
pub struct OpenEventForm(pub Target);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("CalendarView");
    vec![
        KeyBinding::new("left", DayLeft, ctx),
        KeyBinding::new("right", DayRight, ctx),
        KeyBinding::new("up", WeekUp, ctx),
        KeyBinding::new("down", WeekDown, ctx),
        KeyBinding::new("pageup", PrevMonth, ctx),
        KeyBinding::new("pagedown", NextMonth, ctx),
        KeyBinding::new("t", Today, ctx),
        KeyBinding::new("n", NewEvent, ctx),
    ]
}

/// Events listed in one day cell before "+N more".
const EVENTS_PER_CELL: usize = 3;
const SIDE_W: f32 = 220.;
const DAY_PANE_W: f32 = 300.;
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

pub struct CalendarView {
    pub state: CalendarState,
    /// Accounts whose calendar sync failed, with what to tell the user.
    pub problems: Vec<String>,
    focus: FocusHandle,
}

impl EventEmitter<OpenEventForm> for CalendarView {}

impl CalendarView {
    pub fn new(store: Store, cx: &mut Context<Self>) -> Self {
        let today = chrono::Local::now().date_naive();
        Self {
            state: CalendarState::new(store, today, DisplayZone::Local),
            problems: Vec::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.state.today = chrono::Local::now().date_naive();
        self.state.reload();
        cx.notify();
    }

    fn day_left(&mut self, _: &DayLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.state.move_selection(-1);
        cx.notify();
    }
    fn day_right(&mut self, _: &DayRight, _: &mut Window, cx: &mut Context<Self>) {
        self.state.move_selection(1);
        cx.notify();
    }
    fn week_up(&mut self, _: &WeekUp, _: &mut Window, cx: &mut Context<Self>) {
        self.state.move_selection(-7);
        cx.notify();
    }
    fn week_down(&mut self, _: &WeekDown, _: &mut Window, cx: &mut Context<Self>) {
        self.state.move_selection(7);
        cx.notify();
    }
    fn prev_month(&mut self, _: &PrevMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.state.shift_month(-1);
        cx.notify();
    }
    fn next_month(&mut self, _: &NextMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.state.shift_month(1);
        cx.notify();
    }
    fn today(&mut self, _: &Today, _: &mut Window, cx: &mut Context<Self>) {
        self.state.go_today();
        cx.notify();
    }

    fn new_event(&mut self, _: &NewEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.open_new(cx);
    }

    /// New event on the chosen day, in the first calendar on screen.
    pub fn open_new(&mut self, cx: &mut Context<Self>) {
        let shown = self.state.calendars.iter().find(|c| !self.state.hidden.contains(&c.id));
        if let Some(cal) = shown.or(self.state.calendars.first()) {
            cx.emit(OpenEventForm(Target::New { day: self.state.selected, calendar: cal.id }));
        }
    }

    pub fn open_existing(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(ev) = self.state.day(self.state.selected).get(ix).filter(|e| e.url.is_some()) {
            cx.emit(OpenEventForm(Target::Existing(ev.clone())));
        }
    }

    fn color_of(&self, id: CalendarId) -> Hsla {
        let ix = self.state.calendars.iter().position(|c| c.id == id).unwrap_or(0);
        self.state
            .calendar(id)
            .and_then(|c| parse_color(c.color.as_deref()))
            .unwrap_or_else(|| Theme::account_color(ix))
    }

    fn render_calendar_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("calendar-list")
            .flex()
            .flex_col()
            .flex_none()
            .w(scaled(SIDE_W))
            .h_full()
            .overflow_y_scroll()
            .bg(Theme::sidebar())
            .border_r_1()
            .border_color(Theme::border())
            .px(px(10.))
            .py(px(10.))
            .gap_1()
            .text_sm()
            .child(div().text_xs().text_color(Theme::muted()).pb_1().child("CALENDARS"));
        if !self.state.has_calendars() {
            col = col.child(div().debug_selector(|| "no-calendars".into()).text_xs().text_color(Theme::muted()).child(
                "No calendars yet. Accounts on servers with CalDAV show theirs after the next sync. \
                 Gmail and Outlook accounts need to sign in again once to allow calendar access.",
            ));
        }
        for (ix, cal) in self.state.calendars.iter().enumerate() {
            let id = cal.id;
            let hidden = self.state.hidden.contains(&id);
            col = col.child(
                div()
                    .id(("calendar", ix))
                    .debug_selector(move || format!("calendar-{ix}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(scaled(26.))
                    .px_2()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .when(hidden, |d| d.opacity(0.45))
                    .child(
                        div()
                            .flex_none()
                            .size(px(10.))
                            .rounded(px(2.))
                            .border_1()
                            .border_color(self.color_of(id))
                            .when(!hidden, |d| d.bg(self.color_of(id))),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(cal.name.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.toggle_calendar(id);
                        cx.notify();
                    })),
            );
        }
        for p in &self.problems {
            col = col.child(div().pt_2().text_xs().text_color(Theme::warn()).child(p.clone()));
        }
        col
    }

    fn render_month(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let month = self.state.month;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(scaled(44.))
            .px_4()
            .border_b_1()
            .border_color(Theme::border())
            .child(
                div()
                    .debug_selector(|| "month-title".into())
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child(month.format("%B %Y").to_string()),
            )
            .child(div().flex_1())
            .child(
                nav_button("prev-month", "‹")
                    .on_click(cx.listener(|this, _, w, cx| this.prev_month(&PrevMonth, w, cx))),
            )
            .child(nav_button("today", "Today").on_click(cx.listener(|this, _, w, cx| this.today(&Today, w, cx))))
            .child(
                nav_button("next-month", "›")
                    .on_click(cx.listener(|this, _, w, cx| this.next_month(&NextMonth, w, cx))),
            );

        let weekdays = div().flex().flex_none().h(scaled(26.)).border_b_1().border_color(Theme::border()).children(
            WEEKDAYS
                .iter()
                .map(|d| div().flex_1().flex().items_center().px_2().text_xs().text_color(Theme::muted()).child(*d)),
        );

        let grid = self.state.grid();
        let mut rows = div().flex().flex_col().flex_1().min_h_0();
        for week in grid.chunks(7) {
            let mut row = div().flex().flex_1().min_h_0().border_b_1().border_color(Theme::row_border());
            for day in week {
                row = row.child(self.render_cell(*day, cx));
            }
            rows = rows.child(row);
        }
        div().flex().flex_col().flex_1().min_w_0().h_full().child(header).child(weekdays).child(rows)
    }

    fn render_cell(&self, day: NaiveDate, cx: &mut Context<Self>) -> impl IntoElement {
        let in_month = day.month() == self.state.month.month();
        let selected = day == self.state.selected;
        let today = day == self.state.today;
        let events = self.state.day(day);
        let key = day.format("%Y-%m-%d").to_string();
        let mut cell = div()
            .id(SharedString::from(format!("day-{key}")))
            .debug_selector(move || format!("day-{key}"))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .gap(px(2.))
            .p(px(4.))
            .border_r_1()
            .border_color(Theme::row_border())
            .cursor_pointer()
            .when(selected, |d| d.bg(Theme::selected()))
            .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.state.select(day);
                cx.notify();
            }))
            .child(
                div().flex().child(
                    div()
                        .px(px(5.))
                        .rounded(px(9.))
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .text_color(if today {
                            Theme::bg()
                        } else if in_month {
                            Theme::text()
                        } else {
                            Theme::muted()
                        })
                        .when(today, |d| d.bg(Theme::accent()))
                        .child(day.day().to_string()),
                ),
            );
        for ev in events.iter().take(EVENTS_PER_CELL) {
            cell = cell.child(self.event_chip(ev));
        }
        if events.len() > EVENTS_PER_CELL {
            cell = cell.child(
                div().text_xs().text_color(Theme::muted()).child(format!("+{} more", events.len() - EVENTS_PER_CELL)),
            );
        }
        cell
    }

    fn event_chip(&self, ev: &DayEvent) -> impl IntoElement {
        let color = self.color_of(ev.calendar);
        let o = &ev.occurrence;
        let title = if o.summary.is_empty() { "(no title)".to_string() } else { o.summary.clone() };
        let chip =
            div().flex().items_center().gap(px(4.)).h(scaled(18.)).px(px(4.)).rounded(px(3.)).text_xs().min_w_0();
        if o.all_day {
            chip.bg(color.opacity(0.25)).child(div().truncate().text_color(Theme::bright()).child(title))
        } else {
            chip.child(div().flex_none().size(px(6.)).rounded_full().bg(color))
                .child(
                    div()
                        .flex_none()
                        .font_family(Theme::mono_family())
                        .text_color(Theme::muted())
                        .child(o.start.format("%H:%M").to_string()),
                )
                .child(div().min_w_0().truncate().child(title))
        }
    }

    fn render_day_pane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let day = self.state.selected;
        let mut col = div()
            .id("day-pane")
            .flex()
            .flex_col()
            .flex_none()
            .w(scaled(DAY_PANE_W))
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(Theme::border())
            .px_4()
            .py_3()
            .gap_3()
            .text_sm()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "day-title".into())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Theme::bright())
                            .child(day.format("%A %-d %B").to_string()),
                    )
                    .when(self.state.has_calendars(), |d| {
                        d.child(
                            nav_button("new-event", "+ New   N")
                                .on_click(cx.listener(|this, _, _, cx| this.open_new(cx))),
                        )
                    }),
            );
        let events = self.state.day(day);
        if events.is_empty() {
            col = col.child(div().text_xs().text_color(Theme::muted()).child("Nothing planned."));
        }
        for (ix, ev) in events.iter().enumerate() {
            let o = &ev.occurrence;
            let when = if o.all_day {
                "All day".to_string()
            } else if o.start.date() == o.end.date() || o.end == o.start {
                format!("{} – {}", o.start.format("%H:%M"), o.end.format("%H:%M"))
            } else {
                format!("{} – {}", o.start.format("%H:%M"), o.end.format("%a %-d %b %H:%M"))
            };
            let calendar = self.state.calendar(ev.calendar).map(|c: &Calendar| c.name.clone()).unwrap_or_default();
            let title = if o.summary.is_empty() { "(no title)".to_string() } else { o.summary.clone() };
            let mut item = div()
                .id(("day-event", ix))
                .debug_selector(move || format!("day-event-{ix}"))
                .flex()
                .gap_2()
                .p_1()
                .rounded(px(4.))
                .when(ev.url.is_some(), |d| d.cursor_pointer().hover(|s| s.bg(Theme::hover())))
                .on_click(cx.listener(move |this, _, _, cx| this.open_existing(ix, cx)))
                .child(div().flex_none().w(px(3.)).rounded(px(2.)).bg(self.color_of(ev.calendar)))
                .child({
                    let mut body = div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .min_w_0()
                        .child(div().text_color(Theme::bright()).font_weight(FontWeight::MEDIUM).child(title))
                        .child(
                            div().font_family(Theme::mono_family()).text_xs().text_color(Theme::muted()).child(when),
                        );
                    if !o.location.is_empty() {
                        body = body.child(div().text_xs().child(o.location.clone()));
                    }
                    body = body.child(div().text_xs().text_color(Theme::muted()).child(calendar));
                    if !o.description.trim().is_empty() {
                        let text: String = o.description.trim().chars().take(600).collect();
                        body = body.child(div().pt_1().text_xs().text_color(Theme::text_read()).child(text));
                    }
                    body
                });
            item = item.min_w_0();
            col = col.child(item);
        }
        col
    }
}

fn nav_button(id: &'static str, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .h(scaled(26.))
        .px_3()
        .rounded(px(4.))
        .border_1()
        .border_color(Theme::border())
        .text_sm()
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .child(label)
}

/// `#RRGGBB` or `#RRGGBBAA` (alpha ignored).
fn parse_color(color: Option<&str>) -> Option<Hsla> {
    let hex = color?.trim().strip_prefix('#')?;
    let rgb_part = hex.get(0..6)?;
    u32::from_str_radix(rgb_part, 16).ok().map(|v| rgb(v).into())
}

impl Focusable for CalendarView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CalendarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("calendar-view")
            .key_context("CalendarView")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::day_left))
            .on_action(cx.listener(Self::day_right))
            .on_action(cx.listener(Self::week_up))
            .on_action(cx.listener(Self::week_down))
            .on_action(cx.listener(Self::prev_month))
            .on_action(cx.listener(Self::next_month))
            .on_action(cx.listener(Self::today))
            .on_action(cx.listener(Self::new_event))
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.render_calendar_list(cx))
            .child(self.render_month(cx))
            .child(self.render_day_pane(cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_from_the_server() {
        assert!(parse_color(Some("#3A87ADFF")).is_some());
        assert!(parse_color(Some("#3a87ad")).is_some());
        assert!(parse_color(Some("blue")).is_none());
        assert!(parse_color(None).is_none());
    }
}
