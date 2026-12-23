//! The one-row top bar (see `view/top_bar.rs`): icon, switch, search, buttons and,
//! where Rustle draws its own title bar, the window buttons. From "Pick 8A" on: in a
//! window too narrow for the words, the row shows icons only.

use crate::settings::TextSize;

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

/// Every button at once. The test's letters are wider than real ones, so the words are
/// checked 50 px above half a screen: with a real font the same row shows them in 960.
#[gpui::test]
fn app3_the_row_fits_with_drafts_outbox_and_snoozed(cx: &mut TestAppContext) {
    row_fits(cx, 1010., true, true, &["snoozed-button", "drafts-button", "outbox-button"]);
}

// Pick 8A: icons only where the words no longer fit. Nothing may lie under the window
// buttons, at the narrowest window and every text size.

/// What the row holds besides the icon, the switch, Sync, Settings and Activity.
#[derive(Debug, Clone, Copy)]
struct Row {
    screen: Screen,
    /// How many of each wait: snoozed, drafts, in the Outbox.
    waiting: usize,
    /// The activity log is open, so its button says "Hide activity".
    log_open: bool,
    text: TextSize,
}

const PLAIN: Row = Row { screen: Screen::Mail, waiting: 0, log_open: false, text: TextSize::Normal };

/// The parts that can show words.
const WORDED: [&str; 10] = [
    "screen-mail",
    "screen-calendar",
    "screen-contacts",
    "new-message",
    "snoozed-button",
    "drafts-button",
    "outbox-button",
    "sync",
    "settings-button",
    "activity",
];

/// The name of the part's words in the tests.
fn words_of(part: &str) -> &'static str {
    format!("{part}-words").leak()
}

/// The main window with Rustle's own title bar and `row` in it.
fn show(cx: &mut TestAppContext, row: Row) -> (Entity<MailView>, &mut VisualTestContext) {
    let (view, cx) = open(cx);
    view.update(cx, |v, cx| {
        v.own_title_bar = true;
        v.settings.text_size = row.text;
        v.layout.show_activity = row.log_open;
        cx.notify();
    });
    cx.run_until_parked();
    if row.screen == Screen::Calendar {
        click(cx, "screen-calendar");
    }
    if row.waiting > 0 {
        view.update(cx, |v, cx| {
            let store = v.state.store().clone();
            let account = store.list_accounts().unwrap()[0].id;
            let draft = rustle_domain::DraftContent { subject: "Unfinished".into(), ..Default::default() };
            store.save_draft(None, account, &draft).unwrap();
            let queued = rustle_domain::OutgoingDraft { to: vec!["a@example.org".into()], ..Default::default() };
            store.outbox_add(account, &queued, None).unwrap();
            store.snooze(&[v.state.messages[0].id], i64::MAX / 2).unwrap();
            v.drafts = vec![store.list_drafts().unwrap()[0].clone(); row.waiting];
            v.outbox = vec![store.outbox_list().unwrap()[0].clone(); row.waiting];
            v.snoozed = vec![store.snoozed().unwrap()[0].clone(); row.waiting];
            cx.notify();
        });
        cx.run_until_parked();
    }
    (view, cx)
}

fn resize(cx: &mut VisualTestContext, w: f32) {
    cx.simulate_resize(gpui::size(px(w), px(420.)));
    cx.run_until_parked();
}

/// The parts of the row, left to right.
fn parts(row: Row) -> Vec<&'static str> {
    let mut parts = vec!["app-icon", "screen-mail", "screen-calendar", "screen-contacts"];
    parts.push(if row.screen == Screen::Mail { "search" } else { "new-message" });
    if row.waiting > 0 {
        parts.extend(["snoozed-button", "drafts-button", "outbox-button"]);
    }
    parts.extend(["sync", "settings-button", "activity"]);
    parts
}

/// Every part is drawn, beside its neighbour and clear of the window buttons.
fn assert_fits(cx: &mut VisualTestContext, w: f32, row: Row) {
    let mut right = px(0.);
    for name in parts(row) {
        let b = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} not drawn: {w} {row:?}"));
        assert!(b.left() >= right, "{name} lies on its neighbour: {w} {row:?}");
        right = b.right();
    }
    let buttons = cx.debug_bounds("window-minimise").expect("minimise").left();
    assert!(right <= buttons, "under the window buttons: {right:?} {buttons:?} at {w} {row:?}");
}

/// Whether the row shows words: all of its parts do, or none.
fn worded(cx: &mut VisualTestContext, row: Row) -> bool {
    let shown: Vec<bool> = parts(row)
        .iter()
        .filter(|name| WORDED.contains(name))
        .map(|name| cx.debug_bounds(words_of(name)).is_some())
        .collect();
    assert!(shown.iter().all(|s| *s == shown[0]), "words on all of them or none: {shown:?} {row:?}");
    shown[0]
}

