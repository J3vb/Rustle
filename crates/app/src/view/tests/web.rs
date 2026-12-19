//! The original look of HTML mail (see `view/web.rs`), with a web view that only writes
//! down what it is asked to do.

use rustle_webpane::{FromPage, Page, RawWindowHandle, Tip, WebPane};

use super::*;
use crate::settings::MailLook;

/// What the web views of a test were asked to do.
#[derive(Default)]
struct Seen {
    /// How many web views were asked for (also the ones that could not be made).
    asked: usize,
    /// Makes every next web view fail with this text.
    fail: Option<String>,
    /// Every page that was loaded: the mail's id and the pictures the page could get.
    loads: Vec<(i64, Vec<String>)>,
    /// The page that is loaded now.
    html: String,
    policy: String,
    visible: bool,
    placed: Option<(f32, f32, f32, f32)>,
    zoom: f64,
    prints: usize,
    clears: usize,
    /// A click on a link in the page, or the link the mouse rests on, arrives here.
    links: Option<async_channel::Sender<FromPage>>,
    /// Every box under the mouse that was shown (`None`: taken away).
    tips: Vec<Option<Tip>>,
    /// Web views that were let go.
    dropped: usize,
    /// Runs once while the next web view is being made, as a window message can on Windows.
    while_making: Option<Box<dyn FnOnce()>>,
}

impl Drop for FakePane {
    fn drop(&mut self) {
        self.seen.borrow_mut().dropped += 1;
    }
}

struct FakePane {
    seen: Rc<RefCell<Seen>>,
    page: Option<Page>,
}

impl WebPane for FakePane {
    fn show(&mut self, page: &Page) -> Result<(), String> {
        if self.page.as_ref().is_none_or(|old| old.differs_from(page)) {
            let mut files: Vec<String> = page.files.keys().cloned().collect();
            files.sort();
            let mut seen = self.seen.borrow_mut();
            seen.loads.push((page.id as i64, files));
            seen.html = page.html.to_string();
            seen.policy = page.policy.clone();
        }
        self.page = Some(page.clone());
        Ok(())
    }

    fn place(&mut self, x: f32, y: f32, width: f32, height: f32) {
        let mut seen = self.seen.borrow_mut();
        seen.placed = Some((x, y, width, height));
        seen.visible = true;
    }

    fn hide(&mut self) {
        self.seen.borrow_mut().visible = false;
    }

    fn clear(&mut self) {
        self.hide();
        self.seen.borrow_mut().clears += 1;
    }

    fn set_zoom(&mut self, factor: f64) {
        self.seen.borrow_mut().zoom = factor;
    }

    fn print(&mut self) -> Result<(), String> {
        self.seen.borrow_mut().prints += 1;
        Ok(())
    }

    fn show_tip(&mut self, tip: Option<&Tip>) {
        self.seen.borrow_mut().tips.push(tip.cloned());
    }
}

/// Give the window web views that only write down what they are asked.
fn fake_web(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Rc<RefCell<Seen>> {
    let seen = Rc::new(RefCell::new(Seen::default()));
    let for_maker = seen.clone();
    let maker: WebMaker = Rc::new(move |_: Option<RawWindowHandle>, links| {
        let meanwhile = for_maker.borrow_mut().while_making.take();
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        let mut seen = for_maker.borrow_mut();
        seen.asked += 1;
        if let Some(why) = &seen.fail {
            return Err(why.clone());
        }
        seen.links = Some(links);
        Ok(Box::new(FakePane { seen: for_maker.clone(), page: None }) as Box<dyn WebPane>)
    });
    view.update(cx, |v, cx| v.use_web(maker, cx));
    seen
}

/// A made-up order mail, as a shop sends it: a web page with a logo from the web.
const SHOP_MAIL: &[u8] = b"From: The Soup Corner <orders@soup.example>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\n\
Content-Type: text/html; charset=utf-8\r\n\r\n\
<html><head><style>.total { font-weight: bold } .phone { display: none }</style></head><body bgcolor=\"#fff8f0\">\
<img src=\"https://img.soup.example/logo.png\" width=\"120\"><h1>Thanks for your order</h1>\
<div class=\"phone\"><img src=\"https://img.soup.example/small.png\" width=\"60\"></div>\
<table width=\"100%\"><tr><td>1</td><td>Soup of the day</td><td align=\"right\">&euro;4.50</td></tr>\
<tr><td></td><td class=\"total\">Total</td><td align=\"right\">&euro;4.50</td></tr></table>\
<p><a href=\"mailto:help@soup.example\">Mail us</a></p><script>alert(1)</script>\
<img src=\"https://track.soup.example/open.gif\" width=\"1\" height=\"1\"></body></html>\r\n";

const TINY_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I',
    b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00,
    0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
];

const LOGO: &str = "https://img.soup.example/logo.png";
/// A picture the mail's own styles show on a narrow screen only: the text view leaves it out.
const SMALL: &str = "https://img.soup.example/small.png";

