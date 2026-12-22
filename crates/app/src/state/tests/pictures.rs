//! Pictures in a mail: sent with it, from the web, junk mail, trusted senders.

use super::*;

const WITH_PICTURES: &[u8] = b"Subject: News\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"R\"\r\n\r\n\
--R\r\nContent-Type: text/html\r\n\r\n<p>Hello</p><img src=\"cid:logo@x\" alt=\"Logo\"><img src=\"https://img.x.be/banner.png\">\r\n\
--R\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--R--\r\n";

fn open_with_pictures(store: &Store, folder: FolderId) -> (MailState, MessageId) {
    let mut s = MailState::new(store.clone());
    s.select_folder(folder);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    store.save_body(id, WITH_PICTURES).unwrap();
    (s, id)
}

#[test]
fn pictures_sent_with_the_mail_show_and_web_ones_are_downloaded() {
    let (store, _, inbox, _) = store_with_mail();
    let (mut s, id) = open_with_pictures(&store, inbox);
    s.ask_before_web_pictures = false;
    let cmds = s.open_selected();
    assert!(cmds.contains(&Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }));
    assert_eq!(s.pictures["cid:logo@x"].data.as_slice(), b"hello");
    assert!(!s.pictures.contains_key("https://img.x.be/banner.png"));
    assert!(!s.pictures_blocked);

    store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
    s.apply_event(&Event::ImagesReady { message: id });
    assert_eq!(s.pictures["https://img.x.be/banner.png"].mime, "image/png");
    assert!(s.take_pending().is_empty());
}

/// Review finding: every arriving web picture made new copies of the ones
/// already there, so the view checked them for viruses and decoded them again.
#[test]
fn web_pictures_already_there_keep_their_bytes_when_more_arrive() {
    let (store, _, inbox, _) = store_with_mail();
    let (mut s, id) = open_with_pictures(&store, inbox);
    s.ask_before_web_pictures = false;
    s.open_selected();
    store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
    s.apply_event(&Event::ImagesReady { message: id });
    let before = s.pictures["https://img.x.be/banner.png"].data.clone();
    s.apply_event(&Event::ImagesReady { message: id });
    assert!(std::sync::Arc::ptr_eq(&before, &s.pictures["https://img.x.be/banner.png"].data));
}

/// Review finding: showing a mail read it from disk twice and unpacked it again
/// for every picture, and again whenever a web picture arrived.
#[test]
fn a_mail_is_read_and_unpacked_once_when_it_is_opened() {
    const WITH_PHOTO: &[u8] =
        b"Subject: Photo\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"M\"\r\n\r\n\
--M\r\nContent-Type: text/html\r\n\r\n<p>Look</p><img src=\"cid:logo@x\"><img src=\"https://img.x.be/banner.png\">\r\n\
--M\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n\
--M\r\nContent-Type: image/jpeg; name=\"photo.jpg\"\r\nContent-Disposition: attachment; filename=\"photo.jpg\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\nanBlZw==\r\n--M--\r\n";
    let (store, _, inbox, _) = store_with_mail();
    store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
    let mut s = MailState::new(store.clone());
    s.ask_before_web_pictures = false;
    s.select_folder(inbox);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    store.save_body(id, WITH_PHOTO).unwrap();
    s.open_selected();
    let preview = attachment_key(0);
    assert_eq!(s.pictures["cid:logo@x"].data.as_slice(), b"hello");
    assert_eq!(
        (s.pictures[&preview].mime.as_str(), s.pictures[&preview].data.as_slice()),
        ("image/jpeg", &b"jpeg"[..])
    );

    // The stored mail is not needed again: a web picture arriving, or the user
    // asking for pictures, works from what was unpacked on opening.
    store.save_body(id, b"Subject: Photo\r\n\r\nsomething else").unwrap();
    store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
    s.apply_event(&Event::ImagesReady { message: id });
    s.show_blocked_pictures();
    assert_eq!(s.pictures.len(), 3);
    assert_eq!(s.pictures["cid:logo@x"].data.as_slice(), b"hello");
    assert_eq!(s.pictures[&preview].data.as_slice(), b"jpeg");

    // Another message: nothing of the first one is shown or kept.
    s.select_message(1);
    let other = s.selected().unwrap().id;
    store.save_body(other, b"Subject: Plain\r\n\r\nJust text").unwrap();
    s.open_selected();
    assert!(matches!(&s.body, BodyView::Ready(b, _) if *b == other));
    assert!(s.pictures.is_empty() && s.sent_pictures.is_empty());

    // And a message that still has to be downloaded keeps nothing either.
    s.select_message(0);
    s.open_selected();
    s.select_message(2);
    assert!(matches!(s.open_selected()[..], [Command::FetchBody(_)]));
    assert!(s.pictures.is_empty() && s.sent_pictures.is_empty());
}

