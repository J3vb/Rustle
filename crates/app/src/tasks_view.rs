//! The task list under the calendars: short to-dos with an optional day,
//! kept on this computer only. Type and press Enter to add one; the box ticks
//! it off; the cross removes it.

use chrono::{Duration, NaiveDate};
use gpui::prelude::*;
use gpui::{Context, Entity, Focusable, KeyDownEvent, SharedString, Window, div, px};
use rustle_storage::{Store, Task};
use tracing::{info, warn};

use crate::calendar_view::CalendarView;
use crate::input::TextInput;
use crate::theme::{Theme, scaled};

/// When a new task is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Due {
    #[default]
    NoDay,
    Today,
    Tomorrow,
}

impl Due {
    pub fn day(self, today: NaiveDate) -> Option<NaiveDate> {
        match self {
            Due::NoDay => None,
            Due::Today => Some(today),
            Due::Tomorrow => Some(today + Duration::days(1)),
        }
    }
}

/// "today", "tomorrow", "late: Mon 7 Dec", "Fri 18 Dec". `None` without a day.
pub fn due_text(due: Option<NaiveDate>, today: NaiveDate) -> Option<(String, bool)> {
    let due = due?;
    Some(match (due - today).num_days() {
        0 => ("today".into(), false),
        1 => ("tomorrow".into(), false),
        n if n < 0 => (format!("late: {}", due.format("%a %-d %b")), true),
        _ => (due.format("%a %-d %b").to_string(), false),
    })
}

pub struct TaskList {
    store: Store,
    input: Entity<TextInput>,
    pub due: Due,
    pub items: Vec<Task>,
    pub error: Option<String>,
}

impl TaskList {
    pub fn new(store: Store, cx: &mut Context<CalendarView>) -> Self {
        let input = cx.new(|cx| TextInput::new("New task, then Enter", 1, cx));
        match store.prune_done_tasks() {
            Ok(0) => {}
            Ok(n) => info!(removed = n, "old done tasks removed"),
            Err(e) => warn!(error = %e, "old done tasks not removed"),
        }
        let mut list = Self { store, input, due: Due::default(), items: Vec::new(), error: None };
        list.reload();
        list
    }

    pub fn reload(&mut self) {
        match self.store.tasks() {
            Ok(items) => self.items = items,
            Err(e) => {
                warn!(error = %e, "could not read the tasks");
                self.error = Some(format!("Could not read the tasks: {e}"));
            }
        }
    }

    fn result(&mut self, what: &str, r: rustle_storage::Result<()>) {
        match r {
            Ok(()) => self.error = None,
            Err(e) => {
                warn!(error = %e, "task not {what}");
                self.error = Some(format!("Task not {what}: {e}"));
            }
        }
        self.reload();
    }
}

impl CalendarView {
    pub(crate) fn add_task(&mut self, cx: &mut Context<Self>) {
        let title = rustle_storage::clean_task_title(self.tasks.input.read(cx).text());
        if title.is_empty() {
            return;
        }
        if title.chars().count() > Task::MAX_TITLE {
            self.tasks.error = Some(format!("Shorten the task to {} characters or fewer.", Task::MAX_TITLE));
            cx.notify();
            return;
        }
        let due = self.tasks.due.day(self.state.today);
        let now = chrono::Utc::now().timestamp();
        let r = self.tasks.store.add_task(&title, due, now).map(|_| ());
        if r.is_ok() {
            info!(due = due.is_some(), "task added");
            self.tasks.input.update(cx, |i, cx| i.set_text("", cx));
            self.tasks.due = Due::NoDay;
        }
        self.tasks.result("added", r);
        cx.notify();
    }

    pub(crate) fn toggle_task(&mut self, id: i64, cx: &mut Context<Self>) {
        let done = self.tasks.items.iter().find(|t| t.id == id).is_some_and(|t| t.done_at.is_some());
        let at = (!done).then(|| chrono::Utc::now().timestamp());
        let r = self.tasks.store.set_task_done(id, at);
        if r.is_ok() {
            info!(done = at.is_some(), "task ticked");
        }
        self.tasks.result("changed", r);
        cx.notify();
    }

    pub(crate) fn delete_task(&mut self, id: i64, cx: &mut Context<Self>) {
        let r = self.tasks.store.delete_task(id);
        if r.is_ok() {
            info!("task removed");
        }
        self.tasks.result("removed", r);
        cx.notify();
    }