/// The window with the shop's mail as the two newest mails, the first one open.
fn open_shop_mail(
    cx: &mut TestAppContext,
) -> (Entity<MailView>, crate::link::Recorder, &mut VisualTestContext, Rc<RefCell<Seen>>, MessageId, MessageId) {
    let store = store_with_mail_and_trash();
    let (view, rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    store.save_body(first, SHOP_MAIL).unwrap();
    store.save_body(second, SHOP_MAIL).unwrap();
    click(cx, "message-0");
    (view, rec, cx, seen, first, second)
}

fn slot(cx: &mut VisualTestContext) -> (f32, f32, f32, f32) {
    let b = cx.debug_bounds("page-slot").expect("the card of the page is drawn");
    (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height))
}

/// Jeroen, Dec 2026: next to Thunderbird, an order mail had lost its logo, its layout and
/// its tables. A mail that was made as a web page is now drawn as that page.
#[gpui::test]
fn an_html_mail_is_shown_in_its_original_look(cx: &mut TestAppContext) {
    let (view, rec, cx, seen, first, _) = open_shop_mail(cx);
    {
        let seen = seen.borrow();
        assert_eq!(seen.asked, 1, "one web view for the window");
        assert_eq!(seen.loads, vec![(first.0, vec![])], "the page is loaded once, without web pictures");
        assert!(seen.html.contains("<h1>Thanks for your order</h1>") && seen.html.contains("<td align=\"right\">"));
        assert!(seen.html.contains(".total { font-weight: bold }"), "the mail's own styles are kept");
        assert!(!seen.html.contains("<script") && !seen.html.contains("//img.soup.example"), "{}", seen.html);
        assert_eq!(seen.policy, rustle_protocol::original::CONTENT_SECURITY_POLICY);
        assert_eq!(seen.zoom, 1.0);
        assert!(seen.visible);
    }
    // The web view sits exactly on the card under the header; the text view is not drawn.
    assert_eq!(seen.borrow().placed, Some(slot(cx)));
    assert_eq!(
        drawn(cx, &["reading-top", "page-slot", "look-switch", "body-text", "reply", "delete"]),
        vec!["reading-top", "page-slot", "look-switch", "reply", "delete"]
    );
    let (top, card) = (cx.debug_bounds("reading-top").unwrap(), cx.debug_bounds("page-slot").unwrap());
    assert!(card.top() >= top.bottom() && card.size.height > px(200.), "the page gets the room under the header");

    // Pictures from the web wait for a click here too. The tracking pixel is never asked for.
    assert!(fetches(&rec).is_empty());
    click(cx, "show-pictures");
    assert_eq!(
        fetches(&rec),
        vec![Command::FetchImages { message: first, urls: vec![LOGO.into(), SMALL.into()] }],
        "all pictures of the page"
    );
    view.read_with(cx, |v, _| v.state.store().save_web_image(LOGO, "image/png", TINY_PNG).unwrap());
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    let seen = seen.borrow();
    assert_eq!(seen.loads.len(), 2, "loaded again now that a picture is there");
    assert_eq!(seen.loads[1], (first.0, vec!["/pic?src=https%3A%2F%2Fimg.soup.example%2Flogo.png".to_string()]));
    assert!(cx.debug_bounds("pictures-bar").is_none());
}

/// First real test: "Invalid window handle (0x80070578)" in the log at quit. The web view
/// outlived the window it sits in.
#[gpui::test]
fn the_web_view_is_let_go_before_its_window_closes_and_none_is_made_after(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (1, 0));

    view.update(cx, |v, cx| v.let_go_of_web(cx));
    cx.run_until_parked();
    assert_eq!(seen.borrow().dropped, 1, "the web view is gone while the window is still there");
    // The window draws once more on its way out: that must not start a new web view.
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 1, "no second web view");
    assert_eq!(drawn(cx, &["body-text", "page-slot"]), vec!["body-text"], "the mail is plain text meanwhile");
}

/// Review of the fix above: a window closed while its web view was still being made got
/// that web view anyway, on a window that was gone. Now the window waits that fraction of
/// a second: the web view goes first, then the window.
#[gpui::test]
fn a_window_that_closes_while_its_web_view_is_made_waits_for_it(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let (view, _rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, SHOP_MAIL).unwrap();
    let may_close = Rc::new(RefCell::new(None));
    let (closing, mut app, answer) = (view.clone(), cx.cx.clone(), may_close.clone());
    seen.borrow_mut().while_making = Some(Box::new(move || {
        *answer.borrow_mut() = Some(closing.update(&mut app, |v, cx| v.ready_to_close(cx)));
    }));

    click(cx, "message-0");
    assert_eq!(*may_close.borrow(), Some(false), "not while the web view is being made");
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (1, 1), "made, and let go right away");
    assert!(cx.windows().is_empty(), "then the window closed by itself");
}

/// Review: a web view that never comes (a broken WebView2) must not keep the window open
/// for ever. After a few seconds the window closes without it.
#[gpui::test]
fn a_window_does_not_wait_for_ever_for_a_web_view_that_does_not_come(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail_and_trash());
    view.update_in(cx, |v, window, _| {
        v.web = super::super::web::Web::Starting;
        v.web_window = Some(window.window_handle());
    });
    assert!(!view.update(cx, |v, cx| v.ready_to_close(cx)));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "still waiting");
    cx.executor().advance_clock(super::super::web::WAIT_FOR_WEB_BEFORE_CLOSING + Duration::from_millis(100));
    cx.run_until_parked();
    assert!(cx.windows().is_empty(), "closed without the web view");
}

