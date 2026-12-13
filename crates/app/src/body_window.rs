//! Drawing only the lines of a long message that are near the screen.
//!
//! The first frame draws every line and notes how tall each one came out. After
//! that, lines far from the screen are replaced by empty space of the same height,
//! so the scroll range stays the same while far fewer lines are laid out.
//! No GPUI types here: the view feeds in plain numbers.

use rustle_domain::MessageId;
use std::ops::Range;

/// Messages with fewer lines are always drawn whole.
pub const WINDOW_FROM_LINES: usize = 200;

/// One child of the text block.
#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    Line(usize),
    /// Lines left out, drawn as empty space of their measured height.
    Gap {
        lines: Range<usize>,
        height: f32,
    },
}

/// How tall the lines of the open message were when last drawn.
#[derive(Debug, Default)]
pub struct Measured {
    /// The message and the text width (whole pixels) the heights belong to.
    key: Option<(MessageId, i32)>,
    heights: Vec<Option<f32>>,
    /// Top of the text block, measured from the top of everything that scrolls.
    top: f32,
    /// Frames in a row that asked to be drawn again.
    repeats: u8,
}

/// One extra frame puts things right. More in a row would mean something keeps
/// moving; then stop asking, so the window never redraws without end.
const MAX_REPEATS: u8 = 3;

impl Measured {
    /// Forget everything, for example after the text size changed.
    pub fn forget(&mut self) {
        *self = Self::default();
    }

    /// What to draw of the `count` lines of `message` when `visible` is the part to
    /// cover, measured from the top of everything that scrolls. Lines for which
    /// `always` is true are drawn wherever they are (pictures: their height changes).
    pub fn plan(
        &self,
        message: MessageId,
        count: usize,
        visible: Range<f32>,
        always: impl Fn(usize) -> bool,
    ) -> Vec<Piece> {
        let known = self.key.is_some_and(|(m, _)| m == message) && self.heights.len() == count;
        if count < WINDOW_FROM_LINES || !known || self.heights.iter().any(Option::is_none) {
            return (0..count).map(Piece::Line).collect();
        }
        let mut pieces: Vec<Piece> = Vec::new();
        let mut y = self.top;
        for (ix, height) in self.heights.iter().enumerate() {
            let height = height.unwrap_or(0.);
            let on_screen = y + height > visible.start && y < visible.end;
            y += height;
            if on_screen || always(ix) {
                pieces.push(Piece::Line(ix));
                continue;
            }
            match pieces.last_mut() {
                Some(Piece::Gap { lines, height: gap }) => {
                    lines.end = ix + 1;
                    *gap += height;
                }
                _ => pieces.push(Piece::Gap { lines: ix..ix + 1, height }),
            }
        }
        pieces
    }

