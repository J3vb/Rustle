//! "Closing the window" in Settings (Windows tray).

use super::*;

#[gpui::test]
fn closing_the_window_can_quit_or_keep_running(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    assert!(view.read_with(cx, |v, _| v.close_to_tray()), "the tray is the standard");
    open_settings_dialog(&view, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("close-quits").is_none(), "no tray here, so no choice");
    view.update(cx, |v, cx| {
        let settings = v.settings_view.as_deref().cloned().unwrap();
        settings.update(cx, |s, cx| {
            s.tray = true;
            cx.notify();
        });
    });
    cx.run_until_parked();
    pick(cx, "close-quits");
    assert!(!view.read_with(cx, |v, _| v.close_to_tray()));
    pick(cx, "close-to-tray");
    assert!(view.read_with(cx, |v, _| v.close_to_tray()));
}