/// Review: Ctrl+Q while a web view is being made. The app waits that fraction of a second,
/// in the main window and in a one-mail window, and stops when every web view is gone.
#[gpui::test]
fn quit_waits_for_a_web_view_that_is_being_made(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let (view, _rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, SHOP_MAIL).unwrap();
    let (quitting, mut app) = (view.clone(), cx.cx.clone());
    seen.borrow_mut().while_making = Some(Box::new(move || {
        quitting.update(&mut app, |v, cx| v.quit_app(cx));
        assert!(!quitting.read_with(&app, |v, _| v.has_quit), "not yet: the web view is still being made");
    }));
    click(cx, "message-0");
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (1, 1));
    assert!(view.read_with(cx, |v, _| v.has_quit), "stopped once the web view was gone");
}

#[gpui::test]
fn quit_waits_for_the_web_view_of_a_one_mail_window_too(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    let (quitting, mut app) = (view.clone(), cx.cx.clone());
    seen.borrow_mut().while_making = Some(Box::new(move || {
        quitting.update(&mut app, |v, cx| v.quit_app(cx));
        assert!(!quitting.read_with(&app, |v, _| v.has_quit), "the one-mail window is not ready");
    }));
    double_click(cx, "message-0");
    cx.run_until_parked();
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (2, 2), "both web views are gone");
    assert!(view.read_with(cx, |v, _| v.has_quit));
}

/// Review: Ctrl+Q pressed in a one-mail window skipped that very window (it cannot be
/// reached while it handles the key), so its reply was not kept and its web view not let go.
#[gpui::test]
fn quit_pressed_in_a_one_mail_window_closes_that_window_properly_too(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    cx.update(|_, cx| crate::view::set_main_window(&view, cx));
    double_click(cx, "message-0");
    let (_, reader) = view.read_with(cx, |v, _| v.reader_windows()[0]);
    let mut own = VisualTestContext::from_window(reader.into(), cx);
    own.run_until_parked();
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (2, 0));

    own.update(|_, cx| crate::view::quit_from_anywhere(cx));
    cx.run_until_parked();
    assert_eq!(seen.borrow().dropped, 2, "both web views were let go");
    assert!(view.read_with(cx, |v, _| v.has_quit));
}

/// The app is stopped from outside while a web view is being made: nothing can wait, it is dropped.
#[gpui::test]
fn a_web_view_that_is_ready_after_the_app_was_told_to_stop_is_dropped(cx: &mut TestAppContext) {
    let store = store_with_mail_and_trash();
    let (view, _rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, SHOP_MAIL).unwrap();
    let (closing, mut app) = (view.clone(), cx.cx.clone());
    seen.borrow_mut().while_making = Some(Box::new(move || closing.update(&mut app, |v, cx| v.before_quit(cx))));

    click(cx, "message-0");
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (1, 1));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 1, "no second web view");
    assert_eq!(drawn(cx, &["body-text", "page-slot"]), vec!["body-text"]);
}

/// Review of the fix above: Esc in a one-mail window, a mail that is deleted there, and
/// Ctrl+Q closed windows with the web view still alive.
#[gpui::test]
fn quitting_and_a_one_mail_window_that_closes_itself_let_go_of_their_web_views(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, _, _) = open_shop_mail(cx);
    double_click(cx, "message-0");
    let (_, reader) = view.read_with(cx, |v, _| v.reader_windows()[0]);
    let mut own = VisualTestContext::from_window(reader.into(), cx);
    own.run_until_parked();
    assert_eq!((seen.borrow().asked, seen.borrow().dropped), (2, 0), "the main window and the one-mail window");

    own.simulate_keystrokes("escape");
    own.run_until_parked();
    assert_eq!(cx.windows().len(), 1);
    assert_eq!(seen.borrow().dropped, 1, "Esc lets go of the web view of the window it closes");

    double_click(cx, "message-0");
    cx.run_until_parked();
    assert_eq!((seen.borrow().asked, cx.windows().len()), (3, 2));
    view.update(cx, |v, cx| v.before_quit(cx));
    cx.run_until_parked();
    assert_eq!(seen.borrow().dropped, 3, "at quit every web view is gone before the windows are");
    assert_eq!(cx.windows().len(), 1);
}

#[gpui::test]
fn a_text_mail_and_a_window_without_web_views_use_the_clean_view(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, _rec, cx) = open_with(cx, store.clone());
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    store.save_body(first, SHOP_MAIL).unwrap();
    store.save_body(second, RAW_WITH_ATTACHMENT).unwrap();

    // No web views (Linux, or RUSTLE_NO_WEBVIEW): the mail is text, and there is no switch.
    click(cx, "message-0");
    assert_eq!(drawn(cx, &["body-text", "page-slot", "look-switch", "look-failed"]), vec!["body-text"]);

    // With web views: a mail that is plain text never starts one.
    click(cx, "message-1");
    let seen = fake_web(&view, cx);
    cx.run_until_parked();
    assert_eq!(drawn(cx, &["body-text", "page-slot", "look-switch"]), vec!["body-text"]);
    assert_eq!(seen.borrow().asked, 0);
    click(cx, "message-0");
    assert_eq!(drawn(cx, &["body-text", "page-slot", "look-switch"]), vec!["page-slot", "look-switch"]);
    assert_eq!(seen.borrow().asked, 1);

    // Back on the text mail the web view is out of sight.
    click(cx, "message-1");
    assert!(!seen.borrow().visible);
    assert_eq!(drawn(cx, &["body-text", "page-slot"]), vec!["body-text"]);
}

