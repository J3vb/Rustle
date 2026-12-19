//! Where the main window was and how big it was, so it opens there again.
//!
//! Saved in `layout.json`. A place that no longer fits a screen (a monitor was
//! unplugged, the resolution went down) is not used: the window then opens in
//! the middle of the main screen.

use gpui::{Bounds, Pixels, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

pub const MIN_W: f32 = 640.0;
pub const MIN_H: f32 = 420.0;
/// This much of the window's top edge must be on a screen, so it can be dragged.
const GRIP_W: f32 = 120.0;
const GRIP_H: f32 = 32.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub maximized: bool,
}

impl WindowPlace {
    /// Full screen is kept as maximized: opening in full screen surprises people.
    pub fn from_bounds(bounds: WindowBounds) -> Option<Self> {
        let (b, maximized) = match bounds {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        let place = Self {
            x: f32::from(b.origin.x),
            y: f32::from(b.origin.y),
            w: f32::from(b.size.width),
            h: f32::from(b.size.height),
            maximized,
        };
        place.is_sane().then_some(place)
    }

    fn is_sane(&self) -> bool {
        [self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite()) && self.w >= 1.0 && self.h >= 1.0
    }

    /// The screen to open on (its place in `screens`) and the bounds to open with, or
    /// `None` when the place is off every screen. The screen must be passed on to the
    /// window: GPUI on Windows puts a window without one on the main screen.
    pub fn to_bounds(self, screens: &[Bounds<Pixels>]) -> Option<(usize, WindowBounds)> {
        if !self.is_sane() {
            return None;
        }
        let (ix, screen) = screens.iter().enumerate().find(|(_, s)| self.grip_on(s))?;
        let (sx, sy) = (f32::from(screen.origin.x), f32::from(screen.origin.y));
        let (sw, sh) = (f32::from(screen.size.width), f32::from(screen.size.height));
        let max_w = sw.max(MIN_W);
        let max_h = sh.max(MIN_H);
        let w = self.w.clamp(MIN_W, max_w);
        let h = self.h.clamp(MIN_H, max_h);
        // After shrinking width to fit a smaller monitor, shift origin back so at least
        // `GRIP_W` of the title bar still sits on `screen` instead of landing 100% off-screen.
        let grip = GRIP_W.min(w).min(sw);
        let min_x = sx + grip - w;
        let max_x = (sx + sw - grip).max(min_x);
        let x = self.x.clamp(min_x, max_x);
        let max_y = (sy + sh - GRIP_H).max(sy);
        let y = self.y.clamp(sy, max_y);
        let b = Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) };
        Some((ix, if self.maximized { WindowBounds::Maximized(b) } else { WindowBounds::Windowed(b) }))
    }

    /// Windows parks a minimized window at -32000, -32000 (screen pixels, frame corner); that
    /// is not a place to remember. GPUI reports the client corner in logical pixels, so at 150 %
    /// it reads about -21333. No real screen sits beyond -7000; at 400 % the spot reads about -7998.
    pub fn is_minimized_spot(bounds: Bounds<Pixels>) -> bool {
        f32::from(bounds.origin.x) <= -7000.0 && f32::from(bounds.origin.y) <= -7000.0
    }

    fn grip_on(&self, s: &Bounds<Pixels>) -> bool {
        let (sx, sy) = (f32::from(s.origin.x), f32::from(s.origin.y));
        let (sw, sh) = (f32::from(s.size.width), f32::from(s.size.height));
        let left = self.x.max(sx);
        let right = (self.x + self.w).min(sx + sw);
        let top_ok = self.y >= sy && self.y + GRIP_H <= sy + sh;
        top_ok && right - left >= GRIP_W.min(self.w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds { origin: point(px(x), px(y)), size: size(px(w), px(h)) }
    }

    fn place(x: f32, y: f32, w: f32, h: f32) -> WindowPlace {
        WindowPlace { x, y, w, h, maximized: false }
    }

    #[test]
    fn a_window_on_the_screen_opens_where_it_was() {
        let p = place(100.0, 80.0, 1200.0, 760.0);
        let (0, WindowBounds::Windowed(b)) = p.to_bounds(&[screen(0.0, 0.0, 1920.0, 1080.0)]).unwrap() else {
            panic!()
        };
        assert_eq!((f32::from(b.origin.x), f32::from(b.origin.y)), (100.0, 80.0));
        assert_eq!((f32::from(b.size.width), f32::from(b.size.height)), (1200.0, 760.0));
    }

    #[test]
    fn maximized_stays_maximized_with_its_normal_size() {
        let p = WindowPlace { maximized: true, ..place(10.0, 10.0, 1000.0, 700.0) };
        let (_, b) = p.to_bounds(&[screen(0.0, 0.0, 1920.0, 1080.0)]).unwrap();
        assert!(matches!(b, WindowBounds::Maximized(_)));
        let again = WindowPlace::from_bounds(b).unwrap();
        assert_eq!(again, p);
    }

    #[test]
    fn full_screen_is_remembered_as_maximized() {
        let b = WindowBounds::Fullscreen(screen(0.0, 0.0, 900.0, 600.0));
        assert!(WindowPlace::from_bounds(b).unwrap().maximized);
    }

    /// A second monitor that is unplugged must not leave the window where nobody can see it.
    #[test]
    fn a_place_on_a_screen_that_is_gone_is_not_used() {
        let on_second = place(2100.0, 100.0, 1000.0, 700.0);
        let both = [screen(0.0, 0.0, 1920.0, 1080.0), screen(1920.0, 0.0, 1920.0, 1080.0)];
        assert_eq!(on_second.to_bounds(&both).unwrap().0, 1, "it opens on the second screen");
        assert!(on_second.to_bounds(&both[..1]).is_none());
        assert!(on_second.to_bounds(&[]).is_none());
    }

    #[test]
    fn the_title_bar_must_be_on_a_screen() {
        let s = [screen(0.0, 0.0, 1920.0, 1080.0)];
        assert!(place(100.0, -200.0, 1000.0, 700.0).to_bounds(&s).is_none(), "title above the screen");
        assert!(place(100.0, 1070.0, 1000.0, 700.0).to_bounds(&s).is_none(), "title below the screen");
        assert!(place(1850.0, 100.0, 1000.0, 700.0).to_bounds(&s).is_none(), "only 70 px on the screen");
        assert!(place(1700.0, 100.0, 1000.0, 700.0).to_bounds(&s).is_some(), "220 px is enough to drag it back");
    }

    #[test]
    fn size_is_kept_between_the_minimum_and_the_screen() {
        let s = [screen(0.0, 0.0, 1366.0, 768.0)];
        let (_, WindowBounds::Windowed(b)) = place(0.0, 0.0, 3000.0, 2000.0).to_bounds(&s).unwrap() else { panic!() };
        assert_eq!((f32::from(b.size.width), f32::from(b.size.height)), (1366.0, 768.0));
        let (_, WindowBounds::Windowed(b)) = place(0.0, 0.0, 50.0, 20.0).to_bounds(&s).unwrap() else { panic!() };
        assert_eq!((f32::from(b.size.width), f32::from(b.size.height)), (MIN_W, MIN_H));
    }

    #[test]
    fn the_minimized_spot_is_known() {
        assert!(WindowPlace::is_minimized_spot(screen(-32000.0, -32000.0, 160.0, 28.0)));
        assert!(WindowPlace::is_minimized_spot(screen(-31992.0, -31969.0, 160.0, 28.0)), "client corner");
        assert!(WindowPlace::is_minimized_spot(screen(-21333.0, -21333.0, 160.0, 28.0)), "150 % scaling");
        assert!(WindowPlace::is_minimized_spot(screen(-7998.0, -7990.0, 160.0, 28.0)), "400 % scaling");
        assert!(!WindowPlace::is_minimized_spot(screen(-1920.0, 0.0, 1000.0, 700.0)), "a screen on the left");
    }

    #[test]
    fn broken_numbers_are_not_used() {
        assert!(place(f32::NAN, 0.0, 800.0, 600.0).to_bounds(&[screen(0.0, 0.0, 1920.0, 1080.0)]).is_none());
        assert!(WindowPlace::from_bounds(WindowBounds::Windowed(screen(0.0, 0.0, 0.0, 0.0))).is_none());
    }

    #[test]
    fn saves_and_reads_back_as_json() {
        let p = WindowPlace { maximized: true, ..place(-1280.0, 40.0, 1100.0, 720.0) };
        let text = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<WindowPlace>(&text).unwrap(), p);
    }

    #[test]
    fn shrinking_wide_window_keeps_titlebar_grip_on_screen() {
        let s = [screen(0.0, 0.0, 1366.0, 768.0)];
        // Saved across monitors: x=-1500, w=2000 -> right edge was at +500 on this screen.
        // After w clamps to 1366, leaving x at -1500 would place right edge at -134 (100% off-screen).
        let (_, WindowBounds::Windowed(b)) = place(-1500.0, 100.0, 2000.0, 700.0).to_bounds(&s).unwrap() else {
            panic!()
        };
        let left = f32::from(b.origin.x);
        let right = left + f32::from(b.size.width);
        assert!(right >= GRIP_W, "clamped window must keep at least {GRIP_W}px on screen, got {left}..{right}");
    }
}
