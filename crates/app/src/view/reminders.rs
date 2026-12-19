//! Calendar reminders in the window: the bar under the title bar and the
//! system's notice. The rules live in `crate::reminders`.

use chrono::NaiveDateTime;
use gpui::prelude::*;
use gpui::{Context, FontWeight, Window, div, px};
use rustle_engine::Event;

use super::{MailView, Screen};
use crate::reminders::{ACTION_DISMISS, ACTION_SNOOZE, KEEP_DONE_DAYS, Reminders, SNOOZE_MINUTES, TAG_PREFIX, find};
use crate::theme::{Theme, scaled};

/// Lines the bar shows before "and N more".
const MAX_LINES: usize = 3;
/// The calendar is read again after this many checks (every ten minutes), so
/// events further away than the last look come into view.
const CHECKS_PER_PLAN: u32 = 30;

impl MailView {
    /// Dismissals and snoozes from earlier runs. Called once at startup.
    pub(super) fn stored_reminders(store: &rustle_storage::Store) -> Reminders {
        let now = chrono::Utc::now().timestamp();
        if let Err(e) = store.reminders_forget_before(now - KEEP_DONE_DAYS * 86_400) {
            tracing::warn!(error = %e, "could not tidy the dismissed reminders");
        }
        let mut reminders = Reminders::with_done(store.reminders_done().unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the dismissed reminders");
            Default::default()
        }));
        match store.reminder_snoozes() {
            Ok(deadlines) => reminders.restore_snoozes(deadlines),
            Err(e) => tracing::warn!(error = %e, "could not read snoozed reminders"),
        }
        reminders
    }

    fn reminder_instant(&self, cx: &gpui::App) -> chrono::DateTime<chrono::Utc> {
        self.fixed_now.and_then(|t| self.calendar.read(cx).state.zone().to_utc(t)).unwrap_or_else(chrono::Utc::now)
    }

    /// The time reminders go by: the computer's clock, in the calendar's zone.
    pub(super) fn reminder_time(&self, cx: &gpui::App) -> NaiveDateTime {
        self.fixed_now.unwrap_or_else(|| crate::event_draft::now_in(&self.calendar.read(cx).state.zone()))
    }

    /// Read the calendar again off the UI thread and work out what reminds when.
    pub fn plan_reminders(&mut self, cx: &mut Context<Self>) {
        self.reminder_plan_gen = self.reminder_plan_gen.wrapping_add(1);
        let generation = self.reminder_plan_gen;
        let now = self.reminder_time(cx);
        let zone = self.calendar.read(cx).state.zone();
        let store = self.state.store().clone();
        let work = cx.background_spawn(async move { find(&store, &zone, now) });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |view, cx| {
                if view.reminder_plan_gen != generation || view.store_if_unlocked(cx).is_none() {
                    return;
                }
                let previous: Vec<_> = view.reminders.showing.iter().map(|r| r.tag()).collect();
                view.reminders.plan(found);
                for tag in previous {
                    if view.reminders.by_tag(&tag).is_none() {
                        cx.dismiss_system_notification(&tag).detach();
                        cx.notify();
                    }
                }
                tracing::debug!(next = ?view.reminders.next(now), "reminders planned");
                view.check_reminders(cx);
            });
        })
        .detach();
    }

    /// Show what became due: a line in the bar and a notice from the system.
    pub fn check_reminders(&mut self, cx: &mut Context<Self>) {
        // Today's agenda changes at midnight and as events end, independently of notices.
        if self.settings.show_agenda && self.screen == Screen::Mail {
            cx.notify();
        }
        if !self.settings.calendar_reminders {
            return;
        }
        let instant = self.reminder_instant(cx);
        let zone = self.calendar.read(cx).state.zone();
        let now = zone.show(instant);
        let displayed = !self.reminders.showing.is_empty();
        let fresh = self.reminders.tick_at(now, Some(instant));
        if !fresh.is_empty() {
            tracing::info!(count = fresh.len(), "calendar reminder shown");
        }
        let private = !fresh.is_empty() && self.hide_notice_details();
        for r in &fresh {
            cx.show_system_notification(r.notice(&zone, instant, private));
        }
        // Redraw when the last line goes away, or "in 15 minutes" becomes "in 14 minutes".
        if displayed || !self.reminders.showing.is_empty() {
            cx.notify();
        }
    }

    /// One beat of the clock (every 20 seconds).
    pub(super) fn reminder_beat(&mut self, cx: &mut Context<Self>) {
        if self.reminder_checks.is_multiple_of(CHECKS_PER_PLAN) {
            self.plan_reminders(cx);
        }
        self.reminder_checks = self.reminder_checks.wrapping_add(1);
        self.check_reminders(cx);
        // Keeps the "now" line of the week view moving.
        if self.screen == Screen::Calendar {
            self.calendar.update(cx, |_, cx| cx.notify());
        }
    }

    /// The calendar changed: plan again right away.
    pub(super) fn reminders_see(&mut self, event: &Event, cx: &mut Context<Self>) {
        let changed = match event {
            Event::CalendarSynced { changed, .. } => *changed,
            Event::EventSaved { .. }
            | Event::WebCalendarAdded { .. }
            | Event::WebCalendarsChanged { .. }
            | Event::InviteAnswerWritten { .. }
            | Event::CalendarFailed { .. }
            | Event::AccountRemoved { .. } => true,
            _ => false,
        };
        if changed {
            self.plan_reminders(cx);
            self.check_reminders(cx);
        }
    }

    fn reminder_snooze(&mut self, event: &str, cx: &mut Context<Self>) {
        let now = self.reminder_instant(cx);
        if let Some(r) = self.reminders.showing.iter().find(|r| r.event == event) {
            let until = now + chrono::Duration::minutes(SNOOZE_MINUTES);
            if let Err(e) = self.state.store().snooze_reminder(event, until.timestamp()) {
                tracing::error!(error = %e, "could not save the snoozed reminder");
            }
            cx.dismiss_system_notification(&r.tag()).detach();
        }
        self.reminders.snooze(event, now.naive_utc());
        cx.notify();
    }

    fn reminder_remember(&mut self, keys: Vec<String>) {
        if let Err(e) = self.state.store().reminders_mark_done(&keys, chrono::Utc::now().timestamp()) {
            tracing::error!(error = %e, "could not save that the reminder was dismissed");
        }
    }

    fn reminder_dismiss(&mut self, event: &str, cx: &mut Context<Self>) {
        if let Some(r) = self.reminders.showing.iter().find(|r| r.event == event) {
            cx.dismiss_system_notification(&r.tag()).detach();
        }
        let keys = self.reminders.dismiss(event);
        self.reminder_remember(keys);
        cx.notify();
    }

    fn reminder_dismiss_all(&mut self, cx: &mut Context<Self>) {
        for r in &self.reminders.showing {
            cx.dismiss_system_notification(&r.tag()).detach();
        }
        let keys = self.reminders.dismiss_all();
        self.reminder_remember(keys);
        cx.notify();
    }

    /// Show the event's day in the calendar. The reminder stays until dismissed.
    fn reminder_open(&mut self, event: &str, cx: &mut Context<Self>) {
        let Some(day) = self.reminders.showing.iter().find(|r| r.event == event).map(|r| r.start.date()) else {
            return;
        };
        self.show_screen(Screen::Calendar, cx);
        self.calendar.update(cx, |c, cx| {
            c.state.select(day);
            cx.notify();
        });
    }

    /// A click on a reminder's notice, or on one of its buttons. `false` if the tag is not a reminder's.
    pub(super) fn reminder_notice_clicked(&mut self, tag: &str, action: Option<&str>, cx: &mut Context<Self>) -> bool {
        if !tag.starts_with(TAG_PREFIX) {
            return false;
        }
        let Some(event) = self.reminders.by_tag(tag).map(|r| r.event.clone()) else { return true };
        match action {
            Some(ACTION_SNOOZE) => self.reminder_snooze(&event, cx),
            Some(ACTION_DISMISS) => self.reminder_dismiss(&event, cx),
            _ => self.reminder_open(&event, cx),
        }
        true
    }

    /// The bar with due reminders, under the title bar. `None` when there are none.
    pub(super) fn render_reminders(&self, _: &mut Window, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.settings.calendar_reminders || self.reminders.showing.is_empty() {
            return None;
        }
        let instant = self.reminder_instant(cx);
        let zone = self.calendar.read(cx).state.zone();
        let link = |name: String, label: String| {
            div()
                .id(gpui::SharedString::from(name.clone()))
                .debug_selector(move || name.clone())
                .flex_none()
                .px_2()
                .text_xs()
                .cursor_pointer()
                .text_color(Theme::muted())
                .hover(|s| s.text_color(Theme::bright()))
                .child(label)
        };
        let showing = &self.reminders.showing;
        let mut bar = div()
            .debug_selector(|| "reminder-bar".into())
            .flex()
            .flex_col()
            .flex_none()
            .border_b_1()
            .border_color(Theme::border())
            .bg(Theme::selected())
            .text_sm();
        // The newest on top.
        for (ix, r) in showing.iter().rev().take(MAX_LINES).enumerate() {
            let event = r.event.clone();
            let (open, snooze, dismiss) = (event.clone(), event.clone(), event);
            let mut text = r.when_text(&zone, instant);
            if !r.location.trim().is_empty() {
                text = format!("{text} · {}", r.location.trim());
            }
            bar = bar.child(
                div()
                    .debug_selector(move || format!("reminder-{ix}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(scaled(30.))
                    .px(px(12.))
                    .child(div().flex_none().child("🔔"))
                    .child(
                        div()
                            .flex_none()
                            .max_w(scaled(360.))
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Theme::bright())
                            .child(r.shown_title().to_string()),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_color(Theme::text()).child(text))
                    .child(
                        link(format!("reminder-open-{ix}"), "Show in calendar".into())
                            .on_click(cx.listener(move |this, _, _, cx| this.reminder_open(&open, cx))),
                    )
                    .child(
                        link(format!("reminder-snooze-{ix}"), format!("Snooze {SNOOZE_MINUTES} min"))
                            .on_click(cx.listener(move |this, _, _, cx| this.reminder_snooze(&snooze, cx))),
                    )
                    .child(
                        link(format!("reminder-dismiss-{ix}"), "Dismiss".into())
                            .on_click(cx.listener(move |this, _, _, cx| this.reminder_dismiss(&dismiss, cx))),
                    ),
            );
        }
        if showing.len() > 1 {
            let more = showing.len().saturating_sub(MAX_LINES);
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .min_h(scaled(24.))
                    .px(px(12.))
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(div().debug_selector(|| "reminder-more".into()).flex_1().child(if more > 0 {
                        format!("and {more} more")
                    } else {
                        String::new()
                    }))
                    .child(
                        link("reminder-dismiss-all".into(), "Dismiss all".into())
                            .on_click(cx.listener(|this, _, _, cx| this.reminder_dismiss_all(cx))),
                    ),
            );
        }
        Some(bar)
    }
}