#[test]
fn downloaded_body_asks_for_pictures_through_pending() {
    let (store, _, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.ask_before_web_pictures = false;
    s.select_folder(inbox);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    assert!(s.open_selected().contains(&Command::FetchBody(id)));
    store.save_body(id, WITH_PICTURES).unwrap();
    s.apply_event(&Event::BodyReady { message: id });
    assert_eq!(
        s.take_pending(),
        vec![Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }]
    );
    assert!(s.take_pending().is_empty(), "sent only once");
}

#[test]
fn junk_mail_does_not_load_web_pictures_until_asked() {
    let (store, acc, _, _) = store_with_mail();
    let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    store.upsert_messages(junk, &[headers(7, 70)]).unwrap();
    let (mut s, id) = open_with_pictures(&store, junk);
    let cmds = s.open_selected();
    assert!(!cmds.iter().any(|c| matches!(c, Command::FetchImages { .. })));
    assert!(s.pictures_blocked);
    assert!(s.pictures.contains_key("cid:logo@x"), "pictures inside the mail are safe to show");
    let cmds = s.show_blocked_pictures();
    assert_eq!(cmds, vec![Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }]);
    assert!(!s.pictures_blocked);
}

fn banner(id: MessageId) -> Vec<Command> {
    vec![Command::FetchImages { message: id, urls: vec!["https://img.x.be/banner.png".into()] }]
}

/// Loading a web picture tells the sender the mail was opened: nothing is fetched before a click.
#[test]
fn web_pictures_wait_for_a_click() {
    let (store, _, inbox, _) = store_with_mail();
    let (mut s, id) = open_with_pictures(&store, inbox);
    let cmds = s.open_selected();
    assert!(!cmds.iter().any(|c| matches!(c, Command::FetchImages { .. })), "nothing asked from the web");
    assert!(s.pictures_blocked);
    assert!(s.pictures.contains_key("cid:logo@x"), "pictures inside the mail are safe to show");
    assert_eq!(s.blocked_pictures_sender().as_deref(), Some("a@b.c"));

    assert_eq!(s.show_blocked_pictures(), banner(id));
    assert!(!s.pictures_blocked);
    assert_eq!(s.blocked_pictures_sender(), None);

    // A click counts for that message only: the other mail of this sender still asks.
    s.select_message(1);
    let other = s.selected().unwrap().id;
    store.save_body(other, WITH_PICTURES).unwrap();
    assert!(!s.open_selected().iter().any(|c| matches!(c, Command::FetchImages { .. })));
    assert!(s.pictures_blocked);
}