/// Jeroen let Claude pick how mail is shown: the original look, with the clean view one click away.
#[gpui::test]
fn the_switch_on_a_mail_and_the_setting_choose_the_look(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = SettingsFile(Some(dir.path().join("settings.json")));
    let (view, _rec, cx, seen, first, _) = open_shop_mail(cx);
    view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
    cx.run_until_parked();
    assert!(seen.borrow().visible);

    // Clean on this mail: its text, in the window's own font. The switch stays.
    click(cx, "look-clean");
    assert_eq!(drawn(cx, &["look-switch", "body-text", "page-slot"]), vec!["look-switch", "body-text"]);
    assert!(!seen.borrow().visible);
    view.read_with(cx, |v, _| assert_eq!(v.look_of(first), MailLook::Clean));

    // That was for this mail only: the next one is in the original look, this one stays clean.
    click(cx, "message-1");
    assert!(seen.borrow().visible && cx.debug_bounds("body-text").is_none());
    click(cx, "message-0");
    assert!(!seen.borrow().visible && cx.debug_bounds("body-text").is_some());
    click(cx, "look-original");
    assert!(seen.borrow().visible && cx.debug_bounds("body-text").is_none());

    // The setting is for all mail, also the one that had its own choice, and it is saved.
    open_settings_dialog(&view, cx);
    pick(cx, "look-clean-default");
    assert_eq!(file.load().mail_look, MailLook::Clean);
    cx.simulate_keystrokes("escape");
    assert!(!seen.borrow().visible);
    assert_eq!(drawn(cx, &["body-text", "page-slot"]), vec!["body-text"]);
    click(cx, "message-1");
    assert_eq!(drawn(cx, &["body-text", "page-slot"]), vec!["body-text"]);
    assert_eq!(seen.borrow().asked, 1, "still the one web view of before");

    // A mail can still be switched to its original look.
    click(cx, "look-original");
    assert!(seen.borrow().visible && cx.debug_bounds("page-slot").is_some());
}

/// With "Clean view" as the setting, no web view is started until a mail asks for one.
#[gpui::test]
fn the_clean_setting_starts_no_web_view(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    view.update(cx, |v, cx| v.apply_settings(Settings { mail_look: MailLook::Clean, ..Settings::default() }, cx));
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(first, SHOP_MAIL).unwrap();
    click(cx, "message-0");
    assert_eq!(seen.borrow().asked, 0);
    assert_eq!(drawn(cx, &["look-switch", "body-text", "page-slot"]), vec!["look-switch", "body-text"]);
    assert!(fetches(&rec).is_empty());
    // The clean view asks only for the picture it shows.
    click(cx, "show-pictures");
    assert_eq!(fetches(&rec), vec![Command::FetchImages { message: first, urls: vec![LOGO.into()] }]);

    // The page shows one more; pictures were allowed for this mail, so it is asked for now.
    click(cx, "look-original");
    assert_eq!(seen.borrow().asked, 1);
    assert!(seen.borrow().visible && cx.debug_bounds("page-slot").is_some());
    assert_eq!(fetches(&rec), vec![Command::FetchImages { message: first, urls: vec![LOGO.into(), SMALL.into()] }]);
}

#[gpui::test]
fn a_trusted_sender_still_applies_to_original_images_after_auto_read(cx: &mut TestAppContext) {
    let store = store_with_mail_from("orders@soup.example");
    store.allow_pictures_from("orders@soup.example").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let _seen = fake_web(&view, cx);
    view.update(cx, |v, cx| v.apply_settings(Settings { mail_look: MailLook::Clean, ..Settings::default() }, cx));
    click(cx, "quick-unread");
    let message = open_first_with_body(&view, cx, SHOP_MAIL);
    assert_eq!(fetches(&rec), vec![Command::FetchImages { message, urls: vec![LOGO.into()] }]);
    super::reading::acknowledge_read(&view, &rec, cx);
    let _ = fetches(&rec);
    click(cx, "look-original");
    assert_eq!(fetches(&rec), vec![Command::FetchImages { message, urls: vec![LOGO.into(), SMALL.into()] }]);
    assert!(cx.debug_bounds("pictures-bar").is_none());
}

