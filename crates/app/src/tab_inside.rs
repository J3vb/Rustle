//! Tab and Shift+Tab stay inside the open dialog (or the message being written).

use gpui::{App, FocusHandle, Window};

/// More than the fields a window has.
const MOST_STOPS: usize = 200;

/// Move the keys to the next (`forward`) or previous field inside `area`, going round at its
/// ends. GPUI's `focus_next` alone walks the whole window, also the fields behind a dialog.
/// With no field to go to (a dialog that waits), the keys stay where they are.
pub fn tab_inside(area: &FocusHandle, forward: bool, window: &mut Window, cx: &mut App) {
    let start = window.focused(cx);
    for _ in 0..MOST_STOPS {
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        if area.contains_focused(window, cx) {
            return;
        }
    }
    if let Some(start) = start {
        window.focus(&start, cx);
    }
}
