//! The calendar screen: calendars on the left, the month or the week in the
//! middle, the chosen day's events on the right.

use crate::click::once;
use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement, IntoElement, KeyBinding,
    MouseButton, MouseDownEvent, ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled,
    Window, actions, div, point, prelude::FluentBuilder, px, relative, rgb,
};
use rustle_calendar::DisplayZone;
use rustle_domain::{AccountId, Calendar, CalendarId};
use rustle_storage::Store;

use crate::calendar_state::{CalendarMode, CalendarState, DayEvent};
use crate::event_form::Target;
use crate::theme::{Theme, scaled};

actions!(calendar, [DayLeft, DayRight, WeekUp, WeekDown, PrevMonth, NextMonth, Today, NewEvent, MonthMode, WeekMode]);

/// Asks the window to open the event dialog.
pub struct OpenEventForm(pub Target);

/// Web calendars: open the subscribe dialog, or remove one.
pub enum WebCalendarRequest {
    Subscribe,
    Remove(CalendarId),
}

/// The user switched between month and week; the window remembers it.
pub struct ModeChanged(pub CalendarMode);

pub fn key_bindings() -> Vec<KeyBinding> {
    // Letters and arrows must not fire while typing a task.
    let ctx = Some("CalendarView && !TextInput");
    vec![
        KeyBinding::new("left", DayLeft, ctx),
        KeyBinding::new("right", DayRight, ctx),
        KeyBinding::new("up", WeekUp, ctx),
        KeyBinding::new("down", WeekDown, ctx),
        KeyBinding::new("pageup", PrevMonth, ctx),
        KeyBinding::new("pagedown", NextMonth, ctx),
        KeyBinding::new("t", Today, ctx),
        KeyBinding::new("n", NewEvent, ctx),
        KeyBinding::new("m", MonthMode, ctx),
        KeyBinding::new("w", WeekMode, ctx),
    ]
}

/// Events listed in one day cell before "+N more".
const EVENTS_PER_CELL: usize = 3;
const SIDE_W: f32 = 220.;
const DAY_PANE_W: f32 = 300.;
const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/// Height of one hour in the week view, at Normal text size.
const HOUR_H: f32 = 40.;
/// Width of the column with the hours.
const HOURS_W: f32 = 52.;
/// Width of the week number in front of each week of the month.
const WEEK_NUMBER_W: f32 = 30.;
/// The week view opens with this hour at the top.
const FIRST_HOUR_SHOWN: f32 = 7.;

pub struct CalendarView {
    pub state: CalendarState,
    /// Accounts whose calendar sync failed, with what to tell the user.
    pub problems: BTreeMap<AccountId, String>,
    /// Show week numbers (a setting).
    pub week_numbers: bool,
    focus: FocusHandle,
    week_scroll: ScrollHandle,
    /// The column with the calendars and the tasks.
    list_scroll: ScrollHandle,
    /// The week view was just opened: scroll to the morning at the next draw.
    scroll_to_morning: bool,
    /// The task list under the calendars.
    pub(crate) tasks: crate::tasks_view::TaskList,
    /// Last wall-clock date observed; used to roll `state.today` forward across midnight.
    clock_today: NaiveDate,
}

impl EventEmitter<OpenEventForm> for CalendarView {}
impl EventEmitter<ModeChanged> for CalendarView {}
impl EventEmitter<WebCalendarRequest> for CalendarView {}

impl CalendarView {
    pub fn new(store: Store, cx: &mut Context<Self>) -> Self {
        let today = chrono::Local::now().date_naive();
        let tasks = crate::tasks_view::TaskList::new(store.clone(), cx);
        Self {
            state: CalendarState::new(store, today, DisplayZone::Local),
            problems: BTreeMap::new(),
            week_numbers: true,
            focus: cx.focus_handle(),
            week_scroll: ScrollHandle::new(),
            list_scroll: ScrollHandle::new(),
            scroll_to_morning: false,
            tasks,
            clock_today: today,
        }
    }