/// The web view lies on top of everything the window draws. It is taken away while a
/// menu or a dialog is open, or the mail is not what the window shows.
#[gpui::test]
fn the_web_view_is_out_of_sight_while_something_covers_the_mail(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, ..) = open_shop_mail(cx);
    let visible = |seen: &Rc<RefCell<Seen>>| seen.borrow().visible;
    assert!(visible(&seen));

    // A right-click menu: the card stays where it is, empty for the moment.
    right_click(cx, "message-0");
    assert!(cx.debug_bounds("context-menu").is_some());
    assert!(!visible(&seen));
    assert_eq!(drawn(cx, &["page-slot", "body-text"]), vec!["page-slot"]);
    cx.simulate_keystrokes("escape");
    assert!(visible(&seen));

    open_settings_dialog(&view, cx);
    assert!(!visible(&seen));
    cx.simulate_keystrokes("escape");
    assert!(visible(&seen));

    // The list of keys (?) and the list of problems lie over the mail too.
    cx.simulate_keystrokes("?");
    assert!(cx.debug_bounds("key-list").is_some());
    assert!(!visible(&seen));
    cx.simulate_keystrokes("escape");
    assert!(visible(&seen));
    view.update(cx, |v, cx| {
        v.notices_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!visible(&seen));
    view.update(cx, |v, cx| {
        v.notices_open = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(visible(&seen));

    // Another screen, and back.
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    cx.run_until_parked();
    assert!(!visible(&seen));
    view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
    cx.run_until_parked();
    assert!(visible(&seen));
    assert_eq!(seen.borrow().placed, Some(slot(cx)));

    // Several mails selected: the pane shows their count, not a mail.
    cx.simulate_keystrokes("ctrl-a");
    assert!(cx.debug_bounds("selection-count").is_some());
    assert!(!visible(&seen));
    cx.simulate_keystrokes("escape");
    assert!(visible(&seen));

    // A reply is written in the place of the mail.
    click(cx, "reply");
    assert!(compose_of(&view, cx).is_some());
    assert!(!visible(&seen));
    assert!(cx.debug_bounds("page-slot").is_none());
    assert_eq!(seen.borrow().loads.len(), 1, "none of this loaded the page again");
}

/// The page can do nothing by itself. A click on a link comes to Rustle, which opens web
/// and mail addresses and nothing else.
#[gpui::test]
fn a_click_on_a_link_in_the_page_is_handled_by_rustle(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, ..) = open_shop_mail(cx);
    let links = seen.borrow().links.clone().expect("the web view got a way to report clicks");
    for no in ["javascript:alert(1)", "file:///C:/Windows/system32/calc.exe", "ms-settings:privacy", "about:blank"] {
        links.try_send(FromPage::Clicked(no.to_string())).unwrap();
    }
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_none());
    view.read_with(cx, |v, _| assert!(!matches!(v.state.status, Status::Error(_)), "nothing was tried"));

    links.try_send(FromPage::Clicked("mailto:help@soup.example?subject=Order".to_string())).unwrap();
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("a mail link starts a new message");
    assert_eq!(compose.read_with(cx, |c, cx| c.to_text(cx)), "help@soup.example");
    assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx).subject), "Order");
    let clears = seen.borrow().clears;
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(seen.borrow().clears, clears);
    assert!(!seen.borrow().visible);
}

/// A computer without the web view (WebView2 missing): mail is shown in the clean view,
/// with a line that says why, and it is not tried again for every mail.
#[gpui::test]
fn without_a_working_web_view_mail_is_shown_in_the_clean_view(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    let seen = fake_web(&view, cx);
    seen.borrow_mut().fail = Some("WebView2 is not installed".into());
    let (first, second) = view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id));
    store.save_body(first, SHOP_MAIL).unwrap();
    store.save_body(second, SHOP_MAIL).unwrap();
    click(cx, "message-0");
    assert_eq!(drawn(cx, &["body-text", "look-failed", "look-switch", "page-slot"]), vec!["body-text", "look-failed"]);
    click(cx, "message-1");
    assert_eq!(drawn(cx, &["body-text", "look-failed", "page-slot"]), vec!["body-text", "look-failed"]);
    assert_eq!(seen.borrow().asked, 1);
    view.read_with(cx, |v, _| assert!(!matches!(v.state.status, Status::Error(_))));
    // Only the pictures the clean view shows are asked for.
    click(cx, "show-pictures");
    assert_eq!(fetches(&rec), vec![Command::FetchImages { message: second, urls: vec![LOGO.into()] }]);
}

/// The page follows the text size of the window, and a mail in its own window gets a
/// web view of its own.
#[gpui::test]
fn the_page_follows_the_text_size_and_works_in_a_mail_window(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, first, _) = open_shop_mail(cx);
    view.update(cx, |v, cx| {
        v.apply_settings(Settings { text_size: crate::settings::TextSize::Large, ..Settings::default() }, cx)
    });
    cx.run_until_parked();
    assert_eq!(seen.borrow().zoom, 18. / 16.);
    cx.simulate_keystrokes("ctrl-=");
    assert_eq!(seen.borrow().zoom, f64::from(18. / 16. * 1.1_f32), "the mail zoom comes on top");
    cx.simulate_keystrokes("ctrl-0");
    assert_eq!(seen.borrow().zoom, 18. / 16.);

    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    assert_eq!(windows.len(), 1);
    let (id, reader, reader_cx) = &mut windows[0];
    reader_cx.run_until_parked();
    assert_eq!(*id, first);
    assert_eq!(seen.borrow().asked, 2, "the mail's own window has its own web view");
    assert_eq!(drawn(reader_cx, &["page-slot", "look-switch", "body-text"]), vec!["page-slot", "look-switch"]);
    assert_eq!(seen.borrow().placed, Some(slot(reader_cx)), "placed in the mail's own window");

    // Clean in that window does not change the main window.
    click(reader_cx, "look-clean");
    assert!(reader_cx.debug_bounds("body-text").is_some());
    reader.read_with(reader_cx, |v, _| assert_eq!(v.look_of(first), MailLook::Clean));
    view.read_with(cx, |v, _| assert_eq!(v.look_of(first), MailLook::Original));
}

