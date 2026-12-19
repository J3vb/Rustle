//! Pictures from the web wait for a click, a trusted sender or the "Always show" setting.

use gpui::{Modifiers, TestAppContext};

use super::*;

/// Review finding: web pictures loaded by themselves, which tells the sender the mail was opened.
#[gpui::test]
fn web_pictures_wait_for_a_click_and_a_sender_can_be_trusted(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    store.save_body(first, RAW_WITH_WEB_PICTURE).unwrap();
    store.save_body(second, RAW_WITH_WEB_PICTURE).unwrap();
    let banner =
        |id| vec![Command::FetchImages { message: id, urls: vec!["https://img.example.be/banner.png".into()] }];

    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    assert!(fetches(&rec).is_empty(), "nothing is asked from the web");
    assert!(cx.debug_bounds("pictures-bar").is_some());
    let show = center(cx, "show-pictures");
    cx.simulate_click(show, Modifiers::none());
    assert_eq!(fetches(&rec), banner(first));
    assert!(cx.debug_bounds("pictures-bar").is_none());

    // The next mail of the same sender asks again, until the sender is trusted.
    let row = center(cx, "message-1");
    cx.simulate_click(row, Modifiers::none());
    assert!(fetches(&rec).is_empty());
    let always = center(cx, "always-show-pictures");
    cx.simulate_click(always, Modifiers::none());
    assert_eq!(fetches(&rec), banner(second));
    assert!(cx.debug_bounds("pictures-bar").is_none());
    assert!(store.pictures_allowed_from("anna@example.be").unwrap());

    // Settings can forget the trusted senders again.
    open_settings_dialog(&view, cx);
    pick(cx, "pictures-forget");
    assert!(cx.debug_bounds("pictures-forget").is_none());
    assert_eq!(store.picture_sender_count().unwrap(), 0);
}

#[gpui::test]
fn the_picture_notice_distinguishes_a_missing_sender_from_junk(cx: &mut TestAppContext) {
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let junk = store.upsert_folder(account, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    store.upsert_messages(inbox, &store_headers(1)).unwrap();
    store.upsert_messages(junk, &store_headers(1)).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let raw = b"Subject: News\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n\
        <p>Hello</p><img src=\"https://img.example.be/banner.png\">\r\n";
    let inbox_note = "Pictures from the web are not loaded yet.";
    let junk_note = "Pictures from the web are not loaded for mail in Junk.";

    open_first_with_body(&view, cx, raw);
    assert_eq!(drawn(cx, &[inbox_note, junk_note]), [inbox_note]);
    assert_eq!(drawn(cx, &["show-pictures", "always-show-pictures"]), ["show-pictures"]);
    assert!(fetches(&rec).is_empty());

    view.update(cx, |v, cx| {
        v.state.select_folder(junk);
        cx.notify();
    });
    cx.run_until_parked();
    open_first_with_body(&view, cx, raw);
    assert_eq!(drawn(cx, &[inbox_note, junk_note]), [junk_note]);
    assert_eq!(drawn(cx, &["show-pictures", "always-show-pictures"]), ["show-pictures"]);
    assert!(fetches(&rec).is_empty());
}

#[gpui::test]
fn the_setting_always_show_loads_web_pictures_without_asking_and_is_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = SettingsFile(Some(dir.path().join("settings.json")));
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, RAW_WITH_WEB_PICTURE).unwrap();
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    assert!(fetches(&rec).is_empty());
    assert!(cx.debug_bounds("pictures-forget").is_none(), "no trusted senders, nothing to forget");

    // Choosing "Always show" loads the pictures of the open mail right away.
    open_settings_dialog(&view, cx);
    pick(cx, "pictures-always");
    assert_eq!(fetches(&rec).len(), 1);
    assert!(!file.load().ask_before_web_pictures);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("pictures-bar").is_none());

    // The saved choice is used at the next start.
    let again = MailState::new(store.clone());
    assert!(again.ask_before_web_pictures, "a fresh state asks first");
    view.update(cx, |v, cx| {
        v.state.ask_before_web_pictures = true;
        v.use_settings(file.clone(), cx);
    });
    view.read_with(cx, |v, _| assert!(!v.state.ask_before_web_pictures));
}
