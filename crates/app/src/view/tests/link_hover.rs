//! The box under the mouse that says where a link in the clean view goes.

use super::*;

const MAIL: &str = "From: Shop <info@shop.example>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n\
<p><a href=\"https://www.shop.example/track?order=7\">Track your order here</a></p>\
<p>Or <a href=\"https://shop.example.evil.net/login\">www.shop.example</a> today.</p>\r\n";

/// Jeroen, Dec 2026: resting the mouse on a link shows its site and address under the mouse.
#[gpui::test]
fn resting_on_a_link_shows_where_it_goes(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, MAIL.as_bytes());
    let text = cx.debug_bounds("body-text").expect("the clean view is drawn");
    let on_link = text.origin + gpui::point(px(12.), px(8.));
    cx.simulate_mouse_move(on_link, None, Modifiers::none());
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    let tip = cx.debug_bounds("link-tip").expect("the box shows");
    assert!(tip.top() >= on_link.y, "under the mouse: {tip:?} at {on_link:?}");

    let away = cx.debug_bounds("reading").expect("reading pane").bottom_right() - gpui::point(px(20.), px(20.));
    cx.simulate_mouse_move(away, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();
    assert!(cx.debug_bounds("link-tip").is_none(), "the box goes when the mouse leaves");
}

#[gpui::test]
fn the_box_warns_about_a_link_that_shows_another_site(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, MAIL.as_bytes());
    view.read_with(cx, |v, _| {
        let fine = v.link_tip("https://www.shop.example/track?order=7").unwrap();
        assert_eq!((fine.title.as_str(), fine.warning.as_deref()), ("shop.example", None));
        let trick = v.link_tip("https://shop.example.evil.net/login").unwrap();
        assert_eq!(trick.title, "Careful: goes to shop.example.evil.net");
        assert_eq!(trick.warning.as_deref(), Some("The mail shows www.shop.example, the link goes somewhere else."));
    });
}
