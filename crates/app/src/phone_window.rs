//! "Set up your phone": the small window with the QR code that moves accounts to a phone.
//!
//! It only shows what the engine says ([`PhoneStep`]) and passes clicks on. The main window
//! (`view/phone_host.rs`) opens it, talks to the engine and closes it on lock and quit.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, Pixels, Role, SharedString, Task,
    Window, canvas, div, fill, point, px, size,
};
use qrcodegen::{QrCode, QrCodeEcc};
use rustle_domain::AccountId;
use rustle_engine::PhoneStep;

use crate::account_form::button;
use crate::click::once;
use crate::icons::{Icon, icon};
use crate::tab_inside::tab_inside;
use crate::theme::{Theme, scaled};

/// How wide the window is at Normal text size.
pub const WIDTH: f32 = 520.;
/// A window that ended without moving anything closes by itself after this.
pub const LEFT_OPEN: Duration = Duration::from_secs(180);
const QR_SIDE: f32 = 200.;
/// The white edge scanners need, in modules (the small squares of a QR code).
const QUIET: usize = 4;

/// An account in the window: does it go to the phone?
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneAccount {
    pub id: AccountId,
    pub name: SharedString,
    pub email: SharedString,
    /// The name of its colour, so it has the same one on the phone.
    pub colour: &'static str,
    pub chosen: bool,
}

pub enum PhoneWindowEvent {
    /// The digits are the same: send these accounts.
    Confirm { accounts: Vec<(AccountId, String)>, secrets: bool },
    /// Start again with a new QR code.
    NewCode,
    /// It ended and nobody did anything: close the window.
    LeftOpen,
}

enum Stage {
    /// Waiting for the engine's QR code.
    Making,
    Scan {
        qr: QrPicture,
        until: Instant,
    },
    Compare {
        qr: Option<QrPicture>,
        digits: SharedString,
        until: Instant,
    },
    Sending {
        digits: SharedString,
    },
    Moved {
        accounts: usize,
        sign_in: Vec<String>,
    },
    Ended {
        why: SharedString,
        /// No phone came through, so the network may be the reason.
        unreached: bool,
    },
}

pub struct PhoneWindow {
    stage: Stage,
    accounts: Vec<PhoneAccount>,
    /// Passwords and sign-ins go along.
    secrets: bool,
    focus: FocusHandle,
    font: SharedString,
    base_px: f32,
    /// Counts the seconds while something runs out.
    _clock: Option<Task<()>>,
}

impl EventEmitter<PhoneWindowEvent> for PhoneWindow {}

impl Focusable for PhoneWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PhoneWindow {
    pub fn new(accounts: Vec<PhoneAccount>, font: SharedString, base_px: f32, cx: &mut Context<Self>) -> Self {
        Self { stage: Stage::Making, accounts, secrets: true, focus: cx.focus_handle(), font, base_px, _clock: None }
    }

    /// What the engine says about the QR code of this window.
    pub fn sees(&mut self, step: &PhoneStep, cx: &mut Context<Self>) {
        self._clock = None;
        self.stage = match step {
            PhoneStep::Scan { qr, works_for } => match QrPicture::of(qr.expose()) {
                Some(qr) => {
                    self.count_down(cx);
                    Stage::Scan { qr, until: Instant::now() + *works_for }
                }
                None => Stage::Ended { why: "Could not draw the QR code.".into(), unreached: false },
            },
            PhoneStep::Compare { code, works_for } => {
                self.count_down(cx);
                let qr = match std::mem::replace(&mut self.stage, Stage::Making) {
                    Stage::Scan { qr, .. } => Some(qr),
                    _ => None,
                };
                Stage::Compare { qr, digits: code.spaced().into(), until: Instant::now() + *works_for }
            }
            PhoneStep::Moved { accounts, sign_in } => Stage::Moved { accounts: *accounts, sign_in: sign_in.clone() },
            PhoneStep::Ended(why) => {
                Stage::Ended { why: why.to_string().into(), unreached: matches!(self.stage, Stage::Scan { .. }) }
            }
        };
        if matches!(self.stage, Stage::Ended { .. }) {
            self.close_when_left(cx);
        }
        cx.notify();
    }

