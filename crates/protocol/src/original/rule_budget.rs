//! How much style-rule matching one mail gets. A hostile mail can put thousands of rules
//! against thousands of elements; past the limit its rules no longer count, so opening or
//! printing it cannot take minutes.

use std::cell::Cell;
use std::rc::Rc;

/// Rule checks for one mail, over all its HTML parts and both the screen and the paper view.
const MAX_WORK: usize = 10_000_000;

/// The matching work left for one mail. A copy draws from the same budget.
#[derive(Clone)]
pub(crate) struct RuleBudget(Rc<Cell<usize>>);

impl Default for RuleBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl RuleBudget {
    pub(crate) fn new() -> Self {
        Self(Rc::new(Cell::new(MAX_WORK)))
    }

    /// Take `cost` from what is left. `false` when nothing was left.
    pub(super) fn spend(&self, cost: usize) -> bool {
        let left = self.0.get();
        if left == 0 {
            return false;
        }
        if left <= cost {
            tracing::warn!("too many style rules against too many elements: the mail's other rules are ignored");
        }
        self.0.set(left.saturating_sub(cost));
        true
    }
}
