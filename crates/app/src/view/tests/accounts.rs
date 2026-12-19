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
    match &rec.take()[..] {
        [Command::SignIn { servers: Some((imap, smtp)), .. }] => {
            assert_eq!((imap.host.as_str(), imap.port), ("mail.example.org", 993));
            assert_eq!((smtp.port, smtp.security), (465, rustle_domain::Security::Tls));
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn removing_an_account_warns_about_local_mail_before_sending_the_command(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    open_account_dialog(cx);
    let at = center(cx, "form-remove");
    cx.simulate_click(at, Modifiers::none());
    let form = view.read_with(cx, |v, _| v.form.as_deref().cloned()).unwrap();
    form.read_with(cx, |f, _| {
        let warning = f.error.as_deref().unwrap();
        assert!(warning.contains("drafts") && warning.contains("Outbox") && warning.contains("scheduled"));
    });
    assert!(rec.take().is_empty());
}