    fn count_down(&mut self, cx: &mut Context<Self>) {
        self._clock = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    /// The unlock password was asked before this window opened, not before each new code. So a
    /// window that is left open must not stay a way to the passwords.
    fn close_when_left(&mut self, cx: &mut Context<Self>) {
        self._clock = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEFT_OPEN).await;
            let _ = this.update(cx, |_, cx| cx.emit(PhoneWindowEvent::LeftOpen));
        }));
    }

    fn can_confirm(&self) -> bool {
        matches!(self.stage, Stage::Compare { .. }) && self.accounts.iter().any(|a| a.chosen)
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        if !self.can_confirm() {
            return;
        }
        if let Stage::Compare { digits, .. } = &self.stage {
            self.stage = Stage::Sending { digits: digits.clone() };
            self._clock = None;
            let accounts =
                self.accounts.iter().filter(|a| a.chosen).map(|a| (a.id, a.colour.to_string())).collect::<Vec<_>>();
            cx.emit(PhoneWindowEvent::Confirm { accounts, secrets: self.secrets });
            cx.notify();
        }
    }

    fn new_code(&mut self, cx: &mut Context<Self>) {
        self._clock = None;
        self.stage = Stage::Making;
        cx.emit(PhoneWindowEvent::NewCode);
        cx.notify();
    }

    /// The choices count until Confirm.
    fn can_choose(&self) -> bool {
        matches!(self.stage, Stage::Making | Stage::Scan { .. } | Stage::Compare { .. })
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        if self.can_choose()
            && let Some(account) = self.accounts.get_mut(ix)
        {
            account.chosen = !account.chosen;
            cx.notify();
        }
    }

    fn toggle_secrets(&mut self, cx: &mut Context<Self>) {
        if self.can_choose() {
            self.secrets = !self.secrets;
            cx.notify();
        }
    }

    fn title(&self) -> &'static str {
        match self.stage {
            Stage::Making | Stage::Scan { .. } => "Scan with Rustle on your phone",
            Stage::Compare { .. } => "Is this the number on your phone?",
            Stage::Sending { .. } => "Moving your accounts…",
            Stage::Moved { accounts: 0, .. } => "The phone is not set up",
            Stage::Moved { .. } => "Your phone is set up",
            Stage::Ended { .. } => "The phone is not set up",
        }
    }

    fn render_code(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (qr, faded, under) = match &self.stage {
            Stage::Scan { qr, until } => (Some(qr), false, format!("works for {}", left(*until, Instant::now()))),
            Stage::Compare { qr, until, .. } => (qr.as_ref(), true, format!("{} left", left(*until, Instant::now()))),
            _ => (None, true, String::new()),
        };
        let (digits, shown): (SharedString, bool) = match &self.stage {
            Stage::Compare { digits, .. } | Stage::Sending { digits } => (digits.clone(), true),
            _ => ("••• •••".into(), false),
        };
        let help = if shown { "Your phone must show" } else { "After scanning, both screens show" };
        let ready = self.can_confirm();
        let confirm = div()
            .id("phone-confirm")
            .debug_selector(|| "phone-confirm".into())
            .role(Role::Button)
            .aria_label("Confirm: the numbers are the same")
            .flex()
            .items_center()
            .justify_center()
            .h(scaled(36.))
            .rounded(px(6.))
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .child(if matches!(self.stage, Stage::Sending { .. }) { "Sending…" } else { "Confirm" });
        let confirm = if ready {
            confirm
                .tab_index(3)
                .bg(Theme::accent())
                .text_color(Theme::bg())
                .cursor_pointer()
                .border_2()
                .border_color(Theme::accent())
                .focus_visible(|s| s.border_color(Theme::bright()))
                .on_click(once(cx.listener(|t, _, _, cx| t.confirm(cx))))
        } else {
            confirm.bg(Theme::hover()).text_color(Theme::muted())
        };
        div()
            .flex()
            .gap(scaled(28.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("phone-qr")
                            .debug_selector(|| "phone-qr".into())
                            .role(Role::Image)
                            .aria_label("QR code for Rustle on your phone")
                            .size(scaled(QR_SIDE))
                            .rounded(px(8.))
                            // Scanners want dark on white, also in the dark colours.
                            .bg(gpui::white())
                            .when(faded, |d| d.opacity(0.25))
                            .when_some(qr.cloned(), |d, qr| d.child(qr.draw())),
                    )
                    .child(
                        div()
                            .h(scaled(18.))
                            .font_family(Theme::mono_family())
                            .text_xs()
                            .text_color(Theme::muted())
                            .child(under),
                    ),
            )
            .child(div().w(px(1.)).flex_none().bg(Theme::border()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .gap_3()
                    // Always room for two lines, so Confirm stays in its place.
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .min_h(scaled(46.))
                            .text_sm()
                            .text_color(Theme::muted())
                            .child(div().min_w_0().child(help)),
                    )
                    .child(
                        div()
                            .id("phone-digits")
                            .debug_selector(|| "phone-digits".into())
                            .font_family(Theme::mono_family())
                            .text_size(scaled(30.))
                            .line_height(scaled(38.))
                            .whitespace_nowrap()
                            .text_color(if shown { Theme::accent() } else { Theme::muted() })
                            .child(digits),
                    )
                    .child(confirm),
            )
    }

    fn render_accounts(&self, cx: &mut Context<Self>) -> gpui::Div {
        let choose = self.can_choose();
        let chips = self.accounts.iter().enumerate().map(|(ix, account)| {
            let chosen = account.chosen;
            div()
                .id(("phone-account", ix))
                .debug_selector(move || format!("phone-account-{ix}"))
                .role(Role::CheckBox)
                .aria_label(SharedString::from(format!("{}, {}", account.name, account.email)))
                .aria_selected(chosen)
                .flex()
                .items_center()
                .gap_2()
                .max_w_full()
                .h(scaled(30.))
                .px_3()
                .rounded_full()
                .border_1()
                .text_sm()
                .when(chosen, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
                .when(!chosen, |d| d.border_color(Theme::input_border()).text_color(Theme::muted()))
                .child(check_box(chosen))
                .child(div().min_w_0().truncate().child(account.name.clone()))
                .when(choose, |d| {
                    d.tab_index(1)
                        .cursor_pointer()
                        .focus_visible(|s| s.border_color(Theme::bright()))
                        .on_click(cx.listener(move |t, _, _, cx| t.toggle(ix, cx)))
                })
        });
        let (what, change) = if self.secrets {
            ("Passwords and sign-ins included", "Change")
        } else {
            ("Without passwords: you add the accounts on the phone", "Include them")
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().flex().flex_wrap().gap_2().children(chips))
            .when(self.accounts.iter().all(|a| !a.chosen), |d| {
                d.child(
                    div()
                        .debug_selector(|| "phone-no-account".into())
                        .text_sm()
                        .text_color(Theme::error())
                        .child("Pick at least one account."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .text_sm()
                    .text_color(Theme::muted())
                    .child(div().debug_selector(|| "phone-secrets-line".into()).child(what))
                    .when(choose, |d| {
                        d.child(
                            div()
                                .id("phone-secrets")
                                .debug_selector(|| "phone-secrets".into())
                                .role(Role::Button)
                                .aria_label(if self.secrets {
                                    "Leave the passwords and sign-ins out"
                                } else {
                                    "Include the passwords and sign-ins"
                                })
                                .tab_index(2)
                                .cursor_pointer()
                                .text_color(Theme::accent())
                                .hover(|s| s.underline())
                                .focus_visible(|s| s.underline())
                                .on_click(cx.listener(|t, _, _, cx| t.toggle_secrets(cx)))
                                .child(change),
                        )
                    }),
            )
    }

    /// What it came to, once there is nothing left to scan or compare.
    fn render_end(&self) -> Option<gpui::Div> {
        let line = |text: SharedString| div().child(text);
        let body = div().debug_selector(|| "phone-end".into()).flex().flex_col().gap_2().text_sm();
        match &self.stage {
            Stage::Moved { accounts, sign_in } => {
                let (moved, left) = moved_lines(*accounts, sign_in);
                Some(body.child(line(moved.into())).when_some(left, |d, left| d.child(line(left.into()))))
            }
            Stage::Ended { why, unreached } => Some(
                body.child(line(why.clone()))
                    .when(*unreached, |d| d.child(line(FIREWALL.into()).text_color(Theme::muted()))),
            ),
            _ => None,
        }
    }

    fn render_buttons(&self, cx: &mut Context<Self>) -> gpui::Div {
        let close = match self.stage {
            Stage::Moved { .. } => "Done",
            Stage::Ended { .. } | Stage::Sending { .. } => "Close",
            _ => "Cancel",
        };
        let plain = |id: &'static str, text: &'static str, primary: bool| {
            button(id, text, primary)
                .role(Role::Button)
                .aria_label(text)
                .tab_index(4)
                .focus_visible(|s| s.border_1().border_color(Theme::bright()))
        };
        div()
            .flex()
            .gap_2()
            .when(matches!(self.stage, Stage::Ended { .. }), |d| {
                d.child(
                    plain("phone-new-code", "New QR code", true)
                        .on_click(once(cx.listener(|t, _, _, cx| t.new_code(cx)))),
                )
            })
            .child(
                plain("phone-close", close, matches!(self.stage, Stage::Moved { .. }))
                    .on_click(|_, window, _| window.remove_window()),
            )
    }
}

/// What came of the transfer: how many accounts the phone adds, and which it does not.
fn moved_lines(accounts: usize, left: &[String]) -> (String, Option<String>) {
    let moved = match accounts {
        0 => "No accounts moved.".into(),
        1 => "1 account moved.".into(),
        n => format!("{n} accounts moved."),
    };
    let left = (!left.is_empty()).then(|| format!("Not moved. Add on the phone: {}.", left.join(", ")));
    (moved, left)
}

const FIREWALL: &str = "Phone cannot connect? Put both on the same Wi-Fi, and if Windows asks about its firewall, \
                        allow Rustle on private networks.";

fn check_box(on: bool) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(scaled(14.))
        .rounded(px(3.))
        .border_1()
        .border_color(if on { Theme::accent() } else { Theme::muted() })
        .when(on, |d| d.bg(Theme::accent()).child(icon(Icon::Check, 11., Theme::bg())))
}

/// The time left, as `1:54`.
fn left(until: Instant, now: Instant) -> String {
    let secs = until.saturating_duration_since(now).as_secs_f32().ceil() as u64;
    format!("{}:{:02}", secs / 60, secs % 60)
}

impl Render for PhoneWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let base = px(self.base_px);
        if window.rem_size() != base {
            window.set_rem_size(base);
        }
        let end = self.render_end();
        let going = end.is_none();
        let about = match self.stage {
            Stage::Making | Stage::Scan { .. } => Some("Same Wi-Fi as this computer. Nothing goes over the internet."),
            Stage::Compare { .. } => Some("Press Confirm only when both numbers are the same."),
            _ => None,
        };
        div()
            .id("phone-window")
            .debug_selector(|| "phone-window".into())
            .role(Role::Dialog)
            .aria_label("Set up your phone")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|t, ev: &gpui::KeyDownEvent, window, cx| match ev.keystroke.key.as_str() {
                "escape" => window.remove_window(),
                "tab" => tab_inside(&t.focus, !ev.keystroke.modifiers.shift, window, cx),
                _ => {}
            }))
            .size_full()
            .overflow_y_scroll()
            .bg(Theme::bar())
            .font_family(self.font.clone())
            .text_color(Theme::text())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(scaled(20.))
                    .p(scaled(28.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .debug_selector(|| "phone-title".into())
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::bright())
                                    .child(self.title()),
                            )
                            .when_some(about, |d, about| {
                                d.child(div().text_sm().text_color(Theme::muted()).child(about))
                            }),
                    )
                    .when(going, |d| d.child(self.render_code(cx)).child(self.render_accounts(cx)))
                    .children(end)
                    .child(self.render_buttons(cx)),
            )
    }
}

