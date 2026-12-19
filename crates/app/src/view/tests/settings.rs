//! The Settings dialog as tabs: a tab per group down the left, one group at a time, a
//! search through every tab, and keys to go from tab to tab.

use gpui::{Modifiers, TestAppContext};

use super::*;

fn settings_search(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, text: &str) {
    let dialog = view.read_with(cx, |v, _| v.settings_view.as_deref().cloned().expect("settings open"));
    dialog.update(cx, |d, cx| d.search_for(text, cx));
    cx.run_until_parked();
}

fn open_tab(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> usize {
    let dialog = view.read_with(cx, |v, _| v.settings_view.as_deref().cloned().expect("settings open"));
    dialog.read_with(cx, |d, _| d.tab)
}

#[gpui::test]
fn settings_show_one_group_at_a_time_and_a_tab_opens_another(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(&view, cx);

    // The tabs are down the left, every group has one, the settings are on the right.
    let tabs = cx.debug_bounds("settings-tabs").expect("tab list drawn");
    let body = cx.debug_bounds("settings-body").expect("settings drawn");
    assert!(tabs.right() <= body.left(), "the tabs are left of the settings");
    let mut last_top = None;
    for group in crate::settings_view::GROUPS {
        let selector = format!("settings-tab-{}", crate::settings_view::selector_of(group));
        let tab = cx.debug_bounds(Box::leak(selector.into_boxed_str())).expect("a tab per group");
        assert!(tabs.contains(&tab.center()));
        if let Some(top) = last_top {
            assert!(tab.top() > top, "the tabs go down");
        }
        last_top = Some(tab.top());
    }

    // It opens on the first tab: only Reading is drawn.
    assert!(cx.debug_bounds("settings-group-reading").is_some());
    assert!(cx.debug_bounds("text-size-Normal").is_some());
    assert!(cx.debug_bounds("settings-group-mail").is_none());
    assert!(cx.debug_bounds("sync-15").is_none());

    let tab = center(cx, "settings-tab-mail");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(open_tab(&view, cx), 1);
    assert!(cx.debug_bounds("settings-group-reading").is_none());
    let mail = cx.debug_bounds("settings-group-mail").expect("Mail drawn");
    assert!(mail.contains(&cx.debug_bounds("sync-15").unwrap().center()), "Check all folders is in Mail");
    assert!(body.contains(&mail.origin), "the group is on the right");

    // A choice on a tab still works.
    pick(cx, "notify-off");
    assert!(!view.read_with(cx, |v, _| v.settings.notify_new_mail));
    let dialog = cx.debug_bounds("settings").unwrap();
    assert!(mail.right() <= dialog.right(), "nothing sticks out");
}

#[gpui::test]
fn the_dialog_keeps_its_size_from_tab_to_tab(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(&view, cx);
    let first = cx.debug_bounds("settings").unwrap();
    let tab = center(cx, "settings-tab-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("settings").unwrap(), first, "a short tab does not shrink the dialog");

    // A low window: the dialog fits, the settings scroll.
    cx.simulate_resize(gpui::size(px(700.), px(420.)));
    cx.run_until_parked();
    let dialog = cx.debug_bounds("settings").unwrap();
    let window = cx.update(|window, _| window.viewport_size());
    assert!(dialog.size.height <= window.height);
}

#[gpui::test]
fn keys_go_from_tab_to_tab_and_go_round_at_the_ends(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    let last = crate::settings_view::GROUPS.len() - 1;
    assert_eq!(open_tab(&view, cx), 0);

    cx.simulate_keystrokes("ctrl-tab");
    assert_eq!(open_tab(&view, cx), 1);
    assert!(cx.debug_bounds("settings-group-mail").is_some());
    cx.simulate_keystrokes("down");
    assert_eq!(open_tab(&view, cx), 2);
    cx.simulate_keystrokes("ctrl-pagedown");
    assert_eq!(open_tab(&view, cx), 3);
    cx.simulate_keystrokes("up ctrl-shift-tab ctrl-pageup");
    assert_eq!(open_tab(&view, cx), 0);
    cx.simulate_keystrokes("up");
    assert_eq!(open_tab(&view, cx), last, "before the first comes the last");
    assert!(cx.debug_bounds("settings-group-about").is_some());
    cx.simulate_keystrokes("down");
    assert_eq!(open_tab(&view, cx), 0, "after the last comes the first");

    // Esc still closes, from any tab.
    cx.simulate_keystrokes("down escape");
    assert!(cx.debug_bounds("settings").is_none());
}

#[gpui::test]
fn settings_search_looks_through_every_tab(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(&view, cx);
    assert!(cx.debug_bounds("text-size-Normal").is_some());

    // Week numbers is on the Calendar tab, not the open one; the search finds it anyway.
    settings_search(&view, cx, "week NUMBERS");
    assert!(cx.debug_bounds("week-numbers-on").is_some(), "the setting that fits shows");
    assert!(cx.debug_bounds("text-size-Normal").is_none(), "the others are gone");
    assert!(cx.debug_bounds("reminders-on").is_none(), "also the other one of the same group");
    assert!(cx.debug_bounds("settings-group-calendar").is_some());
    assert!(cx.debug_bounds("settings-group-reading").is_none(), "a group without a hit is not drawn");
    assert!(cx.debug_bounds("settings-tab-mail").is_some(), "the tabs stay");
    // What is found still works.
    pick(cx, "week-numbers-off");
    assert!(!view.read_with(cx, |v, _| v.settings.calendar_week_numbers));

    // Hits from more than one tab show together, each under its group.
    settings_search(&view, cx, "notification");
    for chip in ["reminders-on", "notice-details-show"] {
        assert!(cx.debug_bounds(chip).is_some(), "{chip} fits");
    }
    let calendar = cx.debug_bounds("settings-group-calendar").unwrap();
    let privacy = cx.debug_bounds("settings-group-privacy-and-security").unwrap();
    assert!(privacy.top() >= calendar.bottom(), "the groups are under each other, in tab order");

    assert!(cx.debug_bounds("settings-tab-calendar-1").is_some(), "a count on the tab: one setting fits");
    assert!(cx.debug_bounds("settings-tab-mail-0").is_none(), "no count where nothing fits");

    // Review finding: the preview box is no setting and is not counted.
    settings_search(&view, cx, "font");
    assert!(cx.debug_bounds("settings-sample").is_some(), "the preview still shows with Font");
    assert!(cx.debug_bounds("settings-tab-reading-2").is_some(), "Font and Mail look count, the preview not");
    // Review finding: the preview alone is no hit, so nothing is found and Enter stays put.
    settings_search(&view, cx, "preview");
    assert!(cx.debug_bounds("settings-nothing-found").is_some());
    assert!(cx.debug_bounds("settings-search-results").is_none());
    let search = center(cx, "settings-search");
    cx.simulate_click(search, Modifiers::none());
    cx.simulate_keystrokes("enter");
    assert_eq!(open_tab(&view, cx), 0, "Enter opens nothing");
    assert!(view.read_with(cx, |v, cx| v.settings_view.as_ref().unwrap().read(cx).searched(cx) == "preview"));
    settings_search(&view, cx, "notification");

    // A tab opens its whole group and ends the search.
    let tab = center(cx, "settings-tab-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(open_tab(&view, cx), 2);
    assert!(view.read_with(cx, |v, cx| v.settings_view.as_ref().unwrap().read(cx).searched(cx).is_empty()));
    assert!(cx.debug_bounds("reminders-on").is_some() && cx.debug_bounds("week-numbers-on").is_some());
    assert!(cx.debug_bounds("notice-details-show").is_none());
    // Review finding: Ctrl+Z in the search box brings the search back.
    let search = center(cx, "settings-search");
    cx.simulate_click(search, Modifiers::none());
    cx.simulate_keystrokes("ctrl-z");
    assert!(view.read_with(cx, |v, cx| v.settings_view.as_ref().unwrap().read(cx).searched(cx) == "notification"));
    assert!(cx.debug_bounds("notice-details-show").is_some());

    settings_search(&view, cx, "no such thing");
    assert!(cx.debug_bounds("settings-nothing-found").is_some());
    settings_search(&view, cx, "");
    assert!(cx.debug_bounds("settings-nothing-found").is_none());
    assert!(cx.debug_bounds("reminders-on").is_some(), "an empty search shows the open tab again");
}

#[gpui::test]
fn enter_in_the_search_opens_the_tab_of_the_first_hit(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    let search = center(cx, "settings-search");
    cx.simulate_click(search, Modifiers::none());
    cx.simulate_keystrokes("f o l d e r space o r d e r");
    assert!(cx.debug_bounds("settings-group-accounts-and-folders").is_some());
    // Up and down stay put while searching: the results already show every tab.
    cx.simulate_keystrokes("down");
    assert_eq!(open_tab(&view, cx), 0);

    cx.simulate_keystrokes("enter");
    assert_eq!(open_tab(&view, cx), 4, "Accounts and folders");
    assert!(view.read_with(cx, |v, cx| v.settings_view.as_ref().unwrap().read(cx).searched(cx).is_empty()));
    assert!(cx.debug_bounds("account-order-is-standard").is_some(), "the whole group shows");

    // Enter without a search does nothing.
    cx.simulate_keystrokes("enter");
    assert_eq!(open_tab(&view, cx), 4);
    assert!(cx.debug_bounds("settings").is_some());
}

/// Review finding: a tab left a search box with only spaces as it was.
#[gpui::test]
fn a_tab_empties_a_search_box_with_only_spaces(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    settings_search(&view, cx, "   ");
    let text = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| v.settings_view.as_ref().unwrap().read(cx).search_text(cx))
    };
    cx.simulate_keystrokes("ctrl-tab");
    assert_eq!(open_tab(&view, cx), 1, "spaces are no search: the keys still go to the next tab");
    assert_eq!(text(&view, cx), "");
}

/// Jeroen, after the first try: the dialog used about half the window and the settings needed a
/// lot of scrolling. It fills most of the window now, but not wider than reads well.
#[gpui::test]
fn the_dialog_fills_most_of_the_window(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(&view, cx);
    let dialog = cx.debug_bounds("settings").unwrap();
    // Under Rustle's own title bar (Windows) the dialog lies under the top row.
    let own = view.read_with(cx, |v, _| v.own_title_bar);
    let room = 900. - if own { crate::view::top_bar::TITLE_BAR_H } else { 0. };
    assert!(f32::from(dialog.size.height) >= room - 100., "tall: {dialog:?}");
    assert!(f32::from(dialog.size.width) >= 1100., "wide: {dialog:?}");

    // The whole Reading tab fits without scrolling in a window this size.
    let body = cx.debug_bounds("settings-body").unwrap();
    let group = cx.debug_bounds("settings-group-reading").unwrap();
    assert!(group.bottom() <= body.bottom(), "Reading fits: {group:?} in {body:?}");

    // On a very wide screen it stops growing sideways.
    cx.simulate_resize(gpui::size(px(2400.), px(1300.)));
    cx.run_until_parked();
    let dialog = cx.debug_bounds("settings").unwrap();
    assert!(f32::from(dialog.size.width) <= 1280., "{dialog:?}");
    assert!(f32::from(dialog.size.height) >= 1100.);
}

fn settings_dialog(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> gpui::Entity<SettingsView> {
    view.read_with(cx, |v, _| v.settings_view.as_deref().cloned().expect("settings open"))
}

/// Jeroen, 17 Dec 2026: users add their own Gmail and Outlook ids in Settings or in
/// oauth_clients.toml; Rustle comes without ids of its own.
#[gpui::test]
fn own_sign_in_ids_are_saved_from_settings_into_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config").join("oauth_clients.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "[microsoft]\nclient_id = \"1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f\"\n").unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    view.update(cx, |v, _| v.use_oauth_file(file.clone()));
    open_settings_dialog(&view, cx);
    let dialog = settings_dialog(&view, cx);

    // What the file holds is in the boxes, on the Accounts and folders tab.
    let texts = dialog.read_with(cx, |d, cx| d.sign_in_texts(cx));
    assert_eq!(texts, [String::new(), String::new(), "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f".into()]);
    pick(cx, "sign-in-save");
    assert!(cx.debug_bounds("settings-group-accounts-and-folders").is_some());

    // A half Gmail setup is refused and the file stays as it was.
    dialog.update(cx, |d, cx| d.fill_sign_in(["123-abc.apps.googleusercontent.com", ""], "", cx));
    pick(cx, "sign-in-save");
    let note = dialog.read_with(cx, |d, _| d.sign_in.as_ref().unwrap().note.clone());
    assert!(matches!(&note, Some(Err(text)) if text.contains("both")), "{note:?}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("1a2b3c4d"));

    dialog.update(cx, |d, cx| d.fill_sign_in(["123-abc.apps.googleusercontent.com", "GOCSPX-x"], "", cx));
    pick(cx, "sign-in-save");
    let saved = rustle_accounts::OAuthClients::load(&file).unwrap();
    assert_eq!(saved.google.unwrap().client_id, "123-abc.apps.googleusercontent.com");
    assert!(saved.microsoft.is_none(), "an emptied box leaves Outlook out");
    let note = dialog.read_with(cx, |d, _| d.sign_in.as_ref().unwrap().note.clone());
    assert!(matches!(&note, Some(Ok(text)) if text.starts_with("Saved")), "{note:?}");
    assert!(cx.debug_bounds("sign-in-note").is_some());
    dialog.update(cx, |d, cx| d.fill_sign_in(["changed", ""], "", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("sign-in-note").is_none());
}

/// The arrow keys move the cursor in a sign-in box; they must not jump to another tab.
#[gpui::test]
fn arrow_keys_in_a_sign_in_box_stay_on_the_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, _| v.use_oauth_file(dir.path().join("oauth_clients.toml")));
    open_settings_dialog(&view, cx);
    pick(cx, "sign-in-save");
    let dialog = settings_dialog(&view, cx);
    let tab = open_tab(&view, cx);
    let field = dialog.read_with(cx, |d, cx| d.sign_in_focus(cx)).expect("boxes shown");
    cx.update(|window, cx| window.focus(&field, cx));
    cx.simulate_keystrokes("down up down");
    assert_eq!(open_tab(&view, cx), tab);
}

/// The demo, and a window without a config folder, show no sign-in boxes.
#[gpui::test]
fn no_sign_in_boxes_without_a_file(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    pick(cx, "account-order-is-standard");
    assert!(cx.debug_bounds("sign-in-ids").is_none());
    assert!(settings_dialog(&view, cx).read_with(cx, |d, _| d.sign_in.is_none()));
}

#[gpui::test]
fn an_unwritable_settings_file_is_visible_in_the_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let blocker = dir.path().join("not-a-directory");
    std::fs::write(&blocker, "keep").unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.use_settings(crate::settings::SettingsFile::for_profile(&blocker, false), cx);
    });
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(&view, cx);
    pick(cx, "notify-off");
    assert!(cx.debug_bounds("settings-save-failed").is_some());
    assert_eq!(std::fs::read_to_string(blocker).unwrap(), "keep");
}
