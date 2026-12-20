//! The account dialog: adding accounts, sign-in errors, signing in again, removing.

use super::*;

#[gpui::test]
fn add_telenet_account_from_the_dialog(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let button = center(cx, "add-account");
    cx.simulate_click(button, Modifiers::none());
    assert!(form_of(&view, cx).is_some());
    cx.simulate_input("sam@telenet.be");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Sam");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("s3cret");
    cx.simulate_keystrokes("enter");
    let sent = rec.take();
    match &sent[..] {
        [Command::AddAccount { config, password }] => {
            assert_eq!(config.provider, Provider::Telenet);
            assert_eq!(config.display_name, "Sam");
            assert_eq!(password.as_ref().unwrap().expose(), "s3cret");
        }
        other => panic!("{other:?}"),
    }
    assert!(cx.debug_bounds("form-busy").is_some());
    rec.events.try_send(Event::AccountAdded { account: rustle_domain::AccountId(99) }).unwrap();
    cx.run_until_parked();
    assert!(form_of(&view, cx).is_none(), "dialog closes once the account is added");
}

#[gpui::test]
fn add_gmail_with_an_app_password(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("me@gmail.com");
    assert!(cx.debug_bounds("gmail-app-password").is_some(), "Gmail tab offers the app-password choice");
    let choice = center(cx, "gmail-app-password");
    cx.simulate_click(choice, Modifiers::none());
    let field = form_of(&view, cx).unwrap().read_with(cx, |f, cx| f.first_field(cx));
    cx.update(|window, cx| window.focus(&field, cx));
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("abcd efgh ijkl mnop");
    cx.simulate_keystrokes("enter");
    match &rec.take()[..] {
        [Command::AddAccount { config, password }] => {
            assert_eq!(config.provider, Provider::Gmail);
            assert_eq!(config.auth, rustle_domain::AuthKind::Password);
            assert_eq!(config.imap.host, "imap.gmail.com");
            assert_eq!(password.as_ref().unwrap().expose(), "abcdefghijklmnop", "spaces are dropped");
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn typing_in_the_dialog_does_not_trigger_mail_shortcuts(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    let seen = view.read_with(cx, |v, _| v.state.selected().unwrap().flags.seen);
    rec.take();
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("u f j k");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.selected().unwrap().flags.seen, seen);
        assert_eq!(v.state.selected_message, Some(0));
    });
    assert!(rec.take().is_empty());
    let email = form_of(&view, cx).unwrap().read_with(cx, |f, cx| f.values(cx).email);
    assert_eq!(email, "ufjk");
}

#[gpui::test]
fn failed_sign_in_shows_the_reason_and_keeps_the_dialog(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert!(cx.debug_bounds("form-error").is_some(), "empty form is refused locally");
    assert!(rec.take().is_empty());
    cx.simulate_input("me@gmail.com");
    let kind = form_of(&view, cx).unwrap().read_with(cx, |f, _| f.kind);
    assert_eq!(kind, crate::account_form::Kind::Gmail);
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
    rec.events.try_send(Event::AccountSetupFailed { account: None, error: "no OAuth client".into() }).unwrap();
    cx.run_until_parked();
    let form = form_of(&view, cx).expect("dialog stays open");
    form.read_with(cx, |f, _| {
        assert!(!f.busy);
        assert_eq!(f.error.as_deref(), Some("no OAuth client"));
    });
    cx.simulate_keystrokes("escape");
    assert!(form_of(&view, cx).is_none());
}

/// What Microsoft answers when the app registration only allows work accounts.
const TENANT_ERROR: &str = "sign-in was refused: invalid_request AADSTS50020: User account 'x@outlook.com' from \
        identity provider 'live.com' does not exist in tenant 'Microsoft Services' and cannot access the application.";