/// Review: a one-mail window whose mail was deleted had cut its link to the main window.
/// When it then waited for its web view, Ctrl+Q waited for ever for word from it.
#[gpui::test]
fn quit_hears_from_a_one_mail_window_that_already_reported_its_mail_gone(cx: &mut TestAppContext) {
    let (view, _rec, cx, _seen, _, _) = open_shop_mail(cx);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (id, reader, own) = &mut windows[0];
    reader.update_in(own, |r, window, cx| {
        r.web = super::super::web::Web::Starting;
        r.web_window = Some(window.window_handle());
        assert!(r.state.removed_elsewhere(&[*id]));
        r.tell_main_when_gone(cx);
    });
    own.run_until_parked();

    view.update(cx, |v, cx| v.quit_app(cx));
    cx.run_until_parked();
    assert!(!view.read_with(cx, |v, _| v.has_quit), "the one-mail window still waits for its web view");
    cx.executor().advance_clock(super::super::web::WAIT_FOR_WEB_BEFORE_CLOSING + Duration::from_millis(100));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.has_quit), "it closed, said so, and the app stopped");
}

/// Review: a window that waits for its web view before it closes can still be typed in.
/// What was typed in a reply in those seconds was not in the draft.
#[gpui::test]
fn a_reply_typed_while_the_window_waits_to_close_is_kept(cx: &mut TestAppContext) {
    let (view, _rec, cx, _seen, _, _) = open_shop_mail(cx);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    click(own, "reply");
    own.simulate_input("First part.");
    reader.update_in(own, |r, window, cx| {
        r.web = super::super::web::Web::Starting;
        r.web_window = Some(window.window_handle());
        r.keep_draft(cx);
        assert!(!r.ready_to_close(cx));
    });
    own.simulate_input(" Typed while it waited.");
    cx.executor().advance_clock(super::super::web::WAIT_FOR_WEB_BEFORE_CLOSING + Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "the one-mail window closed");
    let drafts = view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap());
    assert_eq!(drafts.len(), 1);
    assert!(drafts[0].content.body.contains("Typed while it waited."), "{:?}", drafts[0].content.body);
}

/// Jeroen, Dec 2026: the app is dark, but a mail in its original look was a white page.
/// With "Mail colours: Dark" the page gets dark colours too; switched off, it is as sent.
#[gpui::test]
fn the_dark_mail_setting_darkens_the_page(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, _first, _) = open_shop_mail(cx);
    assert!(!seen.borrow().html.contains("rustle-dark"), "off by default");

    view.update(cx, |v, cx| v.apply_settings(Settings { dark_mail: true, ..Settings::default() }, cx));
    cx.run_until_parked();
    {
        let seen = seen.borrow();
        assert!(seen.html.contains("id=\"rustle-dark\""), "{}", seen.html);
        assert!(seen.html.contains("<h1>Thanks for your order</h1>"));
        assert_eq!(seen.loads.len(), 2, "the page is loaded again, once");
    }
    click(cx, "message-1");
    click(cx, "message-0");
    assert!(seen.borrow().html.contains("rustle-dark"));

    // With the light colours the mail is shown as sent: it already fits.
    view.update(cx, |v, cx| {
        v.apply_settings(
            Settings { dark_mail: true, appearance: crate::settings::Appearance::Light, ..Settings::default() },
            cx,
        )
    });
    cx.run_until_parked();
    assert!(!seen.borrow().html.contains("rustle-dark"));
    view.update(cx, |v, cx| v.apply_settings(Settings { dark_mail: true, ..Settings::default() }, cx));
    cx.run_until_parked();
    assert!(seen.borrow().html.contains("rustle-dark"));

    view.update(cx, |v, cx| v.apply_settings(Settings::default(), cx));
    cx.run_until_parked();
    assert!(!seen.borrow().html.contains("rustle-dark"));
}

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

/// Jeroen, Dec 2026: the mouse on a link in the page shows where it goes, in a box the
/// web view draws (GPUI cannot draw over it). Mail and web links say so; a link that
/// leads nowhere has no box, and the box goes when the mouse leaves the link.
#[gpui::test]
fn the_link_under_the_mouse_in_the_page_gets_a_box(cx: &mut TestAppContext) {
    let (_view, _rec, cx, seen, ..) = open_shop_mail(cx);
    let links = seen.borrow().links.clone().expect("the web view got a way to report links");
    let last = |seen: &Rc<RefCell<Seen>>| seen.borrow().tips.last().cloned().flatten();

    links.try_send(FromPage::Hovered(Some("mailto:help@soup.example".into()))).unwrap();
    cx.run_until_parked();
    let tip = last(&seen).expect("a box for the mail link");
    assert_eq!(tip.title, "Write to help@soup.example");
    assert!(!tip.warning);

    links.try_send(FromPage::Hovered(Some("https://www.soup.example/order/7".into()))).unwrap();
    cx.run_until_parked();
    let tip = last(&seen).expect("a box for the web link");
    assert_eq!((tip.title.as_str(), tip.text.as_str()), ("soup.example", "https://www.soup.example/order/7"));

    links.try_send(FromPage::Hovered(Some("http://203.0.113.9/pay".into()))).unwrap();
    cx.run_until_parked();
    let tip = last(&seen).expect("a box for the number address");
    assert!(tip.warning && tip.title.starts_with("Careful"), "{tip:?}");
    assert_ne!(tip.background, last_plain_background(), "a warning has its own colour");

    links.try_send(FromPage::Hovered(Some("javascript:alert(1)".into()))).unwrap();
    cx.run_until_parked();
    assert_eq!(seen.borrow().tips.last(), Some(&None), "no box for a link that leads nowhere");

    links.try_send(FromPage::Hovered(Some("https://www.soup.example/".into()))).unwrap();
    links.try_send(FromPage::Hovered(None)).unwrap();
    cx.run_until_parked();
    assert_eq!(seen.borrow().tips.last(), Some(&None), "the box goes when the mouse leaves the link");
}