    /// Update `state.today` if the local calendar date rolled over midnight since last check.
    pub(crate) fn refresh_today(&mut self) -> bool {
        let now = chrono::Local::now().date_naive();
        if now != self.clock_today {
            self.clock_today = now;
            self.state.today = now;
            return true;
        }
        false
    }

    /// Show the month or the week (from the saved settings; says nothing back).
    pub fn use_mode(&mut self, mode: CalendarMode, cx: &mut Context<Self>) {
        if self.state.mode != mode {
            self.state.set_mode(mode);
            self.scroll_to_morning = mode == CalendarMode::Week;
            cx.notify();
        }
    }

    pub fn set_week_numbers(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.week_numbers != on {
            self.week_numbers = on;
            cx.notify();
        }
    }

    /// What is on screen, in words. The week view adds its week number.
    pub fn title(&self) -> String {
        let title = self.state.title();
        if self.week_numbers && self.state.mode == CalendarMode::Week {
            format!("{title} · week {}", CalendarState::week_number(self.state.selected))
        } else {
            title
        }
    }

    /// The Month and Week buttons.
    pub fn set_mode(&mut self, mode: CalendarMode, cx: &mut Context<Self>) {
        if self.state.mode != mode {
            self.use_mode(mode, cx);
            cx.emit(ModeChanged(mode));
        }
    }

    fn month_mode(&mut self, _: &MonthMode, _: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(CalendarMode::Month, cx);
    }

