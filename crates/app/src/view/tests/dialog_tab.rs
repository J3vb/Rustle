//! Tab and Shift+Tab stay inside the open dialog: the fields behind it never get the keyboard
//! (review 23 Dec 2026, APP-WINDOWS-1, -2 and -3).

use std::collections::HashSet;

use rustle_storage::{KeySlot, MemorySlot, Vault};

use super::*;

/// Press Tab and then Shift+Tab many times: the keys never leave `dialog`. Returns how many
/// different places they went to.
fn tab_round(cx: &mut VisualTestContext, dialog: &gpui::FocusHandle) -> usize {
    let mut seen = HashSet::new();
    for key in ["tab", "shift-tab"] {
        for press in 0..12 {
            cx.simulate_keystrokes(key);
            let (inside, at) =
                cx.update(|window, cx| (dialog.contains_focused(window, cx), format!("{:?}", window.focused(cx))));
            assert!(inside, "{key} number {press} left the dialog");
            seen.insert(at);
        }
    }
    seen.len()
}

#[gpui::test]
fn tab_stays_in_the_event_dialog(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    click(cx, "new-event");
    cx.simulate_input("Dentist");
    let form = event_form_of(&view, cx).unwrap();
    let dialog = form.read_with(cx, gpui::Focusable::focus_handle);
    assert!(tab_round(cx, &dialog) > 3, "Tab goes round the fields");
}

/// Nothing in a dialog that waits for the server takes the keys: Tab leaves them where they are.
#[gpui::test]
fn tab_stays_in_an_event_dialog_that_waits(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    click(cx, "new-event");
    cx.simulate_input("Dentist");
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("event-busy").is_some());
    let form = event_form_of(&view, cx).unwrap();
    let dialog = form.read_with(cx, gpui::Focusable::focus_handle);
    tab_round(cx, &dialog);
    cx.simulate_keystrokes("escape");
    assert!(event_form_of(&view, cx).is_none(), "Esc still closes it");
}

/// Whatever asks for a new event while one is being typed, the typed one stays.
#[gpui::test]
fn an_open_event_dialog_is_not_replaced(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_calendar(cx);
    click(cx, "new-event");
    cx.simulate_input("Dentist");
    let form = event_form_of(&view, cx).unwrap();
    let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
    let calendar = view.read_with(cx, |v, cx| v.calendar.read(cx).state.calendars[0].id);
    let target = crate::event_form::Target::New { day, calendar, hour: None };
    view.update(cx, |v, cx| v.open_event_form(target, cx));
    cx.run_until_parked();
    assert_eq!(event_form_of(&view, cx), Some(form.clone()));
    assert_eq!(form.read_with(cx, |f, cx| f.values(cx).title), "Dentist");
}

#[gpui::test]
fn tab_stays_in_the_account_dialog(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(crate::account_form::Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("sam@telenet.be");
    let form = form_of(&view, cx).unwrap();
    let dialog = form.read_with(cx, gpui::Focusable::focus_handle);
    assert!(tab_round(cx, &dialog) > 1, "Tab goes round the fields");
}

#[gpui::test]
fn tab_goes_round_the_boxes_of_the_password_dialog(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    view.update(cx, |v, cx| {
        v.use_security(Some(crate::lock::Security { slot: slot.clone(), key }), cx);
        v.ask_password(crate::lock::PasswordAsk::Set, cx);
    });
    cx.run_until_parked();
    let dialog =
        view.read_with(cx, |v, cx| gpui::Focusable::focus_handle(v.password_dialog.as_deref().unwrap().read(cx), cx));
    assert_eq!(tab_round(cx, &dialog), 2, "the new password and its repeat");
}

#[gpui::test]
fn tab_goes_round_the_search_and_sign_in_boxes_of_settings(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, _| v.use_oauth_file(dir.path().join("oauth_clients.toml")));
    open_settings_dialog(&view, cx);
    // "Save" of the sign-in boxes: the tab with them is open.
    pick(cx, "sign-in-save");
    let settings = view.read_with(cx, |v, _| v.settings_view.as_deref().cloned().unwrap());
    let dialog = settings.read_with(cx, gpui::Focusable::focus_handle);
    assert_eq!(tab_round(cx, &dialog), 4, "the search box and three id boxes");
}

/// The message being written: Tab after the text went to the search box of the mail list.
#[gpui::test]
fn tab_stays_in_the_message_being_written(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    let area = compose.read_with(cx, gpui::Focusable::focus_handle);
    assert!(tab_round(cx, &area) > 3, "Tab goes round the fields");
}
