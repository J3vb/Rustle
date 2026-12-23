//! The one-row top bar (see `view/top_bar.rs`): icon, switch, search, buttons and,
//! where Rustle draws its own title bar, the window buttons.

use super::*;

fn width(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).size.width)
}

fn own_title_bar(view: &Entity<MailView>, cx: &mut VisualTestContext) {
    view.update(cx, |v, cx| {
        v.own_title_bar = true;
        cx.notify();
    });
    cx.run_until_parked();
}

/// Jeroen's pick (AC1): one row, the icon alone and bigger, no "rustle" word.
#[gpui::test]
fn one_row_with_a_bigger_icon_and_the_screen_switch(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    let bar = cx.debug_bounds("title-bar").expect("the top row");
    assert_eq!(f32::from(bar.size.height), crate::view::top_bar::TITLE_BAR_H);
    assert_eq!(width(cx, "app-icon"), 26.0);
    let size = imagesize::blob_size(include_bytes!("../../../../../assets/icons/rustle-icon-256.png")).unwrap();
    assert_eq!((size.width, size.height), (256, 256), "drawn from the big picture, so it stays sharp");
    let icon = cx.debug_bounds("app-icon").unwrap();
    let mail = cx.debug_bounds("screen-mail").unwrap();
    assert!(icon.right() < mail.left(), "the icon, then the switch");
    for part in ["screen-mail", "screen-calendar", "screen-contacts", "search", "sync", "settings-button", "activity"] {
        let b = cx.debug_bounds(part).unwrap_or_else(|| panic!("{part} not drawn"));
        assert!(b.top() >= bar.top() && b.bottom() <= bar.bottom(), "{part} sits in the one row");
    }
}

#[gpui::test]
fn the_switch_changes_screen_and_search_shows_only_with_mail(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    assert!(cx.debug_bounds("new-message").is_some(), "New mail in the folder list");
    click(cx, "screen-calendar");
    view.read_with(cx, |v, _| assert_eq!(v.screen, Screen::Calendar));
    assert!(cx.debug_bounds("search").is_none(), "search is for mail");
    let new = cx.debug_bounds("new-message").expect("New mail moves to the top row");
    assert!(f32::from(new.bottom()) <= crate::view::top_bar::TITLE_BAR_H);
    click(cx, "screen-contacts");
    view.read_with(cx, |v, _| assert_eq!(v.screen, Screen::Contacts));
    click(cx, "screen-mail");
    view.read_with(cx, |v, _| assert_eq!(v.screen, Screen::Mail));
    assert!(cx.debug_bounds("search").is_some());
}

#[gpui::test]
fn a_button_shows_its_key_on_hover(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    assert!(cx.debug_bounds("bar-tip").is_none());
    let sync = center(cx, "sync");
    cx.simulate_mouse_move(sync, None, Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.debug_bounds("bar-tip").is_some(), "Sync and F5 show under the button");
}

#[gpui::test]
fn window_buttons_only_where_rustle_draws_the_title_bar(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |v, _| assert_eq!(v.own_title_bar, cfg!(target_os = "windows")));
    if !cfg!(target_os = "windows") {
        assert!(cx.debug_bounds("window-close").is_none(), "the system draws them");
    }
    own_title_bar(&view, cx);
    let bar = cx.debug_bounds("title-bar").unwrap();
    let (min, max, close) = (
        cx.debug_bounds("window-minimise").expect("minimise"),
        cx.debug_bounds("window-maximise").expect("maximise"),
        cx.debug_bounds("window-close").expect("close"),
    );
    assert!(min.right() <= max.left() && max.right() <= close.left(), "minimise, maximise, close");
    assert!((f32::from(close.right()) - f32::from(bar.right())).abs() < 1., "close at the right edge");
    assert_eq!(close.size.height, bar.size.height);
    let activity = cx.debug_bounds("activity").unwrap();
    assert!(activity.right() < min.left(), "the buttons of the bar stay clear of them");
}

/// A dialog dims the whole window, but the window can still be moved, made small or closed.
#[gpui::test]
fn window_buttons_stay_on_top_of_a_dialog(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    own_title_bar(&view, cx);
    assert!(cx.debug_bounds("window-drag-strip").is_none(), "nothing covers the bar: its own buttons work");
    click(cx, "settings-button");
    view.read_with(cx, |v, _| assert!(v.settings_view.is_some()));
    assert!(cx.debug_bounds("window-drag-strip").is_some(), "a strip to move the window");
    assert!(cx.debug_bounds("window-close").is_some());
    let bar = cx.debug_bounds("title-bar").unwrap();
    let dialog = cx.debug_bounds("settings-overlay").expect("settings drawn");
    assert!(dialog.top() >= bar.bottom(), "the dialog lies under the top row, clear of the strip");
}

/// Everything in the row that is not the search box, on the mail screen.
const BAR: [&str; 7] =
    ["app-icon", "screen-mail", "screen-calendar", "screen-contacts", "sync", "settings-button", "activity"];

fn at_width(cx: &mut VisualTestContext, w: f32) {
    cx.simulate_resize(gpui::size(px(w), px(700.)));
    cx.run_until_parked();
}

