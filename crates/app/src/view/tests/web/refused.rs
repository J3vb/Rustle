//! A mail whose HTML cannot be made safe is shown as text, and says so.

use super::*;

/// Review 22 Dec 2026: a mail whose page is refused used to show as an empty card.
#[gpui::test]
fn a_mail_whose_page_is_refused_is_shown_as_text_and_says_so(cx: &mut TestAppContext) {
    const BAD: &[u8] = b"Subject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
<a><mglyph><b><ul><div><button><font><center><col></div><select><foreignObject><a></style></div><select></button><p><nobr>words";
    let store = store_with_mail_and_trash();
    let (view, _rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, BAD).unwrap();
    click(cx, "message-0");
    assert_eq!(
        drawn(cx, &["plain-text-note", "body-text", "page-slot", "look-switch"]),
        vec!["plain-text-note", "body-text"]
    );
    assert!(seen.borrow().loads.is_empty(), "no empty page is loaded");

    // Someone who reads everything as text is told nothing new.
    view.update(cx, |v, cx| {
        v.settings.mail_look = MailLook::Clean;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("plain-text-note").is_none());
}
