//! Reply templates in the compose screen (see `compose/templates.rs`).

use super::*;

/// Jeroen's list, item 18: "reply templates".
#[gpui::test]
fn save_a_template_and_put_it_in_the_next_mail(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, _rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_keystrokes("tab tab tab");
    cx.simulate_input("Thanks, I got it.");

    let open = center(cx, "compose-templates");
    cx.simulate_click(open, Modifiers::none());
    assert!(cx.debug_bounds("templates-panel").is_some());
    assert!(cx.debug_bounds("template-0").is_none(), "no templates yet");

    // Saving without a name only says what is missing.
    let save = center(cx, "template-save");
    cx.simulate_click(save, Modifiers::none());
    assert!(store.list_templates().unwrap().is_empty());
    assert!(cx.debug_bounds("template-note").is_some());

    let name = center(cx, "template-name");
    cx.simulate_click(name, Modifiers::none());
    cx.simulate_input("Got it");
    let save = center(cx, "template-save");
    cx.simulate_click(save, Modifiers::none());
    let saved = store.list_templates().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].name.as_str(), saved[0].body.as_str()), ("Got it", "Thanks, I got it."));
    assert!(cx.debug_bounds("template-0").is_some(), "the list shows it at once");

    // A new mail: the template goes in at the cursor.
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("Hello Anna,\n\n", cx));
    compose.update(cx, |c, cx| c.toggle_templates(cx));
    compose.update(cx, |c, cx| c.toggle_templates(cx));
    cx.run_until_parked();
    let pick = center(cx, "template-0");
    cx.simulate_click(pick, Modifiers::none());
    assert!(cx.debug_bounds("templates-panel").is_none(), "the list closes");
    assert_eq!(compose.read_with(cx, |c, cx| c.typed(cx).body), "Thanks, I got it.Hello Anna,\n\n");
    cx.simulate_input(" More.");
    assert_eq!(
        compose.read_with(cx, |c, cx| c.typed(cx).body),
        "Thanks, I got it. More.Hello Anna,\n\n",
        "typing goes on after the template"
    );
}

#[gpui::test]
fn saved_reply_template_keeps_postscript_and_leaves_the_message_intact(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.set_signature(account, "Jan").unwrap();
    let (view, _rec, cx) = open_with(cx, store.clone());
    open_first_with_body(&view, cx, b"From: Anna <anna@example.be>\r\n\r\nPrivate text");
    cx.simulate_keystrokes("ctrl-r");
    let compose = compose_of(&view, cx).unwrap();
    let start = compose.read_with(cx, |c, cx| c.fields(cx).3);
    let quote = start.strip_prefix("\n\n-- \nJan").unwrap();
    assert!(quote.contains("> Private text"));
    let body = format!("Bedankt\n\n-- \nJan\nPS: Tot morgen!{quote}");
    compose.update(cx, |c, cx| c.set_body_for_test(&body, cx));
    cx.run_until_parked();

    click(cx, "compose-templates");
    click(cx, "template-name");
    cx.simulate_input("Bedankt");
    click(cx, "template-save");
    let saved = store.list_templates().unwrap();
    assert_eq!(saved[0].body, "Bedankt\nPS: Tot morgen!");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), body);
}

#[gpui::test]
fn deleting_a_template_asks_once(cx: &mut TestAppContext) {
    let store = store_with_mail();
    store.save_template("Address", "Kerkstraat 1, Gent").unwrap();
    store.save_template("Bank", "BE00 0000 0000 0000").unwrap();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    let open = center(cx, "compose-templates");
    cx.simulate_click(open, Modifiers::none());
    let delete = center(cx, "template-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    assert_eq!(store.list_templates().unwrap().len(), 2, "the first click only asks");
    let delete = center(cx, "template-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    let left: Vec<_> = store.list_templates().unwrap().into_iter().map(|t| t.name).collect();
    assert_eq!(left, vec!["Bank"]);
}
