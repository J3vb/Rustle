//! Snooze in the window: the menu with return times, the Snoozed list, and
//! bringing mail back when its time has come. The times live in `crate::snooze`.

use crate::click::once;
use chrono::NaiveDateTime;
use gpui::prelude::*;
use gpui::{Context, FontWeight, SystemNotification, Window, div, px};
use rustle_domain::{MessageId, NewMail};
use rustle_engine::{Command, FlagChange};

use super::{MailView, OpenSnoozeMenu, Screen, Status, format_date, hint_button};
use crate::icons::Icon;
use crate::snooze::{choices, from_unix, to_unix, when};
use crate::theme::{Theme, scaled};

/// A newer return replaces the previous notice, but its clicks get their own tag.
const BACK_PREFIX: &str = "snooze-back:";

impl MailView {
    /// The time snooze goes by: the computer's clock, or the one a test set.
    fn snooze_now(&self) -> NaiveDateTime {
        self.fixed_now.unwrap_or_else(|| chrono::Local::now().naive_local())
    }

    /// The Snooze button and the B key: show the return times, or hide them.
    pub(super) fn open_snooze_menu(&mut self, _: &OpenSnoozeMenu, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.selection_len() > 0 {
            self.menu_targets = self.state.selection();
            self.snooze_menu = !self.snooze_menu;
            self.move_menu = false;
            if self.snooze_menu {
                self.scroll_to_picker();
            }
            cx.notify();
        }
    }

