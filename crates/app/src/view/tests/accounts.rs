//! The account dialog of an existing account: name, servers.

use super::*;

fn store_with_own_servers() -> Store {
    let store = Store::open_in_memory().unwrap();
    let mut cfg = preset(Provider::Custom, "me@example.org", "Me");
    cfg.imap = rustle_domain::ServerConfig {
        host: "imap.example.org".into(),
        port: 993,
        security: rustle_domain::Security::Tls,
    };
    cfg.smtp = rustle_domain::ServerConfig {
        host: "smtp.example.org".into(),
        port: 587,
        security: rustle_domain::Security::StartTls,
    };
    let acc = store.insert_account(&cfg).unwrap();
    store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store
}

fn open_account_dialog(cx: &mut VisualTestContext) {
    let gear = cx.debug_bounds("account-settings-1").expect("account header drawn").center();
    cx.simulate_click(gear, Modifiers::none());
}

/// Feature list: "Edit account settings".
#[gpui::test]
fn the_name_of_an_account_can_be_changed(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_account_dialog(cx);
    assert!(cx.debug_bounds("form-servers").is_none(), "a provider's servers are not shown to change");
    let form = view.read_with(cx, |v, _| v.form.as_deref().cloned()).expect("dialog open");
    form.update(cx, |f, cx| f.set_name_for_test("Jeroen V.", cx));
    let save = center(cx, "form-save-name");
    cx.simulate_click(save, Modifiers::none());
    assert!(cx.debug_bounds("form-name-saved").is_some());
    assert!(rec.take().is_empty(), "nothing goes to the server");
    view.read_with(cx, |v, _| assert_eq!(v.state.accounts[0].account.config.display_name, "Jeroen V."));
    form.update(cx, |f, cx| f.set_name_for_test("   ", cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("form-name-saved").is_none());
    cx.simulate_click(save, Modifiers::none());
    view.read_with(cx, |v, _| {
        let cfg = &v.state.accounts[0].account.config;
        assert_eq!(cfg.display_name, cfg.email);
    });
}

#[gpui::test]
fn changed_servers_go_along_with_the_sign_in(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_own_servers());
    open_account_dialog(cx);
    assert!(cx.debug_bounds("form-servers").is_some());
    let form = view.read_with(cx, |v, _| v.form.as_deref().cloned()).expect("dialog open");
    assert_eq!(form.read_with(cx, |f, cx| f.values(cx).imap_host), "imap.example.org", "filled in");

    // Unchanged: a plain sign-in.
    form.update(cx, |f, cx| f.set_password_for_test("pw", cx));
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::SignIn { servers: None, .. }]));
    view.update(cx, |v, cx| v.close_form(cx));
    cx.run_until_parked();

    open_account_dialog(cx);
    let form = view.read_with(cx, |v, _| v.form.as_deref().cloned()).expect("dialog open");
    form.update(cx, |f, cx| {
        f.set_password_for_test("pw", cx);
        f.set_servers_for_test("mail.example.org", "993", "mail.example.org", "465", cx);
    });
    cx.simulate_keystrokes("enter");
    assert!(rec.take().is_empty(), "show the reset warning before trying a new incoming server");
    form.read_with(cx, |f, _| {
        let warning = f.error.as_deref().unwrap();
        assert!(warning.contains("snoozes") && warning.contains("move rules"));
        assert!(warning.contains("drafts stay local") && warning.contains("previous server"));
    });
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("form-servers").is_some());
    cx.simulate_keystrokes("enter");
    assert!(rec.take().is_empty(), "going back requires fresh confirmation");
    let submit = center(cx, "form-submit");
    cx.simulate_click(submit, Modifiers::none());
    match &rec.take()[..] {
        [Command::SignIn { servers: Some((imap, smtp)), .. }] => {
            assert_eq!((imap.host.as_str(), imap.port), ("mail.example.org", 993));
            assert_eq!((smtp.port, smtp.security), (465, rustle_domain::Security::Tls));
        }
        other => panic!("{other:?}"),
    }
}

