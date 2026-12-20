//! Screen readers: every place that takes the keyboard focus has a role and a name, so a
//! reader can say what has focus (and gpui has nothing to complain about in the log).

use crate::input::TextInput;
use crate::textarea::TextArea;

use super::*;

/// The role, name and value of the element that has the focus, as a screen reader gets them.
fn focused(cx: &mut VisualTestContext) -> (String, String, Option<String>) {
    cx.run_until_parked();
    let json = cx.update(|window, _| window.debug_a11y_tree_json()).expect("an accessibility tree");
    let tree: serde_json::Value = serde_json::from_str(&json).unwrap();
    let key = tree["gpui_focus"].as_str().unwrap_or_else(|| panic!("nothing has an accessibility focus: {json}"));
    let aria = &tree["nodes"][key]["aria"];
    let text = |name: &str| aria[name].as_str().map(str::to_string);
    (text("role").unwrap(), text("label").unwrap_or_default(), text("value"))
}

fn reader_on(cx: &mut VisualTestContext) {
    cx.simulate_accessibility_activation();
    cx.update(|window, _| window.refresh());
}

#[gpui::test]
fn the_main_window_says_what_has_focus(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    reader_on(cx);
    assert_eq!(focused(cx), ("Application".into(), "Rustle".into(), None));
}

#[gpui::test]
fn fields_of_a_new_mail_have_a_name_and_a_value(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    reader_on(cx);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    assert_eq!(focused(cx), ("TextInput".into(), "To".into(), Some("anna@example.be".into())));
    // Cc has no placeholder: its name comes from the label beside it.
    cx.simulate_keystrokes("tab");
    assert_eq!(focused(cx).0, "TextInput");
    assert_eq!(focused(cx).1, "Cc");

    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Hello Anna", cx));
    cx.update(|window, cx| {
        let body = compose.read(cx).body_focus_for_test(cx);
        window.focus(&body, cx);
    });
    let (role, label, value) = focused(cx);
    assert_eq!((role.as_str(), label.as_str()), ("MultilineTextInput", "Message"));
    assert!(value.is_some_and(|v| v.starts_with("Hello Anna")));
}

#[gpui::test]
fn settings_is_a_named_dialog(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    reader_on(cx);
    open_settings_dialog(&view, cx);
    let (role, label, _) = focused(cx);
    assert_eq!((role.as_str(), label.as_str()), ("Dialog", "Settings"));
}

#[gpui::test]
fn a_password_field_never_hands_out_its_text(cx: &mut TestAppContext) {
    let (input, cx) = cx.add_window_view(|_, cx| {
        let mut input = TextInput::new("Password", 0, cx).password();
        input.set_text("secret", cx);
        input
    });
    reader_on(cx);
    cx.update(|window, cx| window.focus(&input.focus_handle(cx), cx));
    let (role, label, value) = focused(cx);
    assert_eq!((role.as_str(), label.as_str()), ("PasswordInput", "Password"));
    // As with Windows' own password boxes: nothing of it, not even its length.
    assert!(value.as_deref().is_none_or(str::is_empty), "{value:?}");
}

#[gpui::test]
fn a_text_area_on_its_own_is_named_by_its_placeholder(cx: &mut TestAppContext) {
    let (area, cx) = cx.add_window_view(|_, cx| {
        let mut area = TextArea::new("Notes", 0, cx);
        area.set_text("one\ntwo", 0, cx);
        area
    });
    reader_on(cx);
    cx.update(|window, cx| window.focus(&area.focus_handle(cx), cx));
    assert_eq!(focused(cx), ("MultilineTextInput".into(), "Notes".into(), Some("one\ntwo".into())));
}

#[gpui::test]
fn a_huge_text_reaches_the_reader_cut_short(cx: &mut TestAppContext) {
    let big = "é".repeat(100_000);
    let (area, cx) = cx.add_window_view(|_, cx| {
        let mut area = TextArea::new("", 0, cx).named("Source");
        area.set_text(big, 0, cx);
        area
    });
    reader_on(cx);
    cx.update(|window, cx| window.focus(&area.focus_handle(cx), cx));
    let (_, label, value) = focused(cx);
    assert_eq!(label, "Source");
    let value = value.unwrap();
    let (text, note) = value.split_once('\n').unwrap();
    assert!(text.len() <= 64 * 1024 && text.len() > 60_000, "{}", text.len());
    assert!(text.chars().all(|c| c == 'é'));
    assert_eq!(note, "… (the rest of the text is left out)");
}

#[gpui::test]
fn moving_in_mail_announces_the_active_subject_and_read_state(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    reader_on(cx);
    cx.simulate_keystrokes("down down");
    let label = focused(cx).1;
    assert!(label.contains("Subject 29") && label.contains("Unread"), "{label}");
}