    fn week_mode(&mut self, _: &WeekMode, _: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(CalendarMode::Week, cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Local::now().date_naive();
        self.clock_today = now;
        self.state.today = now;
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
    /// A month back in the month view, a week back in the week view.
    fn prev_month(&mut self, _: &PrevMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.state.page(-1);
        cx.notify();
    }
    fn next_month(&mut self, _: &NextMonth, _: &mut Window, cx: &mut Context<Self>) {
        self.state.page(1);
        cx.notify();
    }
    fn today(&mut self, _: &Today, _: &mut Window, cx: &mut Context<Self>) {
        self.refresh_today();
        self.state.go_today();
        cx.notify();
    }

    fn new_event(&mut self, _: &NewEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.open_new(cx);
    }

    /// Where a new event goes: a calendar that can be changed, one on screen before a
    /// hidden one, in the first account that has one, and there the server's default.
    fn calendar_for_new(&self) -> Option<CalendarId> {
        let own = self.state.calendars.iter().filter(|c| c.takes_new_events());
        own.min_by_key(|c| (self.state.hidden.contains(&c.id), c.account_id, !c.is_default)).map(|c| c.id)
    }

    /// New event on the chosen day.
    pub fn open_new(&mut self, cx: &mut Context<Self>) {
        if let Some(cal) = self.calendar_for_new() {
            cx.emit(OpenEventForm(Target::New { day: self.state.selected, calendar: cal, hour: None }));
        }
    }

    /// New event on `day` starting at `hour` (a double-click in the week view).
    pub fn open_new_at(&mut self, day: NaiveDate, hour: u32, cx: &mut Context<Self>) {
        if let Some(cal) = self.calendar_for_new() {
            cx.emit(OpenEventForm(Target::New { day, calendar: cal, hour: Some(hour) }));
        }
    }

    /// Open event number `ix` of `day` (a click on it in the week view).
    pub fn open_event(&mut self, day: NaiveDate, ix: usize, cx: &mut Context<Self>) {
        self.state.select(day);
        if let Some(ev) = self.state.day(day).get(ix).filter(|e| e.target.is_some()) {
            cx.emit(OpenEventForm(Target::Existing(Box::new(ev.clone()))));
        }
        cx.notify();
    }

    pub fn open_existing(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(ev) = self.state.day(self.state.selected).get(ix).filter(|e| e.target.is_some()) {
            cx.emit(OpenEventForm(Target::Existing(Box::new(ev.clone()))));
        }
    }

    fn color_of(&self, id: CalendarId) -> Hsla {
        let ix = self.state.calendars.iter().position(|c| c.id == id).unwrap_or(0);
        self.state
            .calendar(id)
            .and_then(|c| parse_color(c.color.as_deref()))
            .unwrap_or_else(|| Theme::account_color(ix))
    }

    /// Scroll the list of calendars so this one is in sight.
    pub fn show_in_list(&mut self, id: CalendarId, cx: &mut Context<Self>) {
        if let Some(ix) = self.state.calendars.iter().position(|c| c.id == id) {
            // The rows above the first calendar: the heading, and the warning when shown.
            self.list_scroll.scroll_to_item(1 + usize::from(self.state.truncated) + ix);
            cx.notify();
        }
    }

    fn render_calendar_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut col = div()
            .id("calendar-list")
            .track_scroll(&self.list_scroll)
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
        if self.state.truncated {
            col = col.child(
                div()
                    .debug_selector(|| "calendar-repeat-limit".into())
                    .text_xs()
                    .text_color(Theme::warn())
                    .child("This view reached its limit. Some repeating events may be missing."),
            );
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
                    .when(cal.web, |d| {
                        d.child(
                            div()
                                .id(("calendar-remove", ix))
                                .debug_selector(move || format!("calendar-remove-{ix}"))
                                .flex_none()
                                .px_1()
                                .text_xs()
                                .text_color(Theme::muted())
                                .hover(|s| s.text_color(Theme::bright()))
                                .child("✕")
                                .on_click(once(cx.listener(move |_, _, _, cx| {
                                    cx.stop_propagation();
                                    cx.emit(WebCalendarRequest::Remove(id));
                                }))),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.toggle_calendar(id);
                        cx.notify();
                    })),
            );
        }
        col = col.child(
            div()
                .id("calendar-subscribe")
                .debug_selector(|| "calendar-subscribe".into())
                .pt_2()
                .px_2()
                .text_xs()
                .cursor_pointer()
                .text_color(Theme::accent())
                .hover(|s| s.text_color(Theme::bright()))
                .child("+ Subscribe to a web calendar…")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(WebCalendarRequest::Subscribe))),
        );
        for p in self.problems.values() {
            col = col.child(div().pt_2().text_xs().text_color(Theme::warn()).child(p.clone()));
        }
        col.child(self.render_tasks(cx))
    }

    /// What is on screen, the Month and Week buttons, and back / today / on.
    fn render_header(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mode = self.state.mode;
        let pick = |id: &'static str, label: &'static str, on: bool| {
            nav_button(id, label).when(on, |d| d.bg(Theme::selected()).text_color(Theme::bright()))
        };
        div()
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
                    .child(self.title()),
            )
            .child(div().flex_1())
            .child(
                pick("mode-month", "Month  M", mode == CalendarMode::Month)
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(CalendarMode::Month, cx))),
            )
            .child(
                pick("mode-week", "Week  W", mode == CalendarMode::Week)
                    .on_click(cx.listener(|this, _, _, cx| this.set_mode(CalendarMode::Week, cx))),
            )
            .child(div().w(px(8.)))
            .child(
                nav_button("prev-month", "‹")
                    .on_click(cx.listener(|this, _, w, cx| this.prev_month(&PrevMonth, w, cx))),
            )
            .child(nav_button("today", "Today").on_click(cx.listener(|this, _, w, cx| this.today(&Today, w, cx))))
            .child(
                nav_button("next-month", "›")
                    .on_click(cx.listener(|this, _, w, cx| this.next_month(&NextMonth, w, cx))),
            )
    }

    /// Seven days side by side: all-day events on top, the hours below.
    #[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
    fn render_week(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let week = self.state.week();
        let key = |day: &NaiveDate| day.format("%Y-%m-%d").to_string();
        let hours_w = || div().flex_none().w(scaled(HOURS_W));

        let mut heads =
            div().flex().flex_none().h(scaled(30.)).border_b_1().border_color(Theme::border()).child(hours_w());
        let mut strip = div()
            .flex()
            .flex_none()
            .min_h(scaled(24.))
            .border_b_1()
            .border_color(Theme::border())
            .child(hours_w().px_2().pt(px(4.)).text_xs().text_color(Theme::muted()).child("all day"));
        for (ix, day) in week.iter().enumerate() {
            let (day, k) = (*day, key(day));
            let (today, selected) = (day == self.state.today, day == self.state.selected);
            heads = heads.child(
                div()
                    .id(SharedString::from(format!("week-day-{k}")))
                    .debug_selector(move || format!("week-day-{k}"))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .border_l_1()
                    .border_color(Theme::row_border())
                    .text_xs()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(Theme::selected()))
                    .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.select(day);
                        cx.notify();
                    }))
                    .child(div().text_color(Theme::muted()).child(WEEKDAYS[ix]))
                    .child(
                        div()
                            .px(px(5.))
                            .rounded(px(9.))
                            .font_family(Theme::mono_family())
                            .text_color(if today { Theme::bg() } else { Theme::text() })
                            .when(today, |d| d.bg(Theme::accent()))
                            .child(day.day().to_string()),
                    ),
            );
            let mut whole = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .p(px(2.))
                .border_l_1()
                .border_color(Theme::row_border());
            let all_day: Vec<(usize, &DayEvent)> =
                self.state.day(day).iter().enumerate().filter(|(_, e)| e.occurrence.all_day).collect();
            for (index, ev) in all_day.iter().take(EVENTS_PER_CELL) {
                let (index, k) = (*index, key(&day));
                whole = whole.child(
                    div()
                        .id(SharedString::from(format!("week-all-day-{k}-{index}")))
                        .debug_selector(move || format!("week-all-day-{k}-{index}"))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.open_event(day, index, cx)))
                        .child(self.event_chip(ev)),
                );
            }
            if all_day.len() > EVENTS_PER_CELL {
                whole = whole.child(
                    div()
                        .text_xs()
                        .text_color(Theme::muted())
                        .child(format!("+{} more", all_day.len() - EVENTS_PER_CELL)),
                );
            }
            strip = strip.child(whole);
        }

        let mut hours = hours_w().flex().flex_col();
        for hour in 0..24 {
            hours = hours.child(
                div()
                    .h(scaled(HOUR_H))
                    .px_2()
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(format!("{hour:02}:00")),
            );
        }
        let now = chrono::Local::now().time();
        let now_min = chrono::Timelike::hour(&now) * 60 + chrono::Timelike::minute(&now);
        let mut grid = div().flex().child(hours);
        for day in &week {
            let (day, k) = (*day, key(day));
            let selected = day == self.state.selected;
            let mut col = div()
                .debug_selector({
                    let k = k.clone();
                    move || format!("week-col-{k}")
                })
                .relative()
                .flex_1()
                .min_w_0()
                .border_l_1()
                .border_color(Theme::row_border())
                .when(selected, |d| d.bg(Theme::hover()));
            for hour in 0..24u32 {
                let k = k.clone();
                col = col.child(
                    div()
                        .debug_selector(move || format!("week-slot-{k}-{hour:02}"))
                        .h(scaled(HOUR_H))
                        .border_b_1()
                        .border_color(Theme::row_border())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                this.state.select(day);
                                if ev.click_count == 2 {
                                    this.open_new_at(day, hour, cx);
                                }
                                cx.notify();
                            }),
                        ),
                );
            }
            let events = self.state.day(day);
            for b in self.state.blocks(day) {
                let ev = &events[b.index];
                let (index, k) = (b.index, k.clone());
                let color = self.color_of(ev.calendar);
                let o = &ev.occurrence;
                let title = if o.summary.is_empty() { "(no title)".to_string() } else { o.summary.clone() };
                let minutes = |m: u32| scaled(HOUR_H * m as f32 / 60.);
                col = col.child(
                    div()
                        .absolute()
                        .top(minutes(b.start_min))
                        .h(minutes(b.end_min - b.start_min))
                        .left(relative(b.column as f32 / b.columns as f32))
                        .w(relative(1. / b.columns as f32))
                        .p(px(1.))
                        .child(
                            div()
                                .id(SharedString::from(format!("week-event-{k}-{index}")))
                                .debug_selector(move || format!("week-event-{k}-{index}"))
                                .occlude()
                                .size_full()
                                .overflow_hidden()
                                .px(px(4.))
                                .rounded(px(3.))
                                .border_l_2()
                                .border_color(color)
                                .bg(color.opacity(0.28))
                                .text_xs()
                                .when(ev.target.is_some(), |d| d.cursor_pointer())
                                .on_click(cx.listener(move |this, _, _, cx| this.open_event(day, index, cx)))
                                .child(div().truncate().text_color(Theme::bright()).child(title))
                                .child(
                                    div()
                                        .truncate()
                                        .font_family(Theme::mono_family())
                                        .text_color(Theme::muted())
                                        .child(format!("{} – {}", o.start.format("%H:%M"), o.end.format("%H:%M"))),
                                ),
                        ),
                );
            }
            if day == self.state.today {
                // A line across today's column at the time it is now.
                col = col.child(
                    div()
                        .debug_selector(|| "week-now".into())
                        .absolute()
                        .top(scaled(HOUR_H * now_min as f32 / 60.))
                        .left_0()
                        .w_full()
                        .h(px(2.))
                        .bg(Theme::error()),
                );
            }
            grid = grid.child(col);
        }
        let scroller = div()
            .id("week-hours")
            .debug_selector(|| "week-hours".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.week_scroll)
            .child(grid);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(self.render_header(cx))
            .child(heads)
            .child(strip)
            .child(scroller)
    }

    fn render_month(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(cx);

        let numbers = self.week_numbers;
        let weekdays =
            div()
                .flex()
                .flex_none()
                .h(scaled(26.))
                .border_b_1()
                .border_color(Theme::border())
                .when(numbers, |d| d.child(div().flex_none().w(scaled(WEEK_NUMBER_W))))
                .children(WEEKDAYS.iter().map(|d| {
                    div().flex_1().flex().items_center().px_2().text_xs().text_color(Theme::muted()).child(*d)
                }));

        let grid = self.state.grid();
        let mut rows = div().flex().flex_col().flex_1().min_h_0();
        for week in grid.chunks(7) {
            let mut row = div().flex().flex_1().min_h_0().border_b_1().border_color(Theme::row_border());
            if numbers {
                let number = CalendarState::week_number(week[0]);
                let key = week[0].format("%Y-%m-%d").to_string();
                row = row.child(
                    div()
                        .debug_selector(move || format!("week-number-{key}"))
                        .flex_none()
                        .w(scaled(WEEK_NUMBER_W))
                        .pt(px(6.))
                        .flex()
                        .justify_center()
                        .border_r_1()
                        .border_color(Theme::row_border())
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .text_color(Theme::muted())
                        .child(number.to_string()),
                );
            }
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
                this.state.select_shown(day);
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
                    .when(self.calendar_for_new().is_some(), |d| {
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
                .when(ev.target.is_some(), |d| d.cursor_pointer().hover(|s| s.bg(Theme::hover())))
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_today();
        let week = self.state.mode == CalendarMode::Week;
        if week && self.scroll_to_morning {
            let hour = window.rem_size() * (HOUR_H / 16.);
            self.week_scroll.set_offset(point(px(0.), -(hour * FIRST_HOUR_SHOWN)));
            self.scroll_to_morning = false;
        }
        div()
            .id("calendar-view")
            .role(gpui::Role::Pane)
            .aria_label("Calendar")
            .key_context("CalendarView")
            .track_focus(&self.focus)
            // A click outside the task box gives the keys back to the calendar.
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.focus, cx)))
            .on_action(cx.listener(Self::day_left))
            .on_action(cx.listener(Self::day_right))
            .on_action(cx.listener(Self::week_up))
            .on_action(cx.listener(Self::week_down))
            .on_action(cx.listener(Self::prev_month))
            .on_action(cx.listener(Self::next_month))
            .on_action(cx.listener(Self::today))
            .on_action(cx.listener(Self::new_event))
            .on_action(cx.listener(Self::month_mode))
            .on_action(cx.listener(Self::week_mode))
            .flex()
            .flex_1()
            .min_h_0()
            .child(self.render_calendar_list(cx))
            .child(if week {
                self.render_week(cx).into_any_element()
            } else {
                self.render_month(cx).into_any_element()
            })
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