/// Review finding B3: the warning says when the typed calendar address is cleared by the move.
#[gpui::test]
fn the_server_change_warning_says_when_the_calendar_address_goes(cx: &mut TestAppContext) {
    let store = store_with_own_servers();
    let account = store.list_accounts().unwrap()[0].id;
    rustle_engine::calendar::set_calendar_address(&store, account, "https://dav.example.org/").unwrap();
    let (view, rec, cx) = open_with(cx, store);
    for (host, goes) in [("mail.example.org", false), ("imap.example.net", true)] {
        open_account_dialog(cx);
        let form = view.read_with(cx, |v, _| v.form.as_deref().cloned()).expect("dialog open");
        form.update(cx, |f, cx| {
            f.set_password_for_test("pw", cx);
            f.set_servers_for_test(host, "993", host, "465", cx);
        });
        cx.simulate_keystrokes("enter");
        assert!(rec.take().is_empty(), "the warning comes first");
        form.read_with(cx, |f, _| {
            let warning = f.error.as_deref().unwrap();
            assert_eq!(warning.contains("calendar address"), goes, "{host}: {warning}");
        });
        view.update(cx, |v, cx| v.close_form(cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn removing_an_account_warns_about_local_mail_before_sending_the_command(cx: &mut TestAppContext) {
    use rustle_accounts::{FakeAuthorizer, SecretKind, SecretStore};
    use rustle_domain::{DraftContent, OutgoingDraft};
    use rustle_engine::setup::AccountSetup;

    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let other = store.insert_account(&preset(Provider::Telenet, "other@example.org", "Other")).unwrap();
    let keep = store.get_account(other).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let draft = DraftContent { subject: "Unfinished".into(), ..Default::default() };
    let mail = OutgoingDraft { send_at: Some(4_000_000_000_000), subject: "Later".into(), ..Default::default() };
    for id in [account, other] {
        secrets.set(id, SecretKind::Password, "saved").unwrap();
        store.save_draft(None, id, &draft).unwrap();
        store.outbox_add(id, &mail, None).unwrap();
    }
    let drafts = store.list_drafts().unwrap();
    let queued = store.outbox_list().unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    open_account_dialog(cx);
    let at = center(cx, "form-remove");
    cx.simulate_click(at, Modifiers::none());
    let form = view.read_with(cx, |v, _| v.form.as_deref().cloned()).unwrap();
    form.read_with(cx, |f, _| {
        let warning = f.error.as_deref().unwrap();
        assert!(warning.contains("drafts") && warning.contains("Outbox") && warning.contains("scheduled"));
    });
    assert!(rec.take().is_empty());
    assert_eq!(store.list_drafts().unwrap(), drafts);
    assert_eq!(store.outbox_list().unwrap(), queued);

    let confirm = center(cx, "form-remove");
    cx.simulate_click(confirm, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::RemoveAccount(account)]);
    let setup = AccountSetup {
        store: &store,
        backend: &FakeBackend::new(),
        secrets: secrets.as_ref(),
        authorizer: &FakeAuthorizer { refuse: true },
        credentials: &StoredCredentials::new(secrets.clone(), OAuthClients::default()),
    };
    setup.remove(account).unwrap();
    assert_eq!(store.list_accounts().unwrap(), [keep]);
    assert!(secrets.get(account, SecretKind::Password).unwrap().is_none());
    assert_eq!(secrets.get(other, SecretKind::Password).unwrap().as_deref(), Some("saved"));
    assert_eq!(store.list_drafts().unwrap(), [drafts.into_iter().find(|d| d.account == other).unwrap()]);
    assert_eq!(store.outbox_list().unwrap(), [queued.into_iter().find(|m| m.account == other).unwrap()]);
}

fn store_with_gmail_app_password() -> (Store, rustle_domain::AccountId) {
    let store = Store::open_in_memory().unwrap();
    let mut cfg = preset(Provider::Gmail, "me@gmail.com", "Me");
    cfg.auth = rustle_domain::AuthKind::Password;
    let account = store.insert_account(&cfg).unwrap();
    store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    (store, account)
}

#[gpui::test]
fn an_existing_gmail_account_can_switch_from_an_app_password(cx: &mut TestAppContext) {
    let (store, account) = store_with_gmail_app_password();
    let (view, rec, cx) = open_with(cx, store);
    open_account_dialog(cx);
    let browser = center(cx, "gmail-browser");
    cx.simulate_click(browser, Modifiers::none());
    let submit = center(cx, "form-submit");
    cx.simulate_click(submit, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::UseGoogle(account)]);
    cx.simulate_keystrokes("escape");
    assert!(form_of(&view, cx).is_none());
    assert!(view.read_with(cx, |v, _| v.form_attempt.is_none()));
}

#[gpui::test]
fn choosing_an_app_password_cancels_google_and_ignores_late_results(cx: &mut TestAppContext) {
    let (store, account) = store_with_gmail_app_password();
    let (view, rec, cx) = open_with(cx, store);
    open_account_dialog(cx);
    let browser = center(cx, "gmail-browser");
    cx.simulate_click(browser, Modifiers::none());
    let submit = center(cx, "form-submit");
    cx.simulate_click(submit, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::UseGoogle(account)]);
    let google = view.read_with(cx, |v, _| v.form_attempt.clone().unwrap());

    let choice = center(cx, "gmail-app-password");
    cx.simulate_click(choice, Modifiers::none());
    assert!(cx.debug_bounds("form-busy").is_none());
    assert!(view.read_with(cx, |v, _| v.form_attempt.is_none()));
    assert!(rec.take().is_empty());
    cx.simulate_input("new app password");
    cx.simulate_keystrokes("enter");
    match &rec.take()[..] {
        [Command::SignIn { account: id, password: Some(p), servers: None }] => {
            assert_eq!(*id, account);
            assert_eq!(p.expose(), "newapppassword");
        }
        other => panic!("expected a password sign-in, got {other:?}"),
    }
    let current = view.read_with(cx, |v, _| v.form_attempt.clone().unwrap());
    assert_ne!(current, google);
    for result in [
        Event::SignedIn { account },
        Event::AccountSetupFailed { account: Some(account), error: "old browser error".into() },
    ] {
        rec.events.try_send(Event::SetupFinished { attempt: google.clone(), result: Box::new(result) }).unwrap();
    }
    cx.run_until_parked();
    form_of(&view, cx).unwrap().read_with(cx, |f, _| assert!(f.app_password && f.busy && f.error.is_none()));
    let result = Box::new(Event::SignedIn { account });
    rec.events.try_send(Event::SetupFinished { attempt: current, result }).unwrap();
    cx.run_until_parked();
    assert!(form_of(&view, cx).is_none());
}

#[gpui::test]
fn switching_providers_cancels_a_pending_browser_add(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.open_form(Mode::Add, cx));
    cx.run_until_parked();
    cx.simulate_input("me@gmail.com");
    cx.simulate_keystrokes("enter");
    assert!(matches!(&rec.take()[..], [Command::AddAccount { password: None, .. }]));
    let attempt = view.read_with(cx, |v, _| v.form_attempt.clone().unwrap());
    let imap = center(cx, "kind-imap");
    cx.simulate_click(imap, Modifiers::none());
    assert!(view.read_with(cx, |v, _| v.form_attempt.is_none()));
    let result = Box::new(Event::AccountSetupFailed { account: None, error: "old browser error".into() });
    rec.events.try_send(Event::SetupFinished { attempt, result }).unwrap();
    cx.run_until_parked();
    form_of(&view, cx).unwrap().read_with(cx, |f, _| {
        assert_eq!(f.kind, crate::account_form::Kind::Imap);
        assert!(!f.busy && f.error.is_none());
    });
}

#[gpui::test]
fn the_calendar_and_contacts_hints_point_to_account_settings(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    for event in [
        Event::CalendarFailed { account, error: "expired".into(), needs_sign_in: true },
        Event::ContactsFailed { account, error: "expired".into(), needs_sign_in: true },
    ] {
        view.update(cx, |v, _| {
            v.state.apply_event(&event);
            assert!(matches!(&v.state.status, Status::Error(s) if s.contains("gear")));
        });
    }
    open_account_dialog(cx);
    assert!(view.read_with(cx, |v, _| v.form.is_some()));
}
