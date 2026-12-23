//! The folder list opened from the header over a page.

use super::*;

/// APPFLOWS-4 in the original look: there the header scrolls by itself when it is long.
#[gpui::test]
fn move_scrolls_a_long_header_over_a_page_back_up_to_its_list(cx: &mut TestAppContext) {
    let (view, _rec, cx, _seen, first, _) = open_shop_mail(cx);
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    // Many attachments make the header longer than its share of the pane.
    let mut mail = "From: a@example.be\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
                    --b\r\nContent-Type: text/html\r\n\r\n<p>Hello</p>\r\n"
        .to_string();
    for i in 0..60 {
        mail += &format!("--b\r\nContent-Disposition: attachment; filename=\"a long file name {i}.txt\"\r\n\r\nx\r\n");
    }
    mail += "--b--\r\n";
    view.update(cx, |v, cx| {
        v.state.store().save_body(first, mail.as_bytes()).unwrap();
        v.state.select_message(1);
        v.after_selection(None, cx);
        v.state.select_message(0);
        v.after_selection(None, cx);
    });
    cx.run_until_parked();
    let at = center(cx, "reading-top");
    let delta = gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-3000.)));
    cx.simulate_event(gpui::ScrollEvent { position: at, delta, ..Default::default() });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.reading_scroll.offset().y) < px(0.), "the header scrolled");
    cx.simulate_keystrokes("m");
    cx.run_until_parked();
    let top = cx.debug_bounds("reading-top").unwrap();
    let list = cx.debug_bounds("move-to-Trash").expect("drawn");
    assert!(list.top() >= top.top() && list.top() < top.bottom(), "{list:?} in {top:?}");
}