fn last_plain_background() -> u32 {
    let tip = rustle_protocol::linktip::link_tip("https://soup.example/", &[]).unwrap();
    super::super::link_hover::web_tip(&tip).background
}

/// Jeroen, 17 Dec 2026: after Delete the next mail opened and its row had two buttons
/// less (Read aloud, Print) for a second or two, until the mail's text was loaded.
/// Print is in the row while the text loads, and a click on it then does nothing.
#[gpui::test]
fn print_stays_in_the_row_while_the_next_mail_loads(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, first, _) = open_shop_mail(cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("print").is_some());
    let third = view.read_with(cx, |v, _| v.state.messages[2].id);
    click(cx, "message-2");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!matches!(v.state.body, crate::state::BodyView::Ready(..)), "the third mail has no text yet");
        assert_eq!(v.state.selected().map(|m| m.id), Some(third));
    });
    assert!(cx.debug_bounds("print").is_some(), "Print is still there while the text loads");
    let asked = seen.borrow().asked;
    click(cx, "print");
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, asked, "nothing to print yet: no print window");
    assert_ne!(first, third);
}

#[gpui::test]
fn print_blocks_flagged_images_and_closes_when_locked_and_svg_never_reaches_web(cx: &mut TestAppContext) {
    use rustle_storage::{KeySlot, MemorySlot, Vault};
    let (view, rec, cx, seen, first, _) = open_shop_mail(cx);
    // SVG bytes disguised as image/png must never reach the web view or print pane.
    click(cx, "show-pictures");
    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";
    view.read_with(cx, |v, _| {
        v.state.store().save_web_image(LOGO, "image/png", svg).unwrap();
        v.state.store().save_web_image(SMALL, "image/png", &crate::scan::tests::eicar()).unwrap();
    });
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    assert_eq!(
        seen.borrow().loads.last().map(|l| &l.1),
        Some(&Vec::<String>::new()),
        "SVG and EICAR-flagged images must never be served to the web view"
    );

    // Print must also exclude SVG and flagged images.
    click(cx, "print");
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2, "print window opened");
    assert_eq!(
        seen.borrow().loads.last().map(|l| &l.1),
        Some(&Vec::<String>::new()),
        "print page must enforce picture_allowed and images::drawable"
    );

    // Locking closes the print window too (no decrypted mail left open on screen).
    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    let password = format!("{:?}-made-up", std::time::Instant::now());
    Vault::new(&*slot).set_password(&key, &password).unwrap();
    view.update(cx, |v, cx| {
        v.away.away.probes = crate::away::Probes::NONE;
        v.use_security(Some(crate::lock::Security { slot, key }), cx);
        v.lock_now(crate::away::Why::Asked, cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "print window closed on lock");
}

#[gpui::test]
fn web_view_hides_behind_password_dialog_and_snoozed_list(cx: &mut TestAppContext) {
    use rustle_storage::{KeySlot, MemorySlot, Vault};
    let (view, _rec, cx, seen, ..) = open_shop_mail(cx);
    assert!(seen.borrow().visible);

    view.update(cx, |v, cx| {
        v.show_snoozed = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(!seen.borrow().visible, "web view must hide behind Snoozed list");
    view.update(cx, |v, cx| {
        v.show_snoozed = false;
        cx.notify();
    });
    cx.run_until_parked();
    assert!(seen.borrow().visible);

    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    view.update(cx, |v, cx| {
        v.use_security(Some(crate::lock::Security { slot, key }), cx);
        v.ask_password(crate::lock::PasswordAsk::Set, cx);
    });
    cx.run_until_parked();
    assert!(!seen.borrow().visible, "web view must hide behind PasswordDialog");
}

/// Codex review of PR 151: the web view is a window of its own over GPUI, so it covered
/// the update card in the corner and its buttons. It now stops short of the card.
#[gpui::test]
fn the_web_view_leaves_room_for_the_update_card(cx: &mut TestAppContext) {
    let (_view, rec, cx, seen, _, _) = open_shop_mail(cx);
    let before = seen.borrow().placed.expect("placed");
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    let card = cx.debug_bounds("update-card").expect("the card shows");
    let (x, y, w, h) = seen.borrow().placed.expect("still placed");
    assert!(seen.borrow().visible, "the mail stays visible");
    assert!(y + h <= f32::from(card.top()), "the web view ends above the card: {y}+{h} vs {:?}", card.top());
    assert_eq!((x, y, w), (before.0, before.1, before.2), "only the height changes");

    click(cx, "update-card-later");
    assert_eq!(seen.borrow().placed, Some(before), "Later gives the room back");
}

#[gpui::test]
fn short_window_with_update_card_keeps_page_slot_usable(cx: &mut TestAppContext) {
    let (_view, rec, cx, seen, _, _) = open_shop_mail(cx);
    cx.simulate_resize(gpui::size(px(900.), px(420.)));
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    let (_, _, _, h) = seen.borrow().placed.expect("still placed in short window");
    assert!(h >= 80.0, "page-slot must keep at least 80px height in short windows, got {h}");
}

#[gpui::test]
fn print_waits_for_an_approved_download_before_making_its_snapshot(cx: &mut TestAppContext) {
    let (view, rec, cx, seen, first, _) = open_shop_mail(cx);
    click(cx, "show-pictures");
    view.update(cx, |v, _| v.state.status = Status::Idle);
    click(cx, "print");
    assert_eq!(seen.borrow().asked, 1);
    view.read_with(cx, |v, _| assert_eq!(v.pending_print, Some(first)));
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 2);
    view.read_with(cx, |v, _| {
        assert_eq!(v.pending_print, None);
        assert_eq!(v.state.status, Status::Ok("Ready".into()));
    });
}

#[gpui::test]
fn print_waits_for_both_requests_when_switching_to_original(cx: &mut TestAppContext) {
    let (view, rec, cx, seen, first, _) = open_shop_mail(cx);
    click(cx, "look-clean");
    click(cx, "show-pictures");
    click(cx, "look-original");
    assert_eq!(fetches(&rec).len(), 2);
    view.update(cx, |v, _| v.state.status = Status::Ok("Synced".into()));
    click(cx, "print");
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 1, "the second request is still in flight");

    view.read_with(cx, |v, _| v.state.store().save_web_image(LOGO, "image/png", TINY_PNG).unwrap());
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 2);
    assert_eq!(seen.borrow().loads.last().unwrap().1, vec![rustle_protocol::original::picture_address(LOGO)]);
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Synced".into())));
}