/// The narrowest window the app allows, two common halves of a screen, and every text
/// size, with and without the extra buttons.
#[gpui::test]
fn nothing_lies_under_the_window_buttons_at_any_text_size(cx: &mut TestAppContext) {
    for text in TextSize::ALL {
        for row in [
            Row { text, ..PLAIN },
            Row { text, waiting: 1, log_open: true, ..PLAIN },
            Row { text, screen: Screen::Calendar, ..PLAIN },
            Row { text, screen: Screen::Calendar, waiting: 9, log_open: true },
        ] {
            let (_view, cx) = show(cx, row);
            for w in [crate::window_place::MIN_W, 768., 960.] {
                resize(cx, w);
                assert_fits(cx, w, row);
                worded(cx, row);
            }
        }
    }
}

/// Three digits on all three counts, at the narrowest window: up to Large it still fits.
#[gpui::test]
fn long_counts_fit_the_narrowest_window(cx: &mut TestAppContext) {
    for text in [TextSize::Small, TextSize::Normal, TextSize::Large] {
        let row = Row { text, waiting: 999, screen: Screen::Calendar, log_open: true };
        let (_view, cx) = show(cx, row);
        resize(cx, crate::window_place::MIN_W);
        assert_fits(cx, crate::window_place::MIN_W, row);
    }
}

/// The words stay until the row is really full, whatever is in it: at the last width
/// with words the search box is as narrow as it goes (without one, hardly any room is
/// left over), and one pixel less shows the icons.
#[gpui::test]
fn the_words_go_only_when_they_no_longer_fit(cx: &mut TestAppContext) {
    let mut switch_points = Vec::new();
    for row in [
        PLAIN,
        Row { log_open: true, ..PLAIN },
        Row { waiting: 1, ..PLAIN },
        Row { waiting: 100, ..PLAIN },
        Row { text: TextSize::ExtraLarge, ..PLAIN },
        Row { screen: Screen::Calendar, ..PLAIN },
    ] {
        let (_view, cx) = show(cx, row);
        let (mut icons, mut words) = (640., 2400.);
        resize(cx, words);
        assert!(worded(cx, row), "words in a wide window: {row:?}");
        resize(cx, icons);
        assert!(!worded(cx, row), "icons in the narrowest window: {row:?}");
        while words - icons > 1. {
            let mid = f32::floor((icons + words) / 2.);
            resize(cx, mid);
            if worded(cx, row) {
                words = mid;
            } else {
                icons = mid;
            }
        }
        resize(cx, words);
        assert!(worded(cx, row), "{words} {row:?}");
        assert_fits(cx, words, row);
        // Room that is left over, beyond rounding.
        let scale = row.text.base_px() / 16.;
        let slack = 30.;
        if row.screen == Screen::Mail {
            let search = width(cx, "search");
            assert!(search <= 44. * scale + slack, "words went too early: search {search} at {words} {row:?}");
        } else {
            let gap =
                cx.debug_bounds("new-message").unwrap().left() - cx.debug_bounds("screen-contacts").unwrap().right();
            assert!(f32::from(gap) <= slack, "words went too early: gap {gap:?} at {words} {row:?}");
        }
        // The same window again, coming from the other side: no memory, no flicker.
        resize(cx, icons);
        assert!(!worded(cx, row), "{icons} {row:?}");
        assert_fits(cx, icons, row);
        resize(cx, words);
        assert!(worded(cx, row), "{words} {row:?}");
        switch_points.push(words);
    }
    // More in the row, or bigger text: the words go sooner.
    let plain = switch_points[0];
    assert!(switch_points[1..5].iter().all(|at| *at > plain), "{switch_points:?}");
}

/// Icons only: hover shows the word, and a click does what it did.
#[gpui::test]
fn an_icon_says_its_word_on_hover_and_still_works(cx: &mut TestAppContext) {
    let row = Row { waiting: 1, ..PLAIN };
    let (view, cx) = show(cx, row);
    resize(cx, crate::window_place::MIN_W);
    assert!(!worded(cx, row));
    for (part, tip) in [
        ("screen-calendar", "bar-tip-Calendar"),
        ("snoozed-button", "bar-tip-Snoozed"),
        ("drafts-button", "bar-tip-Drafts"),
        ("outbox-button", "bar-tip-Outbox"),
        ("settings-button", "bar-tip-Settings"),
    ] {
        let at = center(cx, part);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds(tip).is_some(), "{tip} under {part}");
        cx.simulate_mouse_move(gpui::point(px(300.), px(300.)), None, Modifiers::none());
        cx.run_until_parked();
    }
    click(cx, "screen-calendar");
    view.read_with(cx, |v, _| assert_eq!(v.screen, Screen::Calendar));
    assert!(cx.debug_bounds("new-message").is_some(), "New mail, as an icon");
    assert!(cx.debug_bounds("new-message-words").is_none());
}

/// Where the words fit, a switch part and a pill have no tip: their word is there.
#[gpui::test]
fn no_extra_tips_in_a_wide_window(cx: &mut TestAppContext) {
    let row = Row { waiting: 1, ..PLAIN };
    let (_view, cx) = show(cx, row);
    resize(cx, 1600.);
    assert!(worded(cx, row));
    for part in ["screen-calendar", "drafts-button"] {
        let at = center(cx, part);
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("bar-tip").is_none(), "{part}");
    }
}