    fn task_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" => {
                self.add_task(cx);
                cx.stop_propagation();
            }
            "escape" => {
                window.focus(&self.focus_handle(cx), cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    pub(crate) fn render_tasks(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let today = self.state.today;
        let mut col = div()
            .debug_selector(|| "tasks".into())
            .flex()
            .flex_col()
            .gap_1()
            .pt_4()
            .child(div().text_xs().text_color(Theme::muted()).pb_1().child("TASKS"))
            .child(
                div()
                    .debug_selector(|| "task-input".into())
                    .on_key_down(cx.listener(Self::task_key))
                    // Keep the keys in the box: the calendar takes them back on a click elsewhere.
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(self.tasks.input.clone()),
            );
        let mut chips = div().flex().gap(px(4.));
        for (name, label, due) in [
            ("task-due-none", "No day", Due::NoDay),
            ("task-due-today", "Today", Due::Today),
            ("task-due-tomorrow", "Tomorrow", Due::Tomorrow),
        ] {
            let chosen = self.tasks.due == due;
            chips = chips.child(
                div()
                    .id(name)
                    .debug_selector(move || name.to_string())
                    .px_2()
                    .h(scaled(20.))
                    .flex()
                    .items_center()
                    .rounded(px(3.))
                    .border_1()
                    .text_xs()
                    .cursor_pointer()
                    .border_color(if chosen { Theme::accent() } else { Theme::input_border() })
                    .when(chosen, |d| d.bg(Theme::accent_soft()).text_color(Theme::bright()))
                    .when(!chosen, |d| d.text_color(Theme::muted()))
                    .child(label)
                    // The keys stay in the task box: pick a day, then press Enter.
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.tasks.due = due;
                        window.focus(&this.tasks.input.focus_handle(cx), cx);
                        cx.notify();
                    })),
            );
        }
        col = col.child(chips);
        if let Some(e) = &self.tasks.error {
            col = col.child(
                div().debug_selector(|| "task-error".into()).text_xs().text_color(Theme::error()).child(e.clone()),
            );
        }
        for (ix, task) in self.tasks.items.iter().enumerate() {
            let (id, done) = (task.id, task.done_at.is_some());
            let due = if done { None } else { due_text(task.due, today) };
            col = col.child(
                div()
                    .id(("task", ix))
                    .debug_selector(move || format!("task-{ix}"))
                    .flex()
                    .items_start()
                    .gap_2()
                    .py(px(2.))
                    .text_sm()
                    .child(
                        div()
                            .id(("task-done", ix))
                            .debug_selector(move || format!("task-done-{ix}"))
                            .flex_none()
                            .mt(px(3.))
                            .size(scaled(14.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(Theme::input_border())
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            // Not by colour alone: a done task has a check mark and is struck through.
                            .when(done, |d| {
                                d.bg(Theme::accent()).border_color(Theme::accent()).text_color(Theme::bg()).child("✓")
                            })
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                if ev.click_count() <= 1 {
                                    this.toggle_task(id, cx);
                                }
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .when(done, |d| d.line_through().text_color(Theme::muted()))
                                    .child(SharedString::from(task.title.clone())),
                            )
                            .when_some(due, |d, (text, late)| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(if late { Theme::warn() } else { Theme::muted() })
                                        .child(text),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(("task-remove", ix))
                            .debug_selector(move || format!("task-remove-{ix}"))
                            .flex_none()
                            .px_1()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(Theme::muted())
                            .hover(|s| s.text_color(Theme::bright()))
                            .child("✕")
                            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _, cx| {
                                // A double-click must not also hit the task that moves up.
                                if ev.click_count() <= 1 {
                                    this.delete_task(id, cx);
                                }
                            })),
                    ),
            );
        }
        col
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_days_read_plainly() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d);
        assert_eq!(due_text(None, today), None);
        assert_eq!(due_text(day(14), today), Some(("today".into(), false)));
        assert_eq!(due_text(day(15), today), Some(("tomorrow".into(), false)));
        assert_eq!(due_text(day(18), today), Some(("Fri 18 Dec".into(), false)));
        assert_eq!(due_text(day(7), today), Some(("late: Mon 7 Dec".into(), true)));
        assert_eq!(Due::Tomorrow.day(today), day(15));
    }
}
