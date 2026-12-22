//! Zoom in the open mail: Ctrl and + / - / 0, or Ctrl and the mouse wheel over the
//! text. Only the mail grows, not the rest of the window, and the zoom stays for
//! the next mail until Rustle closes. A big PDF page counts its own zoom the same
//! way (see `pdf_big`).

use gpui::{Context, ScrollDelta, ScrollEvent, Window, px};

use super::*;

/// One step of Ctrl and + or -.
const STEP: f32 = 0.1;
pub(super) const MIN: f32 = 0.5;
pub(super) const MAX: f32 = 3.0;
/// Pixels of smooth (touchpad) scrolling that make one step.
const WHEEL_PX_PER_STEP: f32 = 60.;

/// How big the open mail (on top of the text size setting) or a big PDF page is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zoom {
    factor: f32,
    /// Small touchpad movements not yet turned into a step.
    wheel: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Self { factor: 1.0, wheel: 0. }
    }
}

impl Zoom {
    pub fn factor(&self) -> f32 {
        self.factor
    }

    /// One step bigger (`up`) or smaller. False when already at the end.
    pub fn step(&mut self, up: bool) -> bool {
        let next = if up { self.factor + STEP } else { self.factor - STEP };
        self.set((next * 10.).round() / 10.)
    }

    pub fn reset(&mut self) -> bool {
        self.wheel = 0.;
        self.set(1.0)
    }

    /// Ctrl and the wheel: a mouse wheel notch is one step, a touchpad needs a
    /// longer swipe or pinch. Up (away from you) makes it bigger.
    pub fn wheel(&mut self, delta: ScrollDelta) -> bool {
        match delta {
            // A notch is a line or more. Windows sends a touchpad pinch as many
            // small parts of a line.
            ScrollDelta::Lines(lines) if lines.y.abs() >= 1. => {
                self.wheel = 0.;
                self.step(lines.y > 0.)
            }
            ScrollDelta::Lines(lines) => self.collect(lines.y, 1.),
            ScrollDelta::Pixels(pixels) => self.collect(f32::from(pixels.y), WHEEL_PX_PER_STEP),
        }
    }

    /// Add up small movements until they are worth a step.
    fn collect(&mut self, y: f32, per_step: f32) -> bool {
        if self.wheel != 0. && self.wheel.signum() != y.signum() {
            self.wheel = 0.;
        }
        self.wheel += y;
        let mut changed = false;
        while self.wheel.abs() >= per_step {
            let up = self.wheel > 0.;
            self.wheel -= per_step.copysign(self.wheel);
            changed |= self.step(up);
        }
        changed
    }

    fn set(&mut self, factor: f32) -> bool {
        let factor = factor.clamp(MIN, MAX);
        if (factor - self.factor).abs() < 0.001 {
            return false;
        }
        self.factor = factor;
        true
    }

    pub fn percent(&self) -> u32 {
        (self.factor * 100.).round() as u32
    }
}

impl MailView {
    pub(super) fn zoom_in(&mut self, _: &ZoomIn, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.zoom.step(true);
        self.zoom_changed(changed, cx);
    }

    pub(super) fn zoom_out(&mut self, _: &ZoomOut, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.zoom.step(false);
        self.zoom_changed(changed, cx);
    }

    pub(super) fn zoom_reset(&mut self, _: &ZoomReset, _: &mut Window, cx: &mut Context<Self>) {
        let changed = self.zoom.reset();
        self.zoom_changed(changed, cx);
    }

    /// Ctrl and the wheel over the mail text zooms; the wheel alone scrolls as always.
    pub(super) fn zoom_by_wheel(&mut self, e: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !e.modifiers.control {
            return;
        }
        cx.stop_propagation();
        let changed = self.zoom.wheel(e.delta);
        self.zoom_changed(changed, cx);
    }

    fn zoom_changed(&mut self, changed: bool, cx: &mut Context<Self>) {
        if !changed {
            return;
        }
        let percent = self.zoom.percent();
        tracing::debug!(percent, "mail zoom");
        // The line heights of the open mail were measured at the old size.
        self.line_window.borrow_mut().forget();
        self.state.status = Status::Ok(format!("Mail zoom {percent}%. Ctrl+0 sets it back."));
        cx.notify();
    }
}

/// Font size of mail text, in rems, at this zoom (`text_sm` at 100%).
pub(super) fn mail_text(zoom: f32) -> gpui::Rems {
    gpui::rems(0.875 * zoom)
}

/// Height of an empty line of mail text at this zoom.
pub(super) fn blank_line(zoom: f32) -> gpui::Pixels {
    px(10. * zoom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::point;

    #[test]
    fn steps_stay_between_half_and_three_times() {
        let mut z = Zoom::default();
        assert!(z.step(true));
        assert_eq!(z.percent(), 110);
        assert!(z.step(false) && z.step(false));
        assert_eq!(z.percent(), 90);
        for _ in 0..40 {
            z.step(false);
        }
        assert_eq!(z.factor(), MIN);
        assert!(!z.step(false), "no change at the smallest size");
        for _ in 0..40 {
            z.step(true);
        }
        assert_eq!(z.factor(), MAX);
        assert!(z.reset());
        assert_eq!(z.percent(), 100);
        assert!(!z.reset());
    }

    #[test]
    fn many_steps_do_not_drift() {
        let mut z = Zoom::default();
        for _ in 0..7 {
            z.step(true);
        }
        for _ in 0..7 {
            z.step(false);
        }
        assert_eq!(z.factor(), 1.0);
    }

    /// A pinch on a Windows touchpad arrives as small parts of a line; each part
    /// used to be a whole step, so the zoom jumped to the end at once.
    #[test]
    fn a_touchpad_pinch_does_not_jump_a_step_per_event() {
        let mut z = Zoom::default();
        for _ in 0..3 {
            assert!(!z.wheel(ScrollDelta::Lines(point(0., 0.25))));
        }
        assert!(z.wheel(ScrollDelta::Lines(point(0., 0.25))));
        assert_eq!(z.percent(), 110);
    }

    #[test]
    fn a_wheel_notch_is_one_step_and_a_touchpad_needs_a_longer_swipe() {
        let mut z = Zoom::default();
        assert!(z.wheel(ScrollDelta::Lines(point(0., 1.))));
        assert_eq!(z.percent(), 110);
        assert!(z.wheel(ScrollDelta::Lines(point(0., -3.))));
        assert_eq!(z.percent(), 100);

        assert!(!z.wheel(ScrollDelta::Pixels(point(px(0.), px(25.)))));
        assert!(!z.wheel(ScrollDelta::Pixels(point(px(0.), px(25.)))));
        assert!(z.wheel(ScrollDelta::Pixels(point(px(0.), px(25.)))));
        assert_eq!(z.percent(), 110);
        // Turning around starts counting again.
        assert!(!z.wheel(ScrollDelta::Pixels(point(px(0.), px(-40.)))));
        assert!(z.wheel(ScrollDelta::Pixels(point(px(0.), px(-40.)))));
        assert_eq!(z.percent(), 100);
        assert!(z.wheel(ScrollDelta::Pixels(point(px(0.), px(-130.)))));
        assert_eq!(z.percent(), 80);
    }
}
