//! Updates: the card in the corner (download, restart, later) and Settings › About
//! (check for updates, the daily check, links).

use gpui::{Modifiers, TestAppContext};

use super::*;
use crate::state::Update;

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn card_title(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("update-card-title").is_some()
}

/// Asked for: auto-update that asks before downloading. 18 Dec 2026: the small status bar
/// line was too easy to miss, so a newer version now shows a card in the corner.
#[gpui::test]
fn update_card_downloads_only_when_clicked_then_offers_restart(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    assert!(cx.debug_bounds("update-card").is_none(), "nothing shown while up to date");
    assert!(cx.debug_bounds("update").is_none());
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    assert!(rec.take().is_empty(), "nothing downloads by itself");
    assert!(card_title(cx), "a card shows the newer version");
    assert!(cx.debug_bounds("update").is_none(), "no second offer in the status bar while the card shows");
    let card = cx.debug_bounds("update-card").unwrap();
    let size = cx.update(|window, _| window.viewport_size());
    assert!(card.right() <= size.width && card.bottom() <= size.height, "the card is inside the window");
    assert!(card.center().x > size.width / 2. && card.center().y > size.height / 2., "bottom right");

    click(cx, "update-card-go");
    assert_eq!(rec.take(), vec![Command::DownloadUpdate("0.9.0".into())]);
    view.read_with(cx, |v, _| assert_eq!(v.state.update, Update::Downloading("0.9.0".into())));
    assert!(card_title(cx), "the card stays while it downloads");
    assert!(cx.debug_bounds("update-card-go").is_none(), "nothing to click while it downloads");
    assert!(view.update(cx, |v, _| v.state.download_update()).is_empty(), "no second download while one runs");

    rec.events.try_send(Event::UpdateFailed { version: "0.9.0".into(), error: "HTTP 503".into() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.update, Update::Available("0.9.0".into()), "can try again");
        assert!(matches!(&v.state.status, Status::Error(e) if e.contains("503")));
    });
    assert!(cx.debug_bounds("update-card-go").is_some());

    click(cx, "update-card-go");
    assert_eq!(rec.take(), vec![Command::DownloadUpdate("0.9.0".into())]);
    let path = std::path::PathBuf::from("rustle-0.9.0.exe");
    rec.events.try_send(Event::UpdateReady { version: "0.9.0".into(), path: path.clone() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.update, Update::Ready { version: "0.9.0".into(), path }));
    assert!(cx.debug_bounds("update-card-go").is_some(), "Restart now");
    // A later check must not take the restart button away.
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(v.state.update, Update::Ready { .. })));
    rec.events.try_send(Event::UpToDate).unwrap();
    cx.run_until_parked();
    assert!(!card_title(cx));
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.update, Update::None);
        assert_eq!(v.state.status, Status::Idle);
    });
}

#[gpui::test]
fn withdrawal_clears_the_offer_even_if_a_download_later_fails(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_about(&view, cx);
    let version = "0.9.0".to_string();
    for downloading in [false, true] {
        rec.events.try_send(Event::UpdateAvailable { version: version.clone() }).unwrap();
        cx.run_until_parked();
        if downloading {
            click(cx, "about-update-button");
            assert_eq!(rec.take(), vec![Command::DownloadUpdate(version.clone())]);
        }
        rec.events.try_send(Event::UpToDate).unwrap();
        rec.events.try_send(Event::UpdateFailed { version: version.clone(), error: "HTTP 404".into() }).unwrap();
        rec.events.try_send(Event::UpdateReady { version: version.clone(), path: "old.exe".into() }).unwrap();
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert_eq!(v.state.update, Update::None));
        assert!(about_status(&view, cx).starts_with("● You have the newest version"));
    }
}