/// A QR code as black bars, ready to draw. It is as secret as its text.
#[derive(Clone)]
struct QrPicture {
    side: usize,
    /// Column, row and length, in modules.
    bars: Vec<(usize, usize, usize)>,
}

impl QrPicture {
    fn of(text: &str) -> Option<Self> {
        let qr = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
        let side = qr.size();
        let mut bars = Vec::new();
        for y in 0..side {
            let mut x = 0;
            while x < side {
                let start = x;
                while x < side && qr.get_module(x, y) {
                    x += 1;
                }
                if x > start {
                    bars.push((start as usize, y as usize, (x - start) as usize));
                }
                x += 1;
            }
        }
        Some(Self { side: side as usize, bars })
    }

    /// In whole pixels of the screen, so no thin lines show between the bars.
    fn draw(self) -> impl IntoElement {
        canvas(
            |_, _, _| (),
            move |bounds: Bounds<Pixels>, _, window, _| {
                let scale = window.scale_factor();
                let (unit, inset) = self.fit(f32::from(bounds.size.width) * scale);
                let left = (f32::from(bounds.origin.x) * scale + inset).round();
                let top = (f32::from(bounds.origin.y) * scale + inset).round();
                let black = Hsla::black();
                for (x, y, wide) in &self.bars {
                    let origin = point(px((left + *x as f32 * unit) / scale), px((top + *y as f32 * unit) / scale));
                    let bar = size(px(*wide as f32 * unit / scale), px(unit / scale));
                    window.paint_quad(fill(Bounds::new(origin, bar), black));
                }
            },
        )
        .size_full()
    }

