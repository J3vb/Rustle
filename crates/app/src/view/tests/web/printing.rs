//! Printing the open message with the test web view.

use super::*;

/// Windows integration list: print a mail. A print window shows the safe page with the
/// mail's header on top, then opens Windows' print window by itself.
#[gpui::test]
fn print_opens_a_window_with_the_header_and_the_mail(cx: &mut TestAppContext) {
    let (_view, _rec, cx, seen, first, _) = open_shop_mail(cx);
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 1, "the reading pane's web view");
    click(cx, "print");
    cx.run_until_parked();
    {
        let seen = seen.borrow();
        assert_eq!(seen.asked, 2, "a web view of its own for printing");
        assert_eq!(seen.loads.last().map(|l| l.0), Some(first.0));
        assert!(seen.html.contains("rustle-print-head"), "the header is on top");
        assert!(seen.html.contains("<b>From</b>") && seen.html.contains("Subject 30"), "who sent it, and what about");
        assert!(seen.html.contains("Thanks for your order"), "the mail itself");
        assert!(!seen.html.contains("alert(1)"), "the mail's script is still taken out");
        assert_eq!(seen.policy, rustle_protocol::original::CONTENT_SECURITY_POLICY);
        assert_eq!(seen.prints, 0, "the page gets a moment to load first");
    }
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(seen.borrow().prints, 1);
}

#[gpui::test]
fn more_prints_the_open_mail_in_a_narrow_window(cx: &mut TestAppContext) {
    let (_view, _rec, cx, seen, first, _) = open_shop_mail(cx);
    cx.simulate_resize(gpui::size(px(700.), px(700.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("print").is_none());
    click(cx, "more-actions");
    click(cx, "menu-print");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let seen = seen.borrow();
    assert_eq!(seen.prints, 1);
    assert_eq!(seen.loads.last().map(|l| l.0), Some(first.0));
    assert!(seen.html.contains("rustle-print-head"));
}

/// Without a web view (other systems, or RUSTLE_NO_WEBVIEW) there is no Print button.
#[gpui::test]
fn no_print_button_without_a_web_view(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, SHOP_MAIL).unwrap());
    click(cx, "message-0");
    cx.run_until_parked();
    assert!(cx.debug_bounds("print").is_none());
}

#[gpui::test]
fn print_waits_past_the_old_delay_until_the_browser_has_painted_once(cx: &mut TestAppContext) {
    let (_view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    seen.borrow_mut().decoding = true;
    click(cx, "print");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(seen.borrow().prints, 0);
    seen.borrow_mut().decoding = false;
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
    }
    assert_eq!(seen.borrow().prints, 1);
}

#[gpui::test]
fn an_unresponsive_preview_never_prints_unconfirmed_images(cx: &mut TestAppContext) {
    let (_view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    seen.borrow_mut().decoding = true;
    click(cx, "print");
    cx.run_until_parked();
    for _ in 0..151 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    seen.borrow_mut().decoding = false;
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(seen.borrow().prints, 0);
}

#[gpui::test]
fn print_recovers_when_navigation_drops_the_first_callback(cx: &mut TestAppContext) {
    let (_view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    seen.borrow_mut().drop_first_probe = true;
    click(cx, "print");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(seen.borrow().prints, 0);
    for _ in 0..10 {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    }
    assert_eq!(seen.borrow().prints, 1);
}
