//! Today's agenda under the folder list: what is on today, so the calendar
//! screen is not needed for a quick look. A click opens that day.

use chrono::NaiveDate;
use gpui::prelude::*;
use gpui::{Context, FontWeight, div, px};
use rustle_calendar::Occurrence;

use super::{MailView, Screen};
use crate::theme::{Theme, scaled};

/// At most this many lines; the rest is "+N more".
const MAX_LINES: usize = 6;

/// "09:30", "All day", "until 11:00" for something that started before today,
/// or "all day" when it also runs past today.
pub(crate) fn time_label(occ: &Occurrence, day: NaiveDate) -> String {
    let past_today = occ.end > day.succ_opt().unwrap_or(day).and_time(chrono::NaiveTime::MIN);
    if occ.all_day || (occ.start.date() < day && past_today) {
        "All day".into()
    } else if occ.start.date() < day {
        format!("until {}", occ.end.format("%H:%M"))
    } else {
        occ.start.format("%H:%M").to_string()
    }
}

impl MailView {
    fn open_agenda_day(&mut self, day: NaiveDate, cx: &mut Context<Self>) {
        self.show_screen(Screen::Calendar, cx);
        self.calendar.update(cx, |c, cx| {
            c.state.select(day);
            cx.notify();
        });
    }

    /// The folder list with today's agenda below it.
    pub(super) fn render_side_column(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .flex_none()
            .h_full()
            .child(div().flex_1().min_h_0().child(self.render_sidebar(cx)))
            .children(self.render_agenda(cx))
    }

    fn render_agenda(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let calendar = self.calendar.read(cx);
        if !calendar.state.has_calendars() || !self.settings.show_agenda {
            return None;
        }
        let now = self.reminder_time(cx);
        let today = now.date();
        let events = calendar.state.agenda(today);
        let mut col = div()
            .debug_selector(|| "agenda".into())
            .flex_none()
            .w(px(self.fitted.0))
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(Theme::border())
            .bg(Theme::sidebar())
            .text_xs()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .id("agenda-title")
                    .debug_selector(|| "agenda-title".into())
                    .flex()
                    .justify_between()
                    .cursor_pointer()
                    .text_color(Theme::muted())
                    .hover(|s| s.text_color(Theme::bright()))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("TODAY"))
                    .child(today.format("%a %-d %b").to_string())
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agenda_day(today, cx))),
            );
        if events.is_empty() {
            col = col.child(
                div().debug_selector(|| "agenda-empty".into()).text_color(Theme::muted()).child("Nothing planned"),
            );
        }
        for (ix, (_, occ)) in events.iter().take(MAX_LINES).enumerate() {
            let over = !occ.all_day && occ.end <= now;
            let title = if occ.summary.trim().is_empty() { "(no title)".to_string() } else { occ.summary.clone() };
            col = col.child(
                div()
                    .id(("agenda-item", ix))
                    .debug_selector(move || format!("agenda-item-{ix}"))
                    .flex()
                    .gap_2()
                    .cursor_pointer()
                    .rounded(px(3.))
                    .hover(|s| s.bg(Theme::hover()))
                    // Done for today: dimmed, not by colour alone (the text says the time).
                    .when(over, |d| d.opacity(0.5))
                    .child(
                        div()
                            .flex_none()
                            .w(scaled(64.))
                            .font_family(Theme::mono_family())
                            .text_color(Theme::muted())
                            .child(time_label(occ, today)),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_color(Theme::text()).child(title))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_agenda_day(today, cx))),
            );
        }
        if events.len() > MAX_LINES {
            col = col.child(
                div()
                    .debug_selector(|| "agenda-more".into())
                    .text_color(Theme::muted())
                    .child(format!("+{} more", events.len() - MAX_LINES)),
            );
        }
        Some(col)
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    fn at(day: u32, h: u32, m: u32) -> chrono::NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, day).unwrap().and_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn times_read_plainly() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap();
        let occ = |start, end, all_day| Occurrence {
            recurrence_id: None,
            uid: "x".into(),
            summary: "x".into(),
            location: String::new(),
            description: String::new(),
            start,
            end,
            all_day,
            reminders: Vec::new(),
            exact_reminder_minutes: None,
            reminder_utc: Vec::new(),
            utc_bounds: None,
        };
        assert_eq!(time_label(&occ(at(14, 9, 30), at(14, 10, 0), false), today), "09:30");
        assert_eq!(time_label(&occ(at(13, 22, 0), at(14, 2, 0), false), today), "until 02:00");
        assert_eq!(time_label(&occ(at(14, 0, 0), at(15, 0, 0), true), today), "All day");
        assert_eq!(time_label(&occ(at(13, 22, 0), at(15, 9, 0), false), today), "All day", "runs through today");
    }
}
