//! Bcc and signatures in the mail being written.

use super::*;

/// Review finding: there was no Bcc.
#[gpui::test]
fn bcc_line_opens_on_request_and_its_addresses_are_sent(cx: &mut TestAppContext) {
    let (_view, rec, cx) = open_with(cx, store_with_mail());
    let new = center(cx, "new-message");
    cx.simulate_click(new, Modifiers::none());
    assert!(cx.debug_bounds("compose-bcc").is_none(), "hidden until asked for");
    cx.simulate_input("anna@example.be");
    let show = center(cx, "compose-show-bcc");
    cx.simulate_click(show, Modifiers::none());
    assert!(cx.debug_bounds("compose-bcc").is_some());
    assert!(cx.debug_bounds("compose-show-bcc").is_none());
    cx.simulate_input("boss@example.com, Carla <carla@example.org>");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Hi");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.to, vec!["anna@example.be"]);
            assert_eq!(draft.bcc, vec!["boss@example.com", "Carla <carla@example.org>"]);
            assert_eq!(draft.subject, "Hi");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_wrong_bcc_address_stops_the_send(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let new = center(cx, "new-message");
    cx.simulate_click(new, Modifiers::none());
    cx.simulate_input("anna@example.be");
    let show = center(cx, "compose-show-bcc");
    cx.simulate_click(show, Modifiers::none());
    cx.simulate_input("boss");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    let error = compose_of(&view, cx).unwrap().read_with(cx, |c, _| c.error.clone());
    assert_eq!(error.as_deref(), Some("\"boss\" is not an email address."));
}

/// Review finding: there was no signature.
#[gpui::test]
fn signature_is_saved_per_account_and_put_in_new_mail_and_replies(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
    cx.simulate_click(gear, Modifiers::none());
    let field = center(cx, "form-signature");
    cx.simulate_click(field, Modifiers::none());
    cx.simulate_input("Kind regards,");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Jeroen");
    assert!(rec.take().is_empty(), "Enter in the signature is a new line, not Sign in again");
    assert!(cx.debug_bounds("form-signature-saved").is_none());
    let save = center(cx, "form-save-signature");
    cx.simulate_click(save, Modifiers::none());
    assert!(cx.debug_bounds("form-signature-saved").is_some());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.store().signature(account).unwrap(), "Kind regards,\nJeroen");
        assert_eq!(v.state.status, Status::Ok("Signature saved".into()));
    });
    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();

    // The dialog shows the stored text the next time.
    cx.simulate_click(gear, Modifiers::none());
    let shown = form_of(&view, cx).unwrap().read_with(cx, |f, cx| f.signature_text(cx));
    assert_eq!(shown, "Kind regards,\nJeroen");
    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();

    // New message: the signature is there, and it does not count as something typed.
    cx.simulate_keystrokes("ctrl-n");
    let compose = compose_of(&view, cx).expect("compose opened");
    let body = compose.read_with(cx, |c, cx| c.fields(cx).3);
    assert_eq!(body, "\n\n-- \nKind regards,\nJeroen");
    assert!(!compose.read_with(cx, |c, cx| c.is_edited(cx)));
    cx.simulate_keystrokes("escape");
    assert!(compose_of(&view, cx).is_none(), "nothing typed, so it closes without asking");

    // Reply: typed text first, then the signature, then the quoted mail.
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    cx.simulate_keystrokes("down ctrl-r");
    cx.simulate_input("Thanks!");
    let body = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.fields(cx).3);
    assert!(body.starts_with("Thanks!\n\n-- \nKind regards,\nJeroen\n\nOn "), "{body:?}");
    assert!(body.contains("> See attached."), "{body:?}");
}

#[gpui::test]
fn another_sender_brings_its_own_signature(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let first = store.list_accounts().unwrap()[0].id;
    let second = store.insert_account(&preset(Provider::Telenet, "work@example.be", "Me at work")).unwrap();
    store.set_signature(first, "Jeroen").unwrap();
    store.set_signature(second, "Jeroen\nShop BV").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab tab");
    cx.simulate_input("Hello Anna");
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), "Hello Anna\n\n-- \nJeroen");
    let from = center(cx, "compose-from");
    cx.simulate_click(from, Modifiers::none());
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), "Hello Anna\n\n-- \nJeroen\nShop BV");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { account, draft, .. }] => {
            assert_eq!(*account, second);
            assert_eq!(draft.body, "Hello Anna\n\n-- \nJeroen\nShop BV");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn mailto_text_goes_above_the_signature(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.set_signature(account, "Jan").unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    open_first_with_body(&view, cx, b"Subject: Link\r\n\r\nmailto:anna@example.be?body=Hallo%0D%0AAnna");
    view.update(cx, |v, cx| v.open_link("mailto:anna@example.be?body=Hallo%0D%0AAnna", cx));
    let compose = compose_of(&view, cx).unwrap();
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).3), "Hallo\nAnna\n\n-- \nJan");
}
