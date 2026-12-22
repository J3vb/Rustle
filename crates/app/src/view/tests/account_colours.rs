//! A colour per account: picked in the account window, shown in the folder list and All inboxes.

use super::*;
use crate::account_colour::AccountColour;
use crate::theme::Theme;

const HOME: rustle_domain::AccountId = rustle_domain::AccountId(1);
const WORK: rustle_domain::AccountId = rustle_domain::AccountId(2);

fn colours(view: &Entity<MailView>, cx: &mut VisualTestContext) -> (AccountColour, AccountColour) {
    view.read_with(cx, |v, _| (v.account_colour(HOME), v.account_colour(WORK)))
}

#[gpui::test]
fn a_colour_picked_in_the_account_window_is_shown_and_kept(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file)));
    assert_eq!(colours(&view, cx), (AccountColour::Amber, AccountColour::Blue));

    click(cx, "account-settings-2");
    let form = form_of(&view, cx).expect("the account window");
    assert_eq!(form.read_with(cx, |f, _| f.colour), Some(AccountColour::Blue), "the colour it has now");
    rec.take();

    click(cx, "colour-Pink");
    assert_eq!(colours(&view, cx), (AccountColour::Amber, AccountColour::Pink));
    assert_eq!(form.read_with(cx, |f, _| f.colour), Some(AccountColour::Pink));
    let kept = saved_folder_list(&view, cx).colours;
    assert_eq!(kept.of("work@example.com", 1), AccountColour::Pink);
    assert!(rec.take().is_empty(), "a colour needs no server");
    view.read_with(cx, |v, cx| {
        assert_eq!(v.contacts.read(cx).colours.of("work@example.com", 1), AccountColour::Pink);
    });
}

#[gpui::test]
fn a_saved_colour_is_there_at_the_next_start(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let store = store_with_folder_tree();
    let mut prefs = FolderPrefs::default();
    prefs.colours.choose("me@example.com", AccountColour::Green);
    prefs.save(&store).unwrap();
    let (view, _rec, cx) = open_with_layout(cx, store, LayoutFile(Some(file)));
    assert_eq!(colours(&view, cx), (AccountColour::Green, AccountColour::Blue));
}

/// Enter is also the key for "Sign in again" in this window.
#[gpui::test]
fn enter_on_a_swatch_picks_the_colour_and_does_not_sign_in(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_folder_tree());
    click(cx, "account-settings-1");
    click(cx, "colour-Red");
    rec.take();
    cx.simulate_keystrokes("tab enter");
    cx.run_until_parked();
    assert!(rec.take().is_empty(), "no sign-in was started");
    assert_eq!(colours(&view, cx).0, AccountColour::Pink, "the swatch after Red");
    assert!(form_of(&view, cx).is_some(), "the window stays open");
}

#[gpui::test]
fn mail_in_all_inboxes_has_the_fill_of_its_account(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    let fills = |view: &Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| v.state.messages.iter().map(|m| v.row_fill(m)).collect::<Vec<_>>())
    };
    click(cx, "folder-INBOX");
    assert!(fills(&view, cx).iter().all(Option::is_none), "one folder: no fill");

    click(cx, "all-inboxes");
    let found = fills(&view, cx);
    assert_eq!(found.len(), 4);
    let of = |c| Some(Theme::account_row(c));
    assert_eq!(found.iter().filter(|f| **f == of(AccountColour::Amber)).count(), 3);
    assert_eq!(found.iter().filter(|f| **f == of(AccountColour::Blue)).count(), 1);
}

/// The window of an account with its own servers is taller than a small screen.
#[gpui::test]
fn the_buttons_of_the_account_window_stay_on_a_small_screen(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_with(cx, store_with_folder_tree());
    cx.simulate_resize(gpui::size(gpui::px(1100.), gpui::px(600.)));
    click(cx, "account-settings-1");
    let cancel = cx.debug_bounds("form-cancel").expect("Cancel is drawn");
    assert!(f32::from(cancel.bottom()) <= 600., "{cancel:?}");
}