/// The original look: the page of a mail can show pictures the text view leaves
/// out (here one that the mail's own styles show on a narrow screen only). They are
/// loaded only while the page is on screen, and with the same "ask first" rule.
#[test]
fn the_pictures_of_the_page_load_only_for_the_original_look() {
    const RESPONSIVE: &[u8] = b"Subject: Offer\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n\
<html><head><style>.phone{display:none}</style></head><body><p>Hello</p>\
<img src=\"https://img.x.be/banner.png\" width=\"600\">\
<div class=\"phone\"><img src=\"https://img.x.be/small.png\" width=\"300\"></div>\
<img src=\"https://track.x.be/open.gif\" width=\"1\" height=\"1\"></body></html>\r\n";
    let small = |id| Command::FetchImages { message: id, urls: vec!["https://img.x.be/small.png".into()] };
    let (store, _, inbox, _) = store_with_mail();
    store.upsert_messages(inbox, &[headers(3, 30)]).unwrap();
    let mut s = MailState::new(store.clone());
    s.select_folder(inbox);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    assert_eq!(s.original_page(), None);
    store.save_body(id, RESPONSIVE).unwrap();
    assert!(s.open_selected().is_empty(), "nothing asked from the web before a click");
    let (of, page) = s.original_page().expect("an HTML mail has a page");
    assert!(of == id && page.contains("<p>Hello</p>"));
    assert_eq!(s.page_picture_names(), ["https://img.x.be/banner.png", "https://img.x.be/small.png"]);
    assert_eq!(s.show_blocked_pictures(), banner(id), "the text view asks for the picture it shows");
    store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
    s.apply_event(&Event::ImagesReady { message: id });
    assert!(!s.pictures_blocked && s.pictures.len() == 1);

    // The page comes on screen: its other picture is asked for, the tracking pixel never.
    assert_eq!(s.set_page_pictures(true), vec![small(id)]);
    assert!(s.set_page_pictures(true).is_empty(), "asked once");
    store.save_web_image("https://img.x.be/small.png", "image/png", b"small").unwrap();
    s.apply_event(&Event::ImagesReady { message: id });
    assert_eq!(s.pictures["https://img.x.be/small.png"].data.as_slice(), b"small");
    assert!(s.set_page_pictures(false).is_empty());
    assert_eq!(s.pictures.len(), 1, "back in the clean view: only its own picture");

    // The next mail of this sender with the page on screen: all of it waits for a click.
    s.set_page_pictures(true);
    s.select_message(1);
    let other = s.selected().unwrap().id;
    store.save_body(other, String::from_utf8_lossy(RESPONSIVE).replace("x.be", "y.be").as_bytes()).unwrap();
    assert!(s.open_selected().is_empty());
    assert!(s.pictures_blocked && s.pictures.is_empty());
    assert_eq!(s.original_page().map(|(of, _)| of), Some(other));
    let asked = s.show_blocked_pictures();
    assert_eq!(
        asked,
        vec![Command::FetchImages {
            message: other,
            urls: vec!["https://img.y.be/banner.png".into(), "https://img.y.be/small.png".into()]
        }]
    );

    // A text mail has no page.
    s.select_message(2);
    let plain = s.selected().unwrap().id;
    store.save_body(plain, b"Subject: Plain\r\n\r\nJust text").unwrap();
    s.open_selected();
    assert!(s.original_page().is_none() && s.page_picture_names().is_empty());
}

#[test]
fn downloaded_body_does_not_ask_for_web_pictures_either() {
    let (store, _, inbox, _) = store_with_mail();
    let mut s = MailState::new(store.clone());
    s.select_folder(inbox);
    s.select_message(0);
    let id = s.selected().unwrap().id;
    s.open_selected();
    store.save_body(id, WITH_PICTURES).unwrap();
    s.apply_event(&Event::BodyReady { message: id });
    assert!(s.take_pending().is_empty());
    assert!(s.pictures_blocked);
}

#[test]
fn a_trusted_sender_shows_pictures_without_asking_from_then_on() {
    let (store, _, inbox, _) = store_with_mail();
    let (mut s, id) = open_with_pictures(&store, inbox);
    s.open_selected();
    assert_eq!(s.always_show_pictures_from_sender(), banner(id));
    assert!(!s.pictures_blocked);
    assert!(store.pictures_allowed_from("A@B.C").unwrap(), "upper or lower case is the same sender");

    // Next time, and for the sender's other mail, nothing is asked.
    let mut again = MailState::new(store.clone());
    again.select_folder(inbox);
    again.select_message(1);
    let other = again.selected().unwrap().id;
    store.save_body(other, WITH_PICTURES).unwrap();
    assert_eq!(again.open_selected(), banner(other));
    assert!(!again.pictures_blocked);

    // The list can be emptied again in Settings.
    assert_eq!(store.forget_picture_senders().unwrap(), 1);
    let mut later = MailState::new(store.clone());
    later.select_folder(inbox);
    later.select_message(1);
    assert!(later.open_selected().is_empty());
    assert!(later.pictures_blocked);
}

