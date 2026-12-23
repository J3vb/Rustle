//! Problems the user has to hear about: the card in the bottom right corner for mail that
//! was not sent, a rule that did not run or a web calendar that stopped updating, and the
//! question before closing with mail still waiting.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FocusHandle, FontWeight, Hsla, SharedString, Window, div, px};
use rustle_domain::{Calendar, CalendarId, OutboxId, OutboxItem};
use rustle_engine::Event;
use rustle_engine::webcal::{STALE_FAILURES, STALE_SECS};
use rustle_storage::Store;

use super::frame::STATUS_BAR_H;
use super::{MailView, Screen};
use crate::account_form::button;
use crate::icons::{Icon, icon};
use crate::problems;
use crate::theme::{Theme, scaled};

/// How far above the status bar a corner card reaches (its height and its gap), at Normal
/// text size, so the mail's web view can stop above it.
const CARD_ROOM_NORMAL: f32 = 158.;
/// OpenDyslexic uses taller line metrics, so the card needs extra vertical clearance.
const CARD_ROOM_EASY_FONT: f32 = 192.;
/// Those heights count on a line of two rows. A longer one gets a third row and its height,
/// and is cut there: more would push the title under the web view.
const LINE_ROWS: usize = 3;
const ROW_ROOM: f32 = 28.;
/// Bytes, not letters: Chinese or Japanese letters are twice as wide and take three.
const TWO_ROWS_HOLD: usize = 64;
/// The question before closing lists this many mails, then says how many more.
const LISTED: usize = 5;

#[derive(Default)]
pub(super) struct Problems {
    /// Unsent mail whose card was closed. The Outbox button stays marked.
    seen: HashSet<OutboxId>,
    /// Web calendars that stopped updating, with when each last downloaded.
    stale: Vec<(Calendar, i64)>,
    /// Those whose card was closed, until they update again or are removed.
    calendars_seen: HashSet<CalendarId>,
    close_ask: Option<CloseAsk>,
    close_confirmed: bool,
}

impl Problems {
    /// What is wrong when the window opens.
    pub(super) fn new(store: &Store) -> Self {
        let mut problems = Self::default();
        problems.read_calendars(store);
        problems
    }

    fn read_calendars(&mut self, store: &Store) {
        match store.stale_web_calendars(STALE_SECS, STALE_FAILURES) {
            Ok(stale) => {
                self.calendars_seen.retain(|id| stale.iter().any(|(c, _)| c.id == *id));
                for (calendar, _) in &stale {
                    if !self.stale.iter().any(|(c, _)| c.id == calendar.id) {
                        tracing::warn!(calendar = calendar.id.0, "web calendar has stopped updating");
                    }
                }
                self.stale = stale;
            }
            Err(e) => tracing::error!(error = %e, "could not look for web calendars that stopped updating"),
        }
    }
}

/// The question before closing. It has the keyboard while it is open: what is under it (a
/// message being written, a dialog, the contacts) must not get the keys.
struct CloseAsk {
    /// Subject and state of each unsent mail.
    waiting: Vec<(String, String)>,
    /// The close was the restart for an update: "Close anyway" goes on with that.
    restart: bool,
    focus: FocusHandle,
    /// Where the keyboard was, for when Rustle stays open.
    before: Option<FocusHandle>,
}

/// The coloured square with a picture at the start of a card.
pub(crate) fn card_tile(picture: Icon, fill: Hsla) -> Div {
    div().flex().flex_none().items_center().justify_center().size(scaled(36.)).rounded(px(8.)).bg(fill).child(icon(
        picture,
        20.,
        Theme::bg(),
    ))
}

/// The card in the bottom right corner: picture, title, one line and its buttons.
pub(super) fn corner_card(
    id: &'static str,
    title_id: &'static str,
    tile: Div,
    title: &'static str,
    line: String,
    buttons: Div,
) -> AnyElement {
    let card = div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Alert)
        .aria_label(SharedString::from(title))
        .occlude()
        .w(scaled(340.))
        .p_4()
        .flex()
        .flex_col()
        .gap_3()
        .rounded(px(8.))
        .border_1()
        .border_color(Theme::input_border())
        .bg(Theme::hover())
        .shadow_lg()
        .child(
            div().flex().items_start().gap_3().child(tile).child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .debug_selector(move || title_id.into())
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Theme::bright())
                            .child(title),
                    )
                    .child(div().text_sm().text_color(Theme::muted()).line_clamp(LINE_ROWS).child(line)),
            ),
        )
        .child(buttons);
    div().absolute().right(px(16.)).bottom(scaled(STATUS_BAR_H + 12.)).child(card).into_any_element()
}