/// Jeroen got Microsoft's own tenant error and could not tell what to change.
#[gpui::test]
fn a_known_sign_in_error_is_shown_in_plain_words_with_the_raw_text_behind_details(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("me@outlook.com");
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
    rec.events.try_send(Event::AccountSetupFailed { account: None, error: TENANT_ERROR.into() }).unwrap();
    cx.run_until_parked();

    let form = form_of(&view, cx).expect("dialog stays open");
    form.read_with(cx, |f, _| {
        assert!(!f.busy);
        let shown = f.error.clone().unwrap();
        assert!(shown.contains("does not allow this kind of account"), "{shown}");
        assert!(!shown.contains("AADSTS") && !shown.contains("tenant"), "plain words only: {shown}");
        let steps = f.error_steps.join(" ");
        assert!(steps.contains("Supported account types") && steps.contains("entra.microsoft.com"), "{steps}");
        assert_eq!(f.error_details.as_deref(), Some(TENANT_ERROR), "the raw error is kept");
    });
    assert!(cx.debug_bounds("form-error").is_some() && cx.debug_bounds("form-error-steps").is_some());
    assert!(cx.debug_bounds("form-error-details").is_none(), "the raw text is hidden at first");
    let toggle = center(cx, "form-error-details-toggle");
    cx.simulate_click(toggle, Modifiers::none());
    assert!(cx.debug_bounds("form-error-details").is_some());
    let toggle = center(cx, "form-error-details-toggle");
    cx.simulate_click(toggle, Modifiers::none());
    assert!(cx.debug_bounds("form-error-details").is_none());

    // An error Rustle does not know is shown as it is, without made-up advice.
    cx.simulate_keystrokes("enter");
    rec.take();
    let odd = "local redirect listener: address in use";
    rec.events.try_send(Event::AccountSetupFailed { account: None, error: odd.into() }).unwrap();
    cx.run_until_parked();
    form.read_with(cx, |f, _| {
        assert_eq!(f.error.as_deref(), Some(odd));
        assert!(f.error_steps.is_empty() && f.error_details.is_none());
    });
    assert!(cx.debug_bounds("form-error-steps").is_none());
    assert!(cx.debug_bounds("form-error-details-toggle").is_none());

    // Typing in the form takes the old error away, steps and all.
    rec.events.try_send(Event::AccountSetupFailed { account: None, error: TENANT_ERROR.into() }).unwrap();
    cx.run_until_parked();
    form.update(cx, |f, cx| f.set_kind(crate::account_form::Kind::Gmail, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("form-error").is_none() && cx.debug_bounds("form-error-steps").is_none());
}

/// An error page in the browser never reaches Rustle: the dialog lists those pages,
/// and the sign-in can be started again without waiting five minutes.
#[gpui::test]
fn the_dialog_lists_browser_errors_and_the_browser_can_be_opened_again(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("form-browser-help-toggle").is_none(), "not for a password account");
    cx.simulate_input("me@outlook.com");
    assert!(cx.debug_bounds("form-browser-error-0").is_none(), "closed at first");
    let toggle = center(cx, "form-browser-help-toggle");
    cx.simulate_click(toggle, Modifiers::none());
    assert!(cx.debug_bounds("form-browser-help").is_some() && cx.debug_bounds("form-browser-error-0").is_some());
    let form = form_of(&view, cx).unwrap();
    assert_eq!(form.read_with(cx, |f, _| f.browser_provider()), Some(Provider::Microsoft));

    // Waiting for the browser: Enter starts the sign-in again.
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
    assert!(form.read_with(cx, |f, _| f.busy));
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]), "the browser opens again");
    assert!(form.read_with(cx, |f, _| f.busy));

    // Gmail has its own list; with an app password there is no browser.
    form.update(cx, |f, cx| {
        f.busy = false;
        f.set_kind(crate::account_form::Kind::Gmail, cx)
    });
    cx.run_until_parked();
    assert_eq!(form.read_with(cx, |f, _| f.browser_provider()), Some(Provider::Gmail));
    assert!(cx.debug_bounds("form-browser-error-0").is_some());
    form.update(cx, |f, cx| f.set_app_password(true, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("form-browser-help-toggle").is_none());
    // A password login that is being checked cannot be sent twice.
    cx.simulate_input("x");
    form.update(cx, |f, _| f.busy = true);
    cx.simulate_keystrokes("enter");
    assert!(rec.take().is_empty());
}

#[gpui::test]
fn an_invalid_browser_retry_still_allows_switching_to_an_app_password(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("me@gmail.com");
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
    let attempt = view.read_with(cx, |v, _| v.form_attempt.clone().unwrap());

    // A local validation error on retry cannot finish the browser request already in flight.
    cx.simulate_keystrokes("ctrl-a backspace");
    let retry = center(cx, "form-submit");
    cx.simulate_click(retry, Modifiers::none());
    assert!(rec.take().is_empty());
    assert!(cx.debug_bounds("form-error").is_some());
    assert!(cx.debug_bounds("form-busy").is_some());
    assert_eq!(view.read_with(cx, |v, _| v.form_attempt.clone()), Some(attempt.clone()));

    let choice = center(cx, "gmail-app-password");
    cx.simulate_click(choice, Modifiers::none());
    assert!(view.read_with(cx, |v, _| v.form_attempt.is_none()));
    assert!(cx.debug_bounds("form-busy").is_none());
    assert!(cx.debug_bounds("form-error").is_none());
    cx.simulate_input("new app password");
    let result = Box::new(Event::AccountAdded { account: rustle_domain::AccountId(9) });
    rec.events.try_send(Event::SetupFinished { attempt, result }).unwrap();
    cx.run_until_parked();
    let form = form_of(&view, cx).expect("a late browser response must not close the dialog");
    let values = form.read_with(cx, |f, cx| f.values(cx));
    assert!(values.app_password && values.email.is_empty());
    assert_eq!(values.password, "new app password");
}