#[test]
fn pictures_downloaded_before_show_again_without_a_click() {
    let (store, _, inbox, _) = store_with_mail();
    let (mut s, _) = open_with_pictures(&store, inbox);
    store.save_web_image("https://img.x.be/banner.png", "image/png", b"png").unwrap();
    assert!(s.open_selected().is_empty(), "nothing to fetch");
    assert!(!s.pictures_blocked);
    assert_eq!(s.pictures["https://img.x.be/banner.png"].mime, "image/png");
}

#[test]
fn the_setting_always_show_loads_web_pictures_at_once_except_in_junk() {
    let (store, acc, inbox, _) = store_with_mail();
    let (mut s, id) = open_with_pictures(&store, inbox);
    s.open_selected();
    assert!(s.pictures_blocked);
    // Changing the setting while the mail is open loads its pictures.
    assert_eq!(s.set_ask_before_web_pictures(false), banner(id));
    assert!(!s.pictures_blocked);
    assert!(s.set_ask_before_web_pictures(false).is_empty(), "no change, nothing to do");

    // Junk stays careful, whatever the setting and whoever the sender.
    let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    store.upsert_messages(junk, &[headers(7, 70)]).unwrap();
    store.allow_pictures_from("a@b.c").unwrap();
    let (mut j, junk_id) = open_with_pictures(&store, junk);
    j.ask_before_web_pictures = false;
    assert!(j.open_selected().is_empty());
    assert!(j.pictures_blocked);
    assert_eq!(j.blocked_pictures_sender(), None, "no 'always show' offer for junk");
    assert!(j.always_show_pictures_from_sender() == banner(junk_id), "a click still shows this one message");
}

#[test]
fn always_show_from_a_sender_does_not_trust_a_from_line_the_server_could_not_confirm() {
    let (store, _, inbox, _) = store_with_mail();
    let (mut s, id) = open_with_pictures(&store, inbox);
    let mut forged =
        b"Authentication-Results: mx.example.org; dmarc=fail header.from=b.c\r\nFrom: A <a@b.c>\r\n".to_vec();
    forged.extend_from_slice(WITH_PICTURES);
    store.save_body(id, &forged).unwrap();
    store.allow_pictures_from("a@b.c").unwrap();
    let cmds = s.open_selected();
    assert!(!cmds.iter().any(|c| matches!(c, Command::FetchImages { .. })), "{cmds:?}");
    assert!(s.pictures_blocked);
    // A click still shows them for this one mail.
    assert_eq!(s.always_show_pictures_from_sender(), banner(id));
}

/// Review finding: a forged From line on a domain without a DMARC rule still got its web
/// pictures loaded by "always show pictures from this sender".
#[test]
fn always_show_from_a_sender_needs_a_sender_the_server_confirmed() {
    let open = |results: &str| {
        let (store, _, inbox, _) = store_with_mail();
        let (mut s, id) = open_with_pictures(&store, inbox);
        let mut raw = format!("{results}From: A <a@b.c>\r\n").into_bytes();
        raw.extend_from_slice(WITH_PICTURES);
        store.save_body(id, &raw).unwrap();
        store.allow_pictures_from("a@b.c").unwrap();
        let cmds = s.open_selected();
        (cmds.iter().any(|c| matches!(c, Command::FetchImages { .. })), s.pictures_blocked)
    };
    let from = "Authentication-Results: mx.example.org;";
    assert_eq!(open(&format!("{from} spf=softfail; dkim=none; dmarc=none\r\n")), (false, true));
    assert_eq!(open(&format!("{from} spf=pass smtp.mailfrom=evil.example; dmarc=none\r\n")), (false, true));
    assert_eq!(open(&format!("{from} dkim=pass header.d=b.c; dmarc=none\r\n")), (true, false));
    assert_eq!(open(""), (true, false), "a server that checks nothing: the list still works");
}
