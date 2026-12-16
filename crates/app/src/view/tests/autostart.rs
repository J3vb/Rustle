//! "Start with Windows" in Settings, with a stand-in for the registry.

use super::*;

fn settings_with_autostart(
    on: bool,
    switch: fn(bool) -> Result<bool, String>,
    cx: &mut TestAppContext,
) -> (Entity<MailView>, &mut VisualTestContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    view.update(cx, |v, cx| {
        let settings = v.settings_view.as_deref().cloned().unwrap();
        settings.update(cx, |s, cx| {
            s.autostart = Some(on);
            s.autostart_switch = switch;
            cx.notify();
        });
    });
    cx.run_until_parked();
    (view, cx)
}

fn shown(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<bool> {
    view.read_with(cx, |v, cx| v.settings_view.as_ref().unwrap().read(cx).autostart)
}

/// Thunderbird comparison, Dec 2026: Rustle could not start with Windows.
#[gpui::test]
fn start_with_windows_is_switched_from_settings(cx: &mut TestAppContext) {
    let (view, cx) = settings_with_autostart(false, Ok, cx);
    pick(cx, "autostart-on");
    assert_eq!(shown(&view, cx), Some(true));
    pick(cx, "autostart-off");
    assert_eq!(shown(&view, cx), Some(false));
}

#[gpui::test]
fn a_refusal_by_windows_is_shown_and_changes_nothing(cx: &mut TestAppContext) {
    let (view, cx) = settings_with_autostart(false, |_| Err("access denied".into()), cx);
    pick(cx, "autostart-on");
    assert_eq!(shown(&view, cx), Some(false));
    assert!(cx.debug_bounds("autostart-problem").is_some());
}

/// The demo and other systems have no such setting.
#[gpui::test]
fn without_the_encrypted_mail_there_is_no_start_with_windows(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("autostart-on").is_none());
}