    /// The size of a module and the white edge, for a square this many pixels wide.
    fn fit(&self, wide: f32) -> (f32, f32) {
        let unit = (wide / (self.side + 2 * QUIET) as f32).floor().max(1.);
        (unit, (wide - unit * self.side as f32) / 2.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_left_counts_down_to_zero() {
        let now = Instant::now();
        assert_eq!(left(now + Duration::from_secs(120), now), "2:00");
        assert_eq!(left(now + Duration::from_millis(113_400), now), "1:54");
        assert_eq!(left(now + Duration::from_secs(9), now), "0:09");
        assert_eq!(left(now, now + Duration::from_secs(5)), "0:00");
    }

    #[test]
    fn the_bars_are_the_qr_code_with_a_white_edge_around_it() {
        let text = format!("RUSTLE1:{}", "A2".repeat(73));
        let qr = QrCode::encode_text(&text, QrCodeEcc::Medium).unwrap();
        let picture = QrPicture::of(&text).unwrap();
        assert_eq!(picture.side, 41, "the longest text still has squares of 4 pixels");
        let mut drawn = vec![false; picture.side * picture.side];
        for (x, y, wide) in &picture.bars {
            for x in *x..x + wide {
                drawn[y * picture.side + x] = true;
            }
        }
        for y in 0..qr.size() {
            for x in 0..qr.size() {
                assert_eq!(drawn[(y * qr.size() + x) as usize], qr.get_module(x, y), "{x},{y}");
            }
        }
        for scale in [1., 1.25, 1.5, 2.] {
            let (unit, edge) = picture.fit(QR_SIDE * scale);
            assert_eq!(unit.fract(), 0.);
            assert!(unit >= 4. && edge >= unit * QUIET as f32, "{unit} {edge}");
        }
    }

    #[test]
    fn the_end_names_the_accounts_still_to_add_on_the_phone() {
        assert_eq!(moved_lines(0, &["Work".into()]).0, "No accounts moved.");
        let (moved, left) = moved_lines(1, &["Work".into(), "Home".into()]);
        assert_eq!(moved, "1 account moved.");
        assert_eq!(left.as_deref(), Some("Not moved. Add on the phone: Work, Home."));
        assert_eq!(moved_lines(2, &[]), ("2 accounts moved.".into(), None));
    }
}