/// A card that asks before something is lost: picture and title; the caller adds the rest.
pub(super) fn question_card(id: &'static str, title: &'static str, tile: Hsla) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::AlertDialog)
        .aria_label(SharedString::from(title))
        .w(scaled(400.))
        .max_w_full()
        .p_4()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(6.))
        .border_1()
        .border_color(Theme::input_border())
        .bg(Theme::bar())
        .shadow_lg()
        .text_sm()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(card_tile(Icon::Warning, tile))
                .child(div().text_base().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(title)),
        )
}

/// The row of buttons at the bottom of such a card.
pub(super) fn question_buttons() -> Div {
    div().flex().justify_end().gap_2().pt_1()
}

/// Such a card over the dimmed window. It has the keyboard, under its own key context.
pub(super) fn question_overlay(
    id: &'static str,
    context: &'static str,
    focus: &FocusHandle,
    card: gpui::Stateful<Div>,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .track_focus(focus)
        .key_context(context)
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .bg(gpui::hsla(0., 0., 0., 0.55))
        .child(card)
}

impl MailView {
    /// Unsent mail the user has not closed the card for yet.
    fn unsent(&self) -> Vec<&OutboxItem> {
        self.outbox.iter().filter(|i| problems::needs_attention(i) && !self.problems.seen.contains(&i.id)).collect()
    }

    fn unsent_card_shown(&self) -> bool {
        !self.show_outbox && !self.unsent().is_empty()
    }

    /// News about calendars: look again at which web calendars have stopped updating.
    pub(super) fn stale_calendars_see(&mut self, event: &Event, cx: &mut Context<Self>) {
        if matches!(
            event,
            Event::CalendarSynced { .. }
                | Event::CalendarFailed { .. }
                | Event::WebCalendarsChanged { .. }
                | Event::WebCalendarAdded { .. }
                | Event::AccountRemoved { .. }
        ) {
            self.problems.read_calendars(self.state.store());
            cx.notify();
        }
    }

    /// Stopped calendars the user has not closed the card for yet.
    fn stale_unseen(&self) -> Vec<&(Calendar, i64)> {
        self.problems.stale.iter().filter(|(c, _)| !self.problems.calendars_seen.contains(&c.id)).collect()
    }

    fn calendar_card_line(&self) -> Option<String> {
        let stale = self.stale_unseen();
        let (first, ok_at) = stale.first()?;
        Some(problems::calendar_line(stale.len(), &first.name, *ok_at, chrono::Utc::now().timestamp()))
    }

    fn close_calendar_card(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<CalendarId> = self.stale_unseen().iter().map(|(c, _)| c.id).collect();
        self.problems.calendars_seen.extend(ids);
        cx.notify();
    }

    /// Forget closed cards of mail that left the Outbox or is on its way again, so a
    /// later failure of the same mail is told again.
    pub(super) fn prune_problems(&mut self) {
        let outbox = &self.outbox;
        self.problems.seen.retain(|id| outbox.iter().any(|i| i.id == *id && problems::needs_attention(i)));
    }

    /// True when a floating card is drawn in this window. One-mail windows never show one,
    /// and the brief Undo Send bar takes priority so the card cannot block "Undo".
    pub(super) fn corner_card_visible(&self) -> bool {
        !self.reader
            && !self.undo_send_showing()
            && (self.unsent_card_shown()
                || self.state.rule_card().is_some()
                || !self.stale_unseen().is_empty()
                || self.state.update_card().is_some())
    }

    /// Extra vertical room (in logical pixels) needed below `#page-slot` so the native
    /// WebView2 window stops above the floating card without wasting space already
    /// occupied by the Activity pane.
    pub(super) fn corner_card_room(&self) -> f32 {
        if !self.corner_card_visible() {
            return 0.;
        }
        let easy_font = self.settings.font.to_ascii_lowercase().contains("opendyslexic");
        let line = if self.unsent_card_shown() {
            problems::unsent_line(&self.unsent()).len()
        } else if let Some((_, line)) = self.state.rule_card() {
            line.len()
        } else {
            self.calendar_card_line().map_or(0, |line| line.len())
        };
        let third_row = if line > TWO_ROWS_HOLD { ROW_ROOM } else { 0. };
        let normal = if easy_font { CARD_ROOM_EASY_FONT } else { CARD_ROOM_NORMAL };
        let above_status = (normal + third_row) * self.text_scale();
        let below_pane = if self.layout.show_activity { self.layout.activity_h + super::HANDLE } else { 0. };
        (above_status - below_pane).max(0.)
    }