    /// Note how the last frame came out. `drawn` has one (top, height) per piece, the
    /// top measured like `visible` in [`Self::plan`]; `width` is the width of the
    /// text block and `on_screen` the part of the scrolled content that is really
    /// visible. Returns true when the frame must be drawn again: the heights no
    /// longer fit (other width), or empty space ended up on screen. It stops saying
    /// so after a few frames in a row.
    pub fn record(
        &mut self,
        message: MessageId,
        count: usize,
        pieces: &[Piece],
        drawn: &[(f32, f32)],
        width: f32,
        on_screen: Range<f32>,
    ) -> bool {
        let key = Some((message, width.round() as i32));
        let has_gaps = pieces.iter().any(|p| matches!(p, Piece::Gap { .. }));
        let mut again = false;
        if self.key != key || self.heights.len() != count {
            self.key = key;
            self.heights = vec![None; count];
            // Gaps drawn with the old heights are wrong now.
            again = has_gaps;
        }
        if let Some((top, _)) = drawn.first() {
            self.top = *top;
        }
        for (piece, (top, height)) in pieces.iter().zip(drawn) {
            match piece {
                Piece::Line(ix) => {
                    if let Some(slot) = self.heights.get_mut(*ix) {
                        *slot = Some(*height);
                    }
                }
                Piece::Gap { .. } => again |= top + height > on_screen.start && *top < on_screen.end,
            }
        }
        if !again {
            self.repeats = 0;
            return false;
        }
        self.repeats = self.repeats.saturating_add(1);
        self.repeats <= MAX_REPEATS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIL: MessageId = MessageId(7);

    fn lines(pieces: &[Piece]) -> Vec<usize> {
        pieces.iter().filter_map(|p| if let Piece::Line(ix) = p { Some(*ix) } else { None }).collect()
    }

    /// 1000 lines of 20 px, the text block starting 100 px below the top.
    fn measured() -> Measured {
        let mut m = Measured::default();
        let all = m.plan(MAIL, 1000, 0.0..600.0, |_| false);
        assert_eq!(all.len(), 1000, "nothing is known yet: everything is drawn");
        let drawn: Vec<(f32, f32)> = (0..1000).map(|ix| (100. + ix as f32 * 20., 20.)).collect();
        assert!(!m.record(MAIL, 1000, &all, &drawn, 700., 0.0..600.0));
        m
    }

    #[test]
    fn only_lines_near_the_screen_are_drawn_and_the_total_height_stays() {
        let m = measured();
        // Scrolled to 5000 px, covering 4400..6200 (the screen plus a margin).
        let pieces = m.plan(MAIL, 1000, 4400.0..6200.0, |_| false);
        // Line 215 spans 4400..4420: it touches. Line 305 starts at 6200: it does not.
        assert_eq!(lines(&pieces), (215..305).collect::<Vec<_>>());
        assert_eq!(pieces.first(), Some(&Piece::Gap { lines: 0..215, height: 215. * 20. }));
        assert_eq!(pieces.last(), Some(&Piece::Gap { lines: 305..1000, height: 695. * 20. }));
        assert_eq!(pieces.len(), 92);

        // At the very top there is no gap above, at the very end none below.
        let top = m.plan(MAIL, 1000, -600.0..1200.0, |_| false);
        assert_eq!(top.first(), Some(&Piece::Line(0)));
        assert!(matches!(top.last(), Some(Piece::Gap { lines, .. }) if lines.end == 1000));
        let end = m.plan(MAIL, 1000, 19_500.0..21_000.0, |_| false);
        assert_eq!(end.last(), Some(&Piece::Line(999)));
    }

    #[test]
    fn pictures_are_always_drawn_and_split_the_empty_space() {
        let m = measured();
        let pieces = m.plan(MAIL, 1000, 0.0..600.0, |ix| ix == 500);
        let after_screen = pieces.iter().position(|p| matches!(p, Piece::Gap { .. })).unwrap();
        assert!(matches!(&pieces[after_screen], Piece::Gap { lines, .. } if lines.end == 500));
        assert_eq!(pieces[after_screen + 1], Piece::Line(500));
        assert_eq!(pieces[after_screen + 2], Piece::Gap { lines: 501..1000, height: 499. * 20. });
    }

    #[test]
    fn short_mail_another_mail_or_another_width_is_drawn_whole() {
        let m = measured();
        assert_eq!(m.plan(MessageId(8), 1000, 0.0..600.0, |_| false).len(), 1000, "another message");
        assert_eq!(m.plan(MAIL, 999, 0.0..600.0, |_| false).len(), 999, "another line count");
        let short = Measured::default();
        assert_eq!(short.plan(MAIL, WINDOW_FROM_LINES - 1, 0.0..10.0, |_| false).len(), WINDOW_FROM_LINES - 1);

        // The window got narrower: lines wrap, so the old heights are thrown away and
        // the frame is drawn again, whole.
        let mut m = measured();
        let pieces = m.plan(MAIL, 1000, 0.0..600.0, |_| false);
        let drawn: Vec<(f32, f32)> = pieces
            .iter()
            .scan(100., |y, p| {
                let h = if let Piece::Gap { height, .. } = p { *height } else { 40. };
                *y += h;
                Some((*y - h, h))
            })
            .collect();
        assert!(m.record(MAIL, 1000, &pieces, &drawn, 400., 0.0..600.0), "draw again");
        assert_eq!(m.plan(MAIL, 1000, 0.0..600.0, |_| false).len(), 1000);

        let mut m = measured();
        m.forget();
        assert_eq!(m.plan(MAIL, 1000, 0.0..600.0, |_| false).len(), 1000);
    }

    #[test]
    fn empty_space_on_screen_asks_for_another_frame() {
        let mut m = measured();
        // Planned for the top, but something above the text grew by 3000 px since.
        let pieces = m.plan(MAIL, 1000, -600.0..1200.0, |_| false);
        let drawn = |shift: f32| -> Vec<(f32, f32)> {
            pieces
                .iter()
                .scan(100. + shift, |y, p| {
                    let h = if let Piece::Gap { height, .. } = p { *height } else { 20. };
                    *y += h;
                    Some((*y - h, h))
                })
                .collect()
        };
        assert!(!m.record(MAIL, 1000, &pieces, &drawn(0.), 700., 0.0..600.0), "the gap is far below the screen");
        assert!(m.record(MAIL, 1000, &pieces, &drawn(3000.), 700., 4500.0..5100.0), "the gap is on screen");
        // Should that keep happening, it stops asking: no endless redrawing.
        let asked = (0..10).filter(|_| m.record(MAIL, 1000, &pieces, &drawn(3000.), 700., 4500.0..5100.0)).count();
        assert_eq!(asked, MAX_REPEATS as usize - 1);
        // One good frame and it may ask again.
        assert!(!m.record(MAIL, 1000, &pieces, &drawn(3000.), 700., 0.0..600.0));
        assert!(m.record(MAIL, 1000, &pieces, &drawn(3000.), 700., 4500.0..5100.0));
        // The next plan uses the new place of the text.
        let next = m.plan(MAIL, 1000, 3900.0..5700.0, |_| false);
        assert_eq!(lines(&next).first(), Some(&40));
    }
}