#[gpui::test]
fn account_dialog_signs_in_again_or_removes(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
    cx.simulate_click(gear, Modifiers::none());
    cx.simulate_input("newpass");
    cx.simulate_keystrokes("enter");
    match &rec.take()[..] {
        [Command::SignIn { account, password: Some(p), servers: None }] => {
            assert!(*account == id && p.expose() == "newpass")
        }
        other => panic!("{other:?}"),
    }
    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();
    cx.simulate_click(gear, Modifiers::none());
    let remove = center(cx, "form-remove");
    cx.simulate_click(remove, Modifiers::none());
    assert!(rec.take().is_empty(), "first click only asks to confirm");
    let remove = center(cx, "form-remove");
    cx.simulate_click(remove, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::RemoveAccount(id)]);
}

#[gpui::test]
fn switching_from_gmail_app_password_to_imap_keeps_spaces(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    let form = form_of(&view, cx).unwrap();
    form.update(cx, |f, cx| {
        f.set_kind(crate::account_form::Kind::Gmail, cx);
        f.set_app_password(true, cx);
        f.set_kind(crate::account_form::Kind::Imap, cx);
    });
    cx.run_until_parked();
    assert!(!form.read_with(cx, |f, _| f.app_password), "app_password resets on tab switch");
    cx.simulate_input("user@telenet.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("my pass word");
    cx.simulate_keystrokes("enter");
    match &rec.take()[..] {
        [Command::AddAccount { password: Some(p), .. }] => assert_eq!(p.expose(), "my pass word"),
        other => panic!("expected AddAccount with unstripped IMAP password, got {other:?}"),
    }
}

#[gpui::test]
fn cancelling_rejects_late_results_even_for_a_second_add_dialog(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("one@outlook.com");
    cx.simulate_keystrokes("enter");
    let old = view.read_with(cx, |v, _| v.form_attempt.clone().unwrap());
    cx.simulate_keystrokes("escape");
    assert!(form_of(&view, cx).is_none());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("two@outlook.com");
    cx.simulate_keystrokes("enter");
    for event in [
        Event::AccountSetupFailed { account: None, error: "old error".into() },
        Event::AccountAdded { account: rustle_domain::AccountId(9) },
    ] {
        rec.events.try_send(Event::SetupFinished { attempt: old.clone(), result: Box::new(event) }).unwrap();
    }
    cx.run_until_parked();
    let form = form_of(&view, cx).expect("the second dialog stays open");
    form.read_with(cx, |f, _| assert!(f.error.is_none() && f.busy));
}

fn confirm_removal_and_close(
    view: &Entity<MailView>,
    cx: &mut VisualTestContext,
) -> rustle_engine::setup::SetupAttempt {
    let gear = center(cx, "account-settings-1");
    cx.simulate_click(gear, Modifiers::none());
    for _ in 0..2 {
        let remove = center(cx, "form-remove");
        cx.simulate_click(remove, Modifiers::none());
    }
    let attempt = view.read_with(cx, |v, _| v.form_attempt.clone().unwrap());
    cx.simulate_keystrokes("escape");
    assert!(form_of(view, cx).is_none());
    attempt
}

#[gpui::test]
fn closing_after_confirmed_removal_still_refreshes_local_lists_and_readers(cx: &mut TestAppContext) {
    use rustle_domain::{DraftContent, OutgoingDraft};

    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let draft = DraftContent { subject: "Unfinished".into(), ..Default::default() };
    store.save_draft(None, account, &draft).unwrap();
    let queued = OutgoingDraft { to: vec!["a@example.org".into()], subject: "Later".into(), ..Default::default() };
    store.outbox_add(account, &queued, None).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    double_click(cx, "message-0");
    assert_eq!(cx.windows().len(), 2);
    view.read_with(cx, |v, _| assert_eq!((v.drafts.len(), v.outbox.len()), (1, 1)));
    rec.take();
    let attempt = confirm_removal_and_close(&view, cx);
    assert_eq!(rec.take(), vec![Command::RemoveAccount(account)]);
    store.delete_account(account).unwrap();
    let result = Box::new(Event::AccountRemoved { account });
    rec.events.try_send(Event::SetupFinished { attempt, result }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.state.accounts.is_empty());
        assert!(v.drafts.is_empty() && v.outbox.is_empty());
    });
    assert_eq!(cx.windows().len(), 1, "the reader no longer shows deleted mail");
}

#[gpui::test]
fn a_removal_error_after_escape_is_visible_without_replacing_a_new_sign_in(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let attempt = confirm_removal_and_close(&view, cx);
    assert_eq!(rec.take(), vec![Command::RemoveAccount(account)]);
    view.update(cx, |v, cx| v.open_account(account, cx));
    cx.run_until_parked();
    cx.simulate_input("updated");
    cx.simulate_keystrokes("enter");
    let current = view.read_with(cx, |v, _| v.form_attempt.clone());
    assert!(current.is_some());
    let result = Box::new(Event::AccountSetupFailed { account: Some(account), error: "keyring locked".into() });
    rec.events.try_send(Event::SetupFinished { attempt, result }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.state.status, Status::Error(s) if s.contains("keyring locked")));
        assert_eq!(v.form_attempt, current);
    });
    form_of(&view, cx).unwrap().read_with(cx, |f, _| assert!(f.busy && f.error.is_none()));
}