    /// One card at a time: unsent mail, then a rule, a calendar, then the update.
    pub(super) fn render_corner_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.corner_card_visible() {
            return None;
        }
        if !self.unsent_card_shown() {
            return self
                .render_rule_card(cx)
                .or_else(|| self.render_calendar_card(cx))
                .or_else(|| self.render_update_card(cx));
        }
        let line = problems::unsent_line(&self.unsent());
        let buttons = div()
            .flex()
            .justify_end()
            .gap_2()
            .child(button("unsent-later", "Later", false).on_click(cx.listener(|this, _, _, cx| {
                this.close_unsent_card(cx);
            })))
            .child(button("unsent-open", "Open Outbox", true).on_click(cx.listener(|this, _, _, cx| {
                this.close_unsent_card(cx);
                if !this.show_outbox {
                    this.toggle_outbox(cx);
                }
            })));
        let tile = card_tile(Icon::Warning, Theme::error());
        Some(corner_card("unsent-card", "unsent-card-title", tile, "Mail not sent", line, buttons))
    }

    fn render_rule_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (account, line) = self.state.rule_card()?;
        let buttons = div()
            .flex()
            .justify_end()
            .gap_2()
            .child(button("rule-later", "Later", false).on_click(cx.listener(|this, _, _, cx| {
                this.state.close_rule_card();
                cx.notify();
            })))
            .child(button("rule-show", "Show rules", true).on_click(cx.listener(move |this, _, _, cx| {
                this.open_rules(account, None, cx);
                if this.rules_dialog.is_some() {
                    this.state.close_rule_card();
                }
            })));
        let tile = card_tile(Icon::Warning, Theme::accent());
        Some(corner_card("rule-card", "rule-card-title", tile, "Rule did not run", line.to_string(), buttons))
    }

    fn render_calendar_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let line = self.calendar_card_line()?;
        let calendar = self.stale_unseen().first()?.0.id;
        let buttons = div()
            .flex()
            .justify_end()
            .gap_2()
            .child(button("calendar-later", "Later", false).on_click(cx.listener(|this, _, _, cx| {
                this.close_calendar_card(cx);
            })))
            .child(button("calendar-open", "Open calendar", true).on_click(cx.listener(move |this, _, _, cx| {
                this.close_calendar_card(cx);
                this.show_screen(Screen::Calendar, cx);
                this.calendar.update(cx, |c, cx| c.show_in_list(calendar, cx));
            })));
        let tile = card_tile(Icon::Warning, Theme::error());
        Some(corner_card("calendar-card", "calendar-card-title", tile, "Calendar not updated", line, buttons))
    }

    fn close_unsent_card(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<OutboxId> = self.unsent().iter().map(|i| i.id).collect();
        self.problems.seen.extend(ids);
        cx.notify();
    }

    /// Subject and state of each mail that closing now would leave unsent. `None` when the
    /// Outbox cannot be read.
    fn unsent_at_close(&self, cx: &mut Context<Self>) -> Option<Vec<(String, String)>> {
        let items = match self.state.store().outbox_list() {
            Ok(items) => items,
            Err(e) => {
                tracing::error!(error = %e, "could not read the outbox before closing");
                return None;
            }
        };
        let now = chrono::Utc::now().timestamp_millis();
        let mut rows: Vec<(String, String)> = problems::waits_while_closed(&items)
            .into_iter()
            .map(|i| (problems::subject(i), problems::row_state(i, now)))
            .collect();
        // A mail that Send just handed to the engine may not be in the Outbox yet.
        for editor in self.draft_editors(cx) {
            let editor = editor.read(cx);
            let listed = items.iter().any(|i| i.draft.local_draft.is_some_and(|d| Some(d) == editor.draft_id()));
            if editor.busy && !listed {
                rows.push((problems::short_subject(&editor.typed(cx).subject), "waiting".into()));
            }
        }
        Some(rows)
    }

    /// Ask before closing when mail is not out yet. True while the question is open.
    pub(super) fn holds_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.reader || self.problems.close_confirmed {
            return false;
        }
        let Some(waiting) = self.unsent_at_close(cx) else { return false };
        if waiting.is_empty() {
            return false;
        }
        tracing::info!(waiting = waiting.len(), "asked before closing: mail is not out yet");
        let restart = self.installing.restarting;
        match &mut self.problems.close_ask {
            Some(ask) => (ask.waiting, ask.restart) = (waiting, restart),
            None => {
                let focus = cx.focus_handle();
                self.problems.close_ask = Some(CloseAsk { waiting, restart, focus, before: None });
            }
        }
        cx.notify();
        Self::bring_main_forward(cx);
        true
    }

    /// The Outbox changed: the open question never lists mail that has gone out since.
    /// With nothing left it goes away, and Rustle stays open.
    pub(super) fn refresh_close_question(&mut self, cx: &mut Context<Self>) {
        if self.problems.close_ask.is_none() {
            return;
        }
        let Some(waiting) = self.unsent_at_close(cx) else { return };
        if waiting.is_empty() {
            tracing::info!("all mail is out: the question before closing is gone");
            self.answer_close_question(false, cx);
        } else if let Some(ask) = &mut self.problems.close_ask {
            ask.waiting = waiting;
            cx.notify();
        }
    }

    /// The main window comes on screen, also from the tray: something there needs an answer.
    pub(super) fn bring_main_forward(cx: &mut Context<Self>) {
        cx.defer(|cx| {
            for window in cx.windows().into_iter().filter_map(|w| w.downcast::<MailView>()) {
                let _ = window.update(cx, |view, window, _| {
                    if !view.reader {
                        crate::tray::bring_back(window);
                    }
                });
            }
        });
    }

    pub(super) fn close_question_open(&self) -> bool {
        self.problems.close_ask.is_some()
    }

    /// Before a frame is drawn: the question takes the keyboard, also from something that
    /// asked for it meanwhile.
    pub(super) fn focus_close_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ask) = &mut self.problems.close_ask else { return };
        if !ask.focus.is_focused(window) {
            ask.before = window.focused(cx);
            window.focus(&ask.focus, cx);
        }
    }

    /// A close that was called off forgets the answer: the next one asks again.
    pub(super) fn ask_again_before_closing(&mut self) {
        self.problems.close_confirmed = false;
    }

    pub(super) fn answer_close_question(&mut self, close: bool, cx: &mut Context<Self>) {
        let Some(ask) = self.problems.close_ask.take() else { return };
        self.pending_focus = ask.before.or_else(|| Some(self.focus.clone()));
        if close {
            self.problems.close_confirmed = true;
            match self.installing.replaced.clone().filter(|_| ask.restart) {
                Some((exe, version)) => self.restart_into(exe, version, cx),
                None => self.quit_app(cx),
            }
        }
        cx.notify();
    }

    pub(super) fn render_close_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let CloseAsk { waiting, focus, .. } = self.problems.close_ask.as_ref()?;
        let rows = waiting.iter().take(LISTED).map(|(subject, state)| {
            let name = format!("close-row-{subject}-{state}");
            div()
                .debug_selector(move || name)
                .flex()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(px(4.))
                .border_1()
                .border_color(Theme::border())
                .child(div().flex_1().min_w_0().truncate().child(subject.clone()))
                .child(div().flex_none().text_color(Theme::muted()).child(state.clone()))
        });
        let more = waiting.len().saturating_sub(LISTED);
        let card = question_card("close-question", "Not sent while Rustle is closed", Theme::accent())
            .children(rows)
            .when(more > 0, |d| d.child(div().text_color(Theme::muted()).child(format!("and {more} more"))))
            .child(
                question_buttons()
                    .child(
                        button("close-anyway", "Close anyway", false)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_close_question(true, cx))),
                    )
                    .child(
                        button("close-keep", "Keep Rustle open", true)
                            .on_click(cx.listener(|this, _, _, cx| this.answer_close_question(false, cx))),
                    ),
            );
        Some(
            question_overlay("close-question-overlay", "CloseQuestion", focus, card)
                .on_action(cx.listener(|this, _: &super::KeepRustleOpen, _, cx| this.answer_close_question(false, cx)))
                .into_any_element(),
        )
    }
}
