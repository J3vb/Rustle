//! What one round of working out a calendar may cost in total.

use std::cell::Cell;

use super::Selection;

/// One round of working out what a calendar shows, and what it may cost in total. The
/// limits per event do not add up to a limit for a calendar: a feed can hold thousands of
/// events that each use theirs to the full, which froze the window for a minute.
pub(super) struct Round {
    pub(super) selection: Selection,
    /// Repeat steps left for all events together.
    pub(super) steps: Cell<usize>,
    /// Bytes of event text left to copy into the result.
    pub(super) text: Cell<usize>,
}

/// Twenty events that each use their full hundred thousand steps: under half a second.
/// Five hundred daily events that started ten years ago stay inside it.
const TOTAL_STEPS: usize = 2_000_000;

/// The text of every result, counted once for each day it covers (the month view keeps a
/// copy per day). An event with megabytes of notes that repeats daily took gigabytes.
const TOTAL_TEXT: usize = 32 * 1024 * 1024;

impl Round {
    pub(super) fn new(selection: Selection) -> Self {
        Self { selection, steps: Cell::new(TOTAL_STEPS), text: Cell::new(TOTAL_TEXT) }
    }

    /// Take `cost` from a budget. `false`, and nothing taken, when it does not fit.
    pub(super) fn take(left: &Cell<usize>, cost: usize) -> bool {
        let fits = left.get() >= cost;
        if fits {
            left.set(left.get() - cost);
        }
        fits
    }
}