/// APP-3 (pick 6A): in half a screen Sync, Settings and Activity slid under the window
/// buttons. Only the search box gets narrower.
#[gpui::test]
fn app3_only_the_search_box_shrinks_in_a_narrow_window(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    own_title_bar(&view, cx);
    at_width(cx, 1600.);
    let wide: Vec<f32> = BAR.iter().map(|name| width(cx, name)).collect();
    assert_eq!(width(cx, "search"), 400.0, "as before where there is room");
    let (search, key) = (cx.debug_bounds("search").unwrap(), cx.debug_bounds("search-key").expect("the key"));
    assert!(key.top() >= search.top() && key.bottom() <= search.bottom() && key.right() <= search.right());
    // The test's letters are wider than real ones: with a real font this row fits down to
    // about 920, here to about 990.
    at_width(cx, 1000.);
    for (name, was) in BAR.iter().zip(&wide) {
        assert_eq!(width(cx, name), *was, "{name} keeps its size and words");
    }
    let buttons = cx.debug_bounds("window-minimise").expect("minimise");
    let mut right = px(0.);
    for name in [
        "app-icon",
        "screen-mail",
        "screen-calendar",
        "screen-contacts",
        "search",
        "sync",
        "settings-button",
        "activity",
    ] {
        let b = cx.debug_bounds(name).expect(name);
        assert!(b.left() >= right, "{name} does not lie on its neighbour");
        right = b.right();
    }
    assert!(right <= buttons.left(), "clear of the window buttons: {right:?} {:?}", buttons.left());
    assert!(width(cx, "search") < 400.0, "the search box gave the room");
    // The narrow box keeps its text; the printed key moves out of sight.
    let (search, key) = (cx.debug_bounds("search").unwrap(), cx.debug_bounds("search-key").expect("the key"));
    assert!(key.top() >= search.bottom() - px(1.), "gives way: {key:?} {search:?}");

    // The clear button of the narrow box still works.
    click(cx, "search");
    cx.simulate_input("hello");
    cx.run_until_parked();
    let (search, clear) = (cx.debug_bounds("search").unwrap(), cx.debug_bounds("search-empty").expect("clear"));
    assert!(clear.left() >= search.left() && clear.right() <= search.right(), "inside the box: {clear:?} {search:?}");
    click(cx, "search-empty");
    view.read_with(cx, |v, cx| assert!(v.search.read(cx).text().is_empty()));
}

/// Mail waiting in every way the row has a button for: snoozed, a draft, the Outbox.
fn something_waits(view: &Entity<MailView>, cx: &mut VisualTestContext, drafts: bool, others: bool) {
    view.update(cx, |v, cx| {
        let store = v.state.store().clone();
        let account = store.list_accounts().unwrap()[0].id;
        if drafts {
            let draft = rustle_domain::DraftContent { subject: "Unfinished".into(), ..Default::default() };
            store.save_draft(None, account, &draft).unwrap();
            v.drafts = store.list_drafts().unwrap();
        }
        if others {
            let queued = rustle_domain::OutgoingDraft { to: vec!["a@example.org".into()], ..Default::default() };
            store.outbox_add(account, &queued, None).unwrap();
            v.outbox = store.outbox_list().unwrap();
            store.snooze(&[v.state.messages[0].id], i64::MAX / 2).unwrap();
            v.snoozed = store.snoozed().unwrap();
        }
        cx.notify();
    });
    cx.run_until_parked();
}

/// With the buttons of `pills` showing, nothing in a window `w` wide lies under the
/// window buttons or on a neighbour.
fn row_fits(cx: &mut TestAppContext, w: f32, drafts: bool, others: bool, pills: &[&'static str]) {
    let (view, cx) = open(cx);
    own_title_bar(&view, cx);
    something_waits(&view, cx, drafts, others);
    at_width(cx, w);
    let mut row = vec!["app-icon", "screen-mail", "screen-calendar", "screen-contacts", "search"];
    row.extend(pills);
    row.extend(["sync", "settings-button", "activity"]);
    let mut right = px(0.);
    for name in row {
        let b = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} not drawn"));
        assert!(b.left() >= right, "{name} does not lie on its neighbour");
        right = b.right();
    }
    let buttons = cx.debug_bounds("window-minimise").expect("minimise").left();
    assert!(right <= buttons, "clear of the window buttons: {right:?} {buttons:?}");
    // Still a place to click, and its clear button fits in it.
    click(cx, "search");
    cx.simulate_input("hello");
    cx.run_until_parked();
    let (search, clear) = (cx.debug_bounds("search").unwrap(), cx.debug_bounds("search-empty").expect("clear"));
    assert!(clear.left() >= search.left() && clear.right() <= search.right(), "{clear:?} in {search:?}");
}

/// Half a 1920 screen.
#[gpui::test]
fn app3_half_a_screen_fits_with_nothing_waiting(cx: &mut TestAppContext) {
    row_fits(cx, 960., false, false, &[]);
}

#[gpui::test]
fn app3_half_a_screen_fits_with_drafts(cx: &mut TestAppContext) {
    row_fits(cx, 960., true, false, &["drafts-button"]);
}

/// Every button at once. The test's letters are wider than real ones, so this is checked
/// 50 px above half a screen: with a real font (Noto Sans) the same row fits in 960.
#[gpui::test]
fn app3_the_row_fits_with_drafts_outbox_and_snoozed(cx: &mut TestAppContext) {
    row_fits(cx, 1010., true, true, &["snoozed-button", "drafts-button", "outbox-button"]);
}
