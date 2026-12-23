//! Send later in the compose screen: the row with quick choices, a box for a
//! time of your own, and "Send now" for a message that was set for later.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, Focusable, SharedString, Window, div, px};

use super::ComposeView;
use crate::account_form::button;
use crate::compose_logic::{later_choices, local_time, parse_send_time};
use crate::input::TextInput;
use crate::theme::{Theme, scaled};

const LATER_IDS: [&str; 3] = ["compose-later-0", "compose-later-1", "compose-later-2"];

impl ComposeView {
    /// "Send now" on a message that was set to go out later.
    pub fn send_now(&mut self, cx: &mut Context<Self>) {
        self.send_at(None, cx);
    }

    /// The "Send later" button: show the choices, or hide them again.
    pub fn toggle_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.later.take().is_none() {
            let input = cx.new(|cx| TextInput::new("2026-12-24 08:30, or 14:00", 7, cx).named("Send at"));
            let focus = input.read(cx).focus_handle(cx);
            self.later = Some(input);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// "Schedule": send at the time typed in the box.
    pub fn schedule_typed(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(input) = &self.later else { return };
        let text = input.read(cx).text().to_string();
        match parse_send_time(&text, &chrono::Local::now()) {
            Ok(at) => self.send_at(Some(at.timestamp_millis()), cx),
            Err(e) => self.set_error(e, cx),
        }
    }

    /// The "Send later" row: quick choices and a box for a time of your own.
    pub(super) fn render_later(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let row = || {
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px(px(20.))
                .py(px(8.))
                .border_b_1()
                .border_color(Theme::border())
        };
        let Some(input) = self.later.clone() else {
            // Taken back from the outbox: Send keeps the time it was set for.
            let at = self.scheduled.filter(|at| *at > chrono::Utc::now().timestamp_millis())?;
            return Some(
                row()
                    .debug_selector(|| "compose-scheduled".into())
                    .child(
                        div()
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(SharedString::from(format!("Set to go out {}", local_time(at)))),
                    )
                    .child(
                        button("compose-send-now", "Send now", false)
                            .debug_selector(|| "compose-send-now".into())
                            .on_click(once(cx.listener(|t, _, _, cx| t.send_now(cx)))),
                    ),
            );
        };
        let mut row = row()
            .debug_selector(|| "compose-later-row".into())
            .child(div().text_xs().text_color(Theme::muted()).child("Send at"));
        for (id, (label, at)) in LATER_IDS.into_iter().zip(later_choices(&chrono::Local::now())) {
            let ms = at.timestamp_millis();
            row = row.child(
                button(id, label, false)
                    .debug_selector(move || id.into())
                    .on_click(once(cx.listener(move |t, _, _, cx| t.send_at(Some(ms), cx)))),
            );
        }
        Some(
            row.child(div().w(scaled(200.)).child(input)).child(
                button("compose-later-go", "Schedule", true)
                    .debug_selector(|| "compose-later-go".into())
                    .on_click(once(cx.listener(|t, _, _, cx| t.schedule_typed(cx)))),
            ),
        )
    }
}