#[gpui::test]
fn missing_install_files_restore_the_download_button_in_about(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_about(&view, cx);
    let version = "0.9.0".to_string();
    rec.events.try_send(Event::UpdateAvailable { version: version.clone() }).unwrap();
    cx.run_until_parked();
    click(cx, "about-update-button");
    rec.take();
    rec.events.try_send(Event::UpdateReady { version: version.clone(), path: "missing.exe".into() }).unwrap();
    cx.run_until_parked();
    assert!(about_status(&view, cx).contains("Restart"));
    view.update(cx, |v, cx| {
        let dir = tempfile::tempdir().unwrap();
        let err = crate::installer::verified_download(&dir.path().join("missing.exe"), &version).unwrap_err();
        v.update_install_failed(&version, &err, cx);
    });
    cx.run_until_parked();
    assert_eq!(about_status(&view, cx), "Rustle 0.9.0 is available.");
    click(cx, "about-update-button");
    assert_eq!(rec.take(), vec![Command::DownloadUpdate(version)]);
}

#[gpui::test]
fn a_new_offer_needs_a_fresh_click(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    click(cx, "update-card-go");
    rec.take();
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.1".into() }).unwrap();
    cx.run_until_parked();
    view.update(cx, |v, cx| v.update_clicked(&Update::Available("0.9.0".into()), cx));
    assert!(rec.take().is_empty());
    click(cx, "update-card-go");
    assert_eq!(rec.take(), vec![Command::DownloadUpdate("0.9.1".into())]);
    rec.events.try_send(Event::UpdateFailed { version: "0.9.0".into(), error: "HTTP 503".into() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.update, Update::Downloading("0.9.1".into())));
}

#[gpui::test]
fn later_moves_the_offer_to_the_status_bar_until_the_download_is_ready(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    click(cx, "update-card-later");
    assert!(cx.debug_bounds("update-card").is_none(), "Later closes the card");
    assert!(rec.take().is_empty(), "Later downloads nothing");
    // The daily check finds the same version again: the card stays closed.
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-card").is_none());

    click(cx, "update");
    assert_eq!(rec.take(), vec![Command::DownloadUpdate("0.9.0".into())], "the status bar line still downloads");
    rec.events
        .try_send(Event::UpdateReady { version: "0.9.0".into(), path: std::path::PathBuf::from("r.exe") })
        .unwrap();
    cx.run_until_parked();
    assert!(card_title(cx), "ready to install: the card asks for the restart once more");
    click(cx, "update-card-later");
    assert!(cx.debug_bounds("update-card").is_none());
    assert!(cx.debug_bounds("update").is_some(), "Restart to update stays in the status bar");
    view.read_with(cx, |v, _| assert!(matches!(v.state.update, Update::Ready { .. })));
}

#[gpui::test]
fn whats_new_on_the_card_opens_the_release_notes(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    click(cx, "update-card-notes");
    let opened = view.read_with(cx, |v, _| v.opened_links.clone().unwrap_or_default());
    assert_eq!(opened, vec!["https://github.com/J3vb/Rustle/releases/tag/v0.9.0".to_string()]);
}

fn open_about(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) {
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(view, cx);
    click(cx, "settings-tab-about");
}

