//! A double-click is one decision, not two (see `once`).

use gpui::{App, ClickEvent, Window};

/// Wraps the click handler of an action that one double-click must not do twice: one that
/// asks "click again", one with no Undo, or one whose row leaves so that the next one moves
/// under the mouse. The ignored click goes no further: a row around the button must not take it.
pub(crate) fn once(
    run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |ev, window, cx| {
        if ev.click_count() > 1 {
            cx.stop_propagation();
        } else {
            run(ev, window, cx);
        }
    }
}
