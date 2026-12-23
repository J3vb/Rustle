//! What one round of working out a calendar may cost in total.

use std::cell::Cell;
use std::time::{Duration, Instant};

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
    started: Instant,
}

/// Twenty events that each use their full hundred thousand steps: under half a second.
/// Five hundred daily events that started ten years ago stay inside it.
const TOTAL_STEPS: usize = 2_000_000;

/// How many days, weeks or months the repeat library looks at for the next date before it
/// gives up. A rule for a date that never comes (30 February) costs this and yields nothing.
const EMPTY_SEARCH: usize = 100_000;

/// The steps count the dates that come out, not the days in between that the library went
/// over. A rule with a date once in 28 years costs far more than it counts, so one round
/// also ends after this time. An ordinary calendar takes a few thousandths of a second.
const TOTAL_TIME: Duration = Duration::from_secs(2);

/// The text and reminders of every result, counted once for each day it covers (the month
/// view keeps a copy per day). An event with megabytes of notes that repeats daily took
/// gigabytes.
const TOTAL_TEXT: usize = 32 * 1024 * 1024;

impl Round {
    pub(super) fn new(selection: Selection) -> Self {
        Self { selection, steps: Cell::new(TOTAL_STEPS), text: Cell::new(TOTAL_TEXT), started: Instant::now() }
    }

    pub(super) fn out_of_time(&self) -> bool {
        self.started.elapsed() > TOTAL_TIME
    }

    /// The library searched to its end for a next date that does not come.
    pub(super) fn searched_in_vain(&self) {
        self.steps.set(self.steps.get().saturating_sub(EMPTY_SEARCH));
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