    /// Hide the selected mail until `at` (local time).
    pub fn snooze_until(&mut self, at: NaiveDateTime, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.snooze_menu) || !self.picker_still_applies(cx) {
            return;
        }
        if self.state.snooze_selected(to_unix(at)) > 0 {
            self.refresh_snoozed();
            self.after_selection(self.state.selected_message, cx);
        }
        cx.notify();
    }

    pub(super) fn refresh_snoozed(&mut self) {
        self.snoozed = self.state.store().snoozed().unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not read the snoozed mail");
            Vec::new()
        });
        if self.snoozed.is_empty() {
            self.show_snoozed = false;
        }
    }

    /// Bring back what is due: unread again, in its folder, with a notice.
    pub(super) fn wake_snoozed(&mut self, cx: &mut Context<Self>) {
        let now = to_unix(self.snooze_now());
        let due = match self.state.store().take_due_snoozes(now) {
            Ok(due) => due,
            Err(e) => {
                tracing::error!(error = %e, "could not look at the snoozed mail");
                return;
            }
        };
        if due.is_empty() {
            return;
        }
        tracing::info!(count = due.len(), "snoozed mail is back");
        self.bring_back(due, true, cx);
    }

    /// The "Back now" button of one snoozed mail.
    fn unsnooze(&mut self, id: MessageId, cx: &mut Context<Self>) {
        let Some((mail, until)) = self.snoozed.iter().find(|(mail, _)| mail.id == id) else { return };
        match self.state.store().unsnooze_row(mail, *until) {
            Ok(Some(current)) => {
                tracing::info!("snooze ended by hand");
                self.bring_back(vec![current], false, cx);
                return;
            }
            Ok(None) => {
                self.state.status = Status::Error("The snoozed mail changed. Check the refreshed list.".into());
            }
            Err(e) => {
                tracing::error!(error = %e, "could not end the snooze");
                self.state.status = Status::Error(format!("Could not bring the mail back: {e}"));
            }
        }
        self.refresh_snoozed();
        cx.notify();
    }

    fn bring_back(&mut self, ids: Vec<MessageId>, notice: bool, cx: &mut Context<Self>) {
        // A sync may have reassigned the row id, or another window snoozed this message.
        let back: Vec<_> = ids.iter().filter_map(|id| self.state.store().message_summary(*id).ok().flatten()).collect();
        self.send_all(vec![Command::SetFlagsMany {
            messages: ids,
            change: FlagChange { seen: Some(false), flagged: None, answered: None, tag: None },
        }]);
        self.state.reload();
        self.refresh_snoozed();
        if notice
            && self.settings.notify_new_mail
            && let Some(first) = back.first()
        {
            let from =
                first.from.as_ref().map(|a| a.name.clone().unwrap_or_else(|| a.email.clone())).unwrap_or_default();
            let subject =
                if first.subject.trim().is_empty() { "(no subject)".to_string() } else { first.subject.clone() };
            let body = back_body(self.hide_notice_details(), &from, &subject, back.len());
            if let Some(old) = self.noticed.keys().find(|tag| tag.starts_with(BACK_PREFIX)).cloned() {
                self.noticed.remove(&old);
                cx.dismiss_system_notification(&old).detach();
            }
            let tag = format!("{BACK_PREFIX}{}", self.next_notice_serial());
            self.noticed.insert(tag.clone(), NewMail { message: first.id, folder: first.folder_id, from, subject });
            cx.show_system_notification(SystemNotification {
                tag: tag.into(),
                title: "Snoozed mail is back".into(),
                body,
                actions: Vec::new(),
            });
        }
        cx.notify();
    }

    /// The Snoozed button at the top: show or hide the list.
    pub(super) fn toggle_snoozed(&mut self, cx: &mut Context<Self>) {
        self.refresh_snoozed();
        self.close_pickers();
        self.show_snoozed = !self.show_snoozed && !self.snoozed.is_empty();
        self.show_drafts = false;
        self.show_outbox = false;
        self.show_screen(Screen::Mail, cx);
    }

    pub(super) fn render_snooze_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.snooze_now();
        let mut menu = div()
            .id("snooze-menu")
            .debug_selector(|| "snooze-menu".into())
            .flex()
            .flex_col()
            .min_w(scaled(240.))
            .p_1()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .text_sm()
            .child(div().px_2().py_1().text_xs().text_color(Theme::muted()).child("Hide until…"));
        for (ix, c) in choices(now).into_iter().enumerate() {
            let at = c.at;
            menu = menu.child(
                div()
                    .id(("snooze-choice", ix))
                    .debug_selector(move || format!("snooze-choice-{ix}"))
                    .flex()
                    .justify_between()
                    .gap_4()
                    .px_2()
                    .py_1()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .on_click(cx.listener(move |this, _, _, cx| this.snooze_until(at, cx)))
                    .child(div().text_color(Theme::bright()).child(c.label))
                    .child(
                        div()
                            .font_family(Theme::mono_family())
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(when(at, now)),
                    ),
            );
        }
        menu
    }

    pub(super) fn snoozed_button(&self, words: bool, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        if self.snoozed.is_empty() {
            return None;
        }
        let (count, open) = (self.snoozed.len(), self.show_snoozed);
        let font = self.font_family();
        Some(
            super::top_bar::bar_pill("snoozed-button", Icon::Clock, "Snoozed", count, open, words, font)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_snoozed(cx))),
        )
    }

    /// The list of snoozed mail, soonest back first.
    pub(super) fn render_snoozed(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.snooze_now();
        let mut pane = div()
            .id("snoozed")
            .debug_selector(|| "snoozed".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(20.))
            .py(px(14.))
            .gap_1()
            .text_sm()
            .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child("Snoozed"))
            .child(div().pb_2().text_xs().text_color(Theme::muted()).child(
                "Mail you hid for now. It comes back in its folder as unread at the time shown. Only Rustle on this PC hides it.",
            ));
        for (ix, (m, until)) in self.snoozed.iter().enumerate() {
            let id = m.id;
            let subject = if m.subject.trim().is_empty() { "(no subject)".to_string() } else { m.subject.clone() };
            let from = m.from.as_ref().map(|a| a.name.clone().unwrap_or_else(|| a.email.clone())).unwrap_or_default();
            pane = pane.child(
                div()
                    .debug_selector(move || format!("snoozed-{ix}"))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_3()
                    .h(scaled(46.))
                    .px_2()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(Theme::border())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_color(Theme::bright()).child(subject))
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(Theme::muted())
                                    .child(format!("{from} · {}", format_date(m.date))),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(Theme::mono_family())
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(when(from_unix(*until), now)),
                    )
                    .child(
                        hint_button(("snoozed-back", ix), "Back now", "")
                            .debug_selector(move || format!("snoozed-back-{ix}"))
                            .on_click(once(cx.listener(move |this, _, _, cx| this.unsnooze(id, cx)))),
                    ),
            );
        }
        pane
    }
}

fn back_body(hide: bool, from: &str, subject: &str, count: usize) -> gpui::SharedString {
    crate::notify::body_text(match (hide, count) {
        (true, 1) => "1 message".to_string(),
        (true, n) => format!("{n} messages"),
        (false, 1) => format!("{from}: {subject}"),
        (false, n) => format!("{from}: {subject}\nand {} more", n - 1),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_back_notice_goes_through_the_markup_guard() {
        let body = super::back_body(false, "Eve", "<a href=x>pay</a>", 1);
        assert_eq!(body, crate::notify::body_text("Eve: <a href=x>pay</a>".into()));
        #[cfg(target_os = "linux")]
        assert!(!body.contains('<'));
    }
}