#[gpui::test]
fn printing_waits_for_a_scheduled_scan_retry(cx: &mut TestAppContext) {
    use super::super::picture_check::Check;

    let (view, rec, cx, seen, first, _) = open_shop_mail(cx);
    click(cx, "show-pictures");
    view.read_with(cx, |v, _| v.state.store().save_web_image(LOGO, "image/png", TINY_PNG).unwrap());
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        let data = v.state.pictures[LOGO].data.clone();
        v.picture_answered((LOGO.into(), data, Some(Check::Refused(None))), cx);
    });
    cx.run_until_parked();
    click(cx, "print");
    assert_eq!(seen.borrow().asked, 1);
    view.read_with(cx, |v, _| assert!(matches!(v.state.status, Status::Error(_))));
    cx.executor().advance_clock(Duration::from_secs(11));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 2);
    assert_eq!(seen.borrow().loads.last().unwrap().1, vec![rustle_protocol::original::picture_address(LOGO)]);
}

#[gpui::test]
fn repeated_scan_timeouts_still_print_the_text_once_without_the_picture(cx: &mut TestAppContext) {
    use super::super::picture_check::Check;

    let (view, rec, cx, seen, first, _) = open_shop_mail(cx);
    click(cx, "show-pictures");
    view.read_with(cx, |v, _| v.state.store().save_web_image(LOGO, "image/png", TINY_PNG).unwrap());
    rec.events.try_send(Event::ImagesReady { message: first }).unwrap();
    cx.run_until_parked();
    let data = view.read_with(cx, |v, _| v.state.pictures[LOGO].data.clone());
    view.update(cx, |v, cx| v.picture_answered((LOGO.into(), data.clone(), Some(Check::Refused(None))), cx));
    cx.run_until_parked();
    click(cx, "print");
    // Simulate a slow retry instead of letting the synchronous test scanner answer it.
    view.update(cx, |v, cx| v.picture_answered((LOGO.into(), data.clone(), Some(Check::Running)), cx));
    cx.executor().advance_clock(Duration::from_secs(12));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 1);
    view.update(cx, |v, cx| v.picture_answered((LOGO.into(), data, Some(Check::Refused(None))), cx));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(9));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 2);
    assert!(seen.borrow().html.contains("Thanks for your order"));
    assert!(seen.borrow().loads.last().unwrap().1.is_empty());
    view.read_with(cx, |v, _| assert_eq!(v.pending_print, None));
    cx.executor().advance_clock(Duration::from_secs(12));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 2, "a later successful retry cannot print again");
}

#[gpui::test]
fn leaving_the_mail_cancels_the_print_deadline(cx: &mut TestAppContext) {
    let (view, _rec, cx, seen, _, second) = open_shop_mail(cx);
    click(cx, "show-pictures");
    click(cx, "print");
    click(cx, "message-1");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.reading().unwrap().id, second);
        assert!(v.pending_print.is_none() && v.print_timer.is_none());
    });
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(seen.borrow().asked, 1);
}
