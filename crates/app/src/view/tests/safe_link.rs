//! Safe links: a link that shows one site and goes to another waits for the user.

use super::*;

const PHISH: &str = "From: Bank <info@bank.example>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n\
<p>Please <a href=\"https://bank.be.evil.net/login\">www.bank.be</a> today.</p>\
<p><a href=\"https://www.bank.be/help\">Help</a></p>\r\n";

fn opened(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.opened_links.clone().unwrap_or_default())
}

fn warning_site(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, _| v.link_warning.as_ref().map(|w| w.check.site.clone()))
}

#[gpui::test]
fn a_link_that_shows_another_site_waits_and_can_be_left_closed(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, PHISH.as_bytes());

    view.update(cx, |v, cx| v.open_link("https://bank.be.evil.net/login", cx));
    cx.run_until_parked();
    assert!(opened(&view, cx).is_empty(), "not opened before the user chooses");
    assert_eq!(warning_site(&view, cx).as_deref(), Some("bank.be.evil.net"));
    let reasons = view.read_with(cx, |v, _| v.link_warning.as_ref().unwrap().check.concerns.clone());
    assert_eq!(reasons, vec![rustle_protocol::safelink::Concern::Mismatch { shown: "www.bank.be".into() }]);
    assert!(cx.debug_bounds("link-warning-site").is_some(), "the card is drawn");

    let at = center(cx, "link-warning-cancel");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(warning_site(&view, cx), None);
    assert!(opened(&view, cx).is_empty());
}

#[gpui::test]
fn open_anyway_opens_the_held_link(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, PHISH.as_bytes());

    view.update(cx, |v, cx| v.open_link("https://bank.be.evil.net/login", cx));
    cx.run_until_parked();
    let at = center(cx, "link-warning-open");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(opened(&view, cx), vec!["https://bank.be.evil.net/login"]);
    assert_eq!(warning_site(&view, cx), None);
}

#[gpui::test]
fn escape_closes_the_card_without_opening(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, PHISH.as_bytes());

    view.update(cx, |v, cx| v.open_link("https://bank.be.evil.net/login", cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    assert_eq!(warning_site(&view, cx), None);
    assert!(opened(&view, cx).is_empty());
}

#[gpui::test]
fn the_link_warning_takes_the_keyboard_from_search(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    open_first_with_body(&view, cx, PHISH.as_bytes());
    cx.simulate_keystrokes("ctrl-e");
    cx.simulate_input("Subject");
    view.update(cx, |v, cx| v.open_link("https://bank.be.evil.net/login", cx));
    cx.run_until_parked();
    assert!(warning_site(&view, cx).is_some());
    cx.simulate_keystrokes("x");
    assert_eq!(search_text(&view, cx), "Subject");
    cx.simulate_keystrokes("escape");
    assert_eq!(warning_site(&view, cx), None);
    assert_eq!(search_text(&view, cx), "Subject");
    assert!(opened(&view, cx).is_empty());
}

#[gpui::test]
fn ordinary_links_open_at_once(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, PHISH.as_bytes());

    view.update(cx, |v, cx| v.open_link("https://www.bank.be/help", cx));
    cx.run_until_parked();
    assert_eq!(warning_site(&view, cx), None);
    assert_eq!(opened(&view, cx), vec!["https://www.bank.be/help"]);
}

#[gpui::test]
fn tricks_in_the_address_itself_are_caught_without_any_text(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    for url in ["https://www.bank.be@evil.net/", "http://203.0.113.9/pay", "https://xn--pypal-4ve.com/"] {
        view.update(cx, |v, cx| v.open_link(url, cx));
        cx.run_until_parked();
        assert!(warning_site(&view, cx).is_some(), "{url}");
        view.update(cx, |v, cx| v.close_link_warning(false, cx));
    }
    assert!(opened(&view, cx).is_empty());
}

/// Two links to one address on a line were glued into "www.shop.beContact", which read
/// as a site of its own: a card on an honest link.
#[gpui::test]
fn two_links_to_one_address_on_a_line_are_two_texts(cx: &mut TestAppContext) {
    const SHOP: &str = "From: Shop <info@shop.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n\
<p><a href=\"https://www.shop.be/a\">www.shop.be</a> - <a href=\"https://www.shop.be/a\">Bekijk de actie</a></p>\
<table><tr><td><a href=\"https://www.shop.be/c\">www.shop.be</a></td><td><a href=\"https://www.shop.be/c\">Contact</a></td></tr></table>\r\n";
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, SHOP.as_bytes());
    for url in ["https://www.shop.be/a", "https://www.shop.be/c"] {
        view.update(cx, |v, cx| v.open_link(url, cx));
        cx.run_until_parked();
        assert_eq!(warning_site(&view, cx), None, "{url}");
    }
    assert_eq!(opened(&view, cx).len(), 2);
}