fn about_status(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> String {
    let dialog = view.read_with(cx, |v, _| v.settings_view.as_deref().cloned().expect("settings open"));
    dialog.read_with(cx, |d, _| d.about.status().0)
}

/// Asked for (18 Dec 2026): Settings gets "Check for updates" and an About with the version and the repo.
#[gpui::test]
fn about_shows_the_version_and_check_for_updates_asks_the_engine(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_about(&view, cx);
    assert!(cx.debug_bounds("about-version").is_some(), "the version is shown");
    assert_eq!(about_status(&view, cx), "Not checked yet.");

    click(cx, "about-update-button");
    assert_eq!(rec.take(), vec![Command::CheckUpdate]);
    assert_eq!(about_status(&view, cx), "Looking for a newer version…");
    click(cx, "about-update-button");
    assert!(rec.take().is_empty(), "one look at a time");

    rec.events.try_send(Event::UpToDate).unwrap();
    cx.run_until_parked();
    assert!(about_status(&view, cx).starts_with("● You have the newest version (checked "));

    click(cx, "about-update-button");
    rec.take();
    rec.events.try_send(Event::UpdateCheckFailed { error: "HTTP 503".into() }).unwrap();
    cx.run_until_parked();
    assert_eq!(about_status(&view, cx), "Could not check: HTTP 503");
    view.read_with(cx, |v, _| assert!(!matches!(v.state.status, Status::Error(_)), "the status bar stays calm"));

    click(cx, "about-update-button");
    rec.take();
    rec.events.try_send(Event::UpdateCheckFailed { error: rustle_engine::UPDATES_OFF.into() }).unwrap();
    cx.run_until_parked();
    assert_eq!(about_status(&view, cx), "Updates are off in this build.");

    click(cx, "about-update-button");
    rec.take();
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    assert_eq!(about_status(&view, cx), "Rustle 0.9.0 is available.");
    click(cx, "about-update-button");
    assert_eq!(rec.take(), vec![Command::DownloadUpdate("0.9.0".into())], "the button now downloads it");
}

#[gpui::test]
fn the_daily_check_can_be_turned_off_and_the_links_open(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_about(&view, cx);
    pick(cx, "update-check-asked");
    view.read_with(cx, |v, _| assert!(!v.settings.check_updates));
    assert_eq!(rec.take(), vec![Command::SetUpdateCheck(false)]);
    pick(cx, "update-check-daily");
    assert_eq!(rec.take(), vec![Command::SetUpdateCheck(true)]);

    for tile in ["about-source", "about-whats-new", "about-report"] {
        click(cx, tile);
    }
    let opened = view.read_with(cx, |v, _| v.opened_links.clone().unwrap_or_default());
    assert_eq!(
        opened,
        vec![
            crate::about::REPO_URL.to_string(),
            crate::about::RELEASES_URL.to_string(),
            crate::about::NEW_ISSUE_URL.to_string(),
        ]
    );
}

#[gpui::test]
fn the_app_and_font_licenses_open_in_about_without_a_browser(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_about(&view, cx);
    assert!(cx.debug_bounds("about-license-text").is_none());
    click(cx, "about-licenses");
    assert!(cx.debug_bounds("about-license-text").is_some());
    assert!(rec.take().is_empty());
    assert!(view.read_with(cx, |v, _| v.opened_links.as_ref().is_none_or(Vec::is_empty)));
    click(cx, "about-licenses");
    assert!(cx.debug_bounds("about-license-text").is_none());
}

#[gpui::test]
fn searching_settings_for_update_finds_the_about_tab(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    open_settings_dialog(&view, cx);
    let dialog = view.read_with(cx, |v, _| v.settings_view.as_deref().cloned().expect("settings open"));
    dialog.update(cx, |d, cx| d.search_for("update", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("settings-group-about").is_some());
    assert!(cx.debug_bounds("about-update-button").is_some());

    // PR #151 regression: Links and License entries must also appear in Settings search.
    dialog.update(cx, |d, cx| d.search_for("github", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("about-source").is_some());
    dialog.update(cx, |d, cx| d.search_for("license", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("about-version").is_none());
    assert!(cx.debug_bounds("settings-group-about").is_some());
}

#[gpui::test]
fn update_card_does_not_cover_undo_send_bar(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    rec.events.try_send(Event::UpdateAvailable { version: "0.9.0".into() }).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("update-card").is_some());

    // Simulate an active Undo Send countdown: the floating update card must yield so Undo stays clickable.
    view.update(cx, |v, _| v.settings.undo_send_seconds = 10);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("bob@example.com");
    let compose = view.read_with(cx, |v, _| v.compose.as_deref().cloned().unwrap());
    compose.update(cx, |c, cx| c.set_body_for_test("Hello", cx));
    cx.simulate_keystrokes("ctrl-enter");
    cx.run_until_parked();
    let send_cmd = rec.take();
    assert!(!send_cmd.is_empty());
    rec.events
        .try_send(Event::SendQueued { account: rustle_domain::AccountId(1), id: rustle_domain::OutboxId(1) })
        .unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("undo-send-button").is_some(), "Undo Send bar is visible");
    assert!(cx.debug_bounds("update-card").is_none(), "update card yields while Undo Send is active");
}

#[gpui::test]
fn about_explains_why_a_changed_contact_blocks_restart(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    click(cx, "contacts-new");
    cx.simulate_input("Test Contact");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("before@example.org");
    click(cx, "contact-form-save");
    click(cx, "contact-edit");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("Changed Contact");
    view.update(cx, |v, _| {
        v.state.update = Update::Ready { version: "0.9.0".into(), path: "test.exe".into() };
    });

    open_about(&view, cx);
    click(cx, "about-update-button");
    assert!(cx.debug_bounds("about-update-status").is_some());
    assert!(about_status(&view, cx).contains("save or cancel the contact"));
    view.read_with(cx, |v, cx| {
        assert!(!v.updating);
        assert!(v.contacts.read(cx).has_unsaved_contact(cx));
        assert!(!v.settings_view.as_deref().unwrap().read(cx).about.button().1);
    });
    cx.simulate_keystrokes("escape");
    click(cx, "contact-form-save");
    let contact = store.list_people().unwrap().into_iter().find(|p| p.own.is_some()).unwrap();
    assert_eq!(contact.name, "Changed Contact");
    open_about(&view, cx);
    assert!(about_status(&view, cx).contains("Restart to finish"));
}

#[gpui::test]
fn restart_explains_why_unconfirmed_group_input_blocks_it(cx: &mut TestAppContext) {
    let (view, store, _rec, cx) = open_contacts(cx);
    click(cx, "contacts-new-group");
    cx.simulate_input("Team");
    view.update(cx, |v, _| {
        v.state.update = Update::Ready { version: "0.9.0".into(), path: "test.exe".into() };
    });

    open_about(&view, cx);
    click(cx, "about-update-button");
    assert!(about_status(&view, cx).contains("group"));
    assert!(store.groups().unwrap().is_empty());

    cx.simulate_keystrokes("escape");
    click(cx, "group-new");
    cx.simulate_keystrokes("enter");
    assert_eq!(store.groups().unwrap()[0].name, "Team");
    open_about(&view, cx);
    assert!(about_status(&view, cx).contains("Restart to finish"));
}

#[gpui::test]
fn a_restart_that_is_called_off_is_not_left_waiting(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    let editor = compose_of(&view, cx).unwrap();
    view.update(cx, |v, cx| {
        v.state.update = Update::Ready { version: "0.9.0".into(), path: "test.exe".into() };
        v.installing.replace = Some(|_, _| Ok("new.exe".into()));
        let shown = v.state.update.clone();
        v.update_clicked(&shown, cx);
    });
    // Typed while the program is being replaced, and it cannot be saved.
    editor.update(cx, |c, cx| {
        c.disconnect_store();
        c.set_body_for_test("Typed during the update", cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!v.has_quit, "the draft could not be saved");
        assert!(!v.updating, "the button works again");
        assert_eq!(v.installing.replaced, Some(("new.exe".into(), "0.9.0".into())));
    });
    assert!(!crate::installer::restart_is_pending(), "a later quit must not start Rustle again");

    // The message is discarded, and a newer version comes out before the restart: that one
    // is put in place, not the old one.
    view.update(cx, |v, cx| {
        v.compose = None;
        v.state.update = Update::Ready { version: "0.9.1".into(), path: "newer.exe".into() };
        v.installing.replace = Some(|_, version| {
            assert_eq!(version, "0.9.1");
            Ok("newer.exe".into())
        });
        let shown = v.state.update.clone();
        v.update_clicked(&shown, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.installing.replaced, Some(("newer.exe".into(), "0.9.1".into())));
    });
    crate::installer::cancel_restart();
}
