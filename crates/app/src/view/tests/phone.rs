//! "Set up your phone": from Settings to the window with the QR code, and what ends it.

use std::time::Duration;

use rustle_engine::{PhonePick, PhoneStep, TransferError};
use rustle_storage::{KeySlot, MemorySlot, Vault};
use rustle_transfer::{Code, QrText};

use super::*;
use crate::phone_window::PhoneWindow;

const TWO_MINUTES: Duration = Duration::from_secs(120);

fn scan() -> PhoneStep {
    PhoneStep::Scan { qr: QrText::sample(), works_for: TWO_MINUTES }
}

fn compare() -> PhoneStep {
    PhoneStep::Compare { code: Code::sample(), works_for: TWO_MINUTES }
}

fn phone_window(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<VisualTestContext> {
    let window = view.read_with(cx, |v, _| v.phone_window())?;
    window.read_with(cx, |_, _| ()).ok()?;
    Some(VisualTestContext::from_window(window.into(), cx))
}

fn phone_windows(cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| cx.windows().iter().filter(|w| w.downcast::<PhoneWindow>().is_some()).count())
}

fn say(rec: &crate::link::Recorder, request: u64, step: PhoneStep, cx: &mut VisualTestContext) {
    rec.events.try_send(Event::Phone { request, step }).unwrap();
    cx.run_until_parked();
}

/// The commands about the phone since the last look.
fn phone_commands(rec: &crate::link::Recorder) -> Vec<Command> {
    let ours = |c: &Command| {
        matches!(c, Command::ShowPhoneCode { .. } | Command::ConfirmPhone { .. } | Command::CancelPhone { .. })
    };
    rec.take().into_iter().filter(ours).collect()
}

fn show(view: &Entity<MailView>, cx: &mut VisualTestContext) {
    open_settings_dialog(view, cx);
    pick(cx, "set-up-phone");
    cx.run_until_parked();
}

/// Sets a made-up unlock password and gives it back.
fn use_password(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    let password = format!("{}-made-up", std::process::id()).repeat(2);
    let slot: Arc<dyn KeySlot> = Arc::new(MemorySlot::default());
    let key = Vault::new(&*slot).open_without_password().unwrap().unwrap();
    Vault::new(&*slot).set_password(&key, &password).unwrap();
    view.update(cx, |v, cx| v.use_security(Some(crate::lock::Security { slot, key }), cx));
    password
}

#[gpui::test]
fn from_settings_to_confirm(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_folder_tree();
    let accounts: Vec<_> = store.list_accounts().unwrap().iter().map(|a| a.id).collect();
    let (view, rec, cx) = open_with(cx, store);
    let file = dir.path().join("oauth_clients.toml");
    let clients = OAuthClients {
        microsoft: Some(rustle_accounts::oauth::ClientConfig { client_id: "own-id".into(), client_secret: None }),
        ..Default::default()
    };
    clients.save(&file).unwrap();
    view.update(cx, |v, _| v.use_oauth_file(file));
    show(&view, cx);
    assert!(view.read_with(cx, |v, _| v.settings_view.is_none()), "Settings makes room");
    assert!(matches!(phone_commands(&rec)[..], [Command::ShowPhoneCode { request: 1 }]));
    let mut phone = phone_window(&view, cx).expect("the window is open");
    assert_eq!(drawn(&mut phone, &["phone-qr", "phone-digits", "phone-account-0", "phone-account-1"]).len(), 4);

    // Nothing to compare yet: Confirm does nothing.
    say(&rec, 1, scan(), cx);
    click(&mut phone, "phone-confirm");
    assert!(phone_commands(&rec).is_empty());

    say(&rec, 1, compare(), cx);
    click(&mut phone, "phone-account-0");
    click(&mut phone, "phone-confirm");
    let colour = view.read_with(cx, |v, _| v.account_colour(accounts[1]).name().to_string());
    match &phone_commands(&rec)[..] {
        [Command::ConfirmPhone { request: 1, pick }] => {
            assert_eq!(**pick, PhonePick { accounts: vec![(accounts[1], colour)], secrets: true, clients });
        }
        other => panic!("{} commands", other.len()),
    }
    click(&mut phone, "phone-confirm");
    assert!(phone_commands(&rec).is_empty(), "one Confirm is enough");

    say(&rec, 1, PhoneStep::Moved { accounts: 1, sign_in: vec!["Work mail".into()] }, cx);
    assert_eq!(drawn(&mut phone, &["phone-end", "phone-confirm", "phone-new-code"]), ["phone-end"]);
    click(&mut phone, "phone-close");
    assert!(phone_window(&view, cx).is_none());
}

#[gpui::test]
fn passwords_and_accounts_can_stay_here(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    show(&view, cx);
    let mut phone = phone_window(&view, cx).unwrap();
    say(&rec, 1, compare(), cx);
    phone_commands(&rec);
    click(&mut phone, "phone-account-0");
    assert!(phone.debug_bounds("phone-no-account").is_some());
    click(&mut phone, "phone-confirm");
    assert!(phone_commands(&rec).is_empty(), "nothing picked, nothing to send");
    click(&mut phone, "phone-account-0");
    click(&mut phone, "phone-secrets");
    click(&mut phone, "phone-confirm");
    match &phone_commands(&rec)[..] {
        [Command::ConfirmPhone { pick, .. }] => assert!(!pick.secrets && pick.accounts.len() == 1),
        other => panic!("{} commands", other.len()),
    }
}

#[gpui::test]
fn closing_the_window_stops_the_code(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    for close in ["phone-close", "escape"] {
        show(&view, cx);
        let request = match phone_commands(&rec)[..] {
            [Command::ShowPhoneCode { request }] => request,
            ref other => panic!("{} commands", other.len()),
        };
        let mut phone = phone_window(&view, cx).unwrap();
        say(&rec, request, scan(), cx);
        if close == "escape" {
            phone.simulate_keystrokes(close)
        } else {
            click(&mut phone, close)
        }
        cx.run_until_parked();
        assert!(matches!(phone_commands(&rec)[..], [Command::CancelPhone { request: r }] if r == request), "{close}");
        assert_eq!(phone_windows(cx), 0);
    }
}

/// An answer about an earlier QR code must not put its digits next to the new one.
#[gpui::test]
fn a_new_code_ignores_the_old_one(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    show(&view, cx);
    let mut phone = phone_window(&view, cx).unwrap();
    say(&rec, 1, scan(), cx);
    say(&rec, 1, PhoneStep::Ended(TransferError::Expired), cx);
    phone_commands(&rec);
    click(&mut phone, "phone-new-code");
    assert!(matches!(phone_commands(&rec)[..], [Command::ShowPhoneCode { request: 2 }]));
    say(&rec, 1, compare(), cx);
    click(&mut phone, "phone-confirm");
    assert!(phone_commands(&rec).is_empty(), "the digits of the old code are not shown");
    say(&rec, 2, compare(), cx);
    click(&mut phone, "phone-confirm");
    assert!(matches!(phone_commands(&rec)[..], [Command::ConfirmPhone { request: 2, .. }]));
}

#[gpui::test]
fn asking_twice_keeps_one_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    show(&view, cx);
    view.update(cx, |v, cx| v.set_up_phone(cx));
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 1);
    assert_eq!(phone_commands(&rec).len(), 1, "the code on the screen goes on");
}

#[gpui::test]
fn a_stopped_engine_says_so(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    rec.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    show(&view, cx);
    let mut phone = phone_window(&view, cx).unwrap();
    assert!(phone.debug_bounds("phone-end").is_some());
}

/// Anyone at an unlocked computer could otherwise take every password in a minute.
#[gpui::test]
fn the_unlock_password_comes_first(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let password = use_password(&view, cx);
    show(&view, cx);
    assert!(cx.debug_bounds("password-dialog").is_some());
    cx.simulate_input("something else");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("password-dialog-problem").is_some());
    assert_eq!((phone_windows(cx), phone_commands(&rec).len()), (0, 0));

    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input(&password);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("password-dialog").is_none());
    assert_eq!((phone_windows(cx), phone_commands(&rec).len()), (1, 1));
}

#[gpui::test]
fn a_lock_or_quit_closes_the_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    show(&view, cx);
    phone_commands(&rec);
    view.update(cx, |v, cx| v.before_quit(cx));
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 0);
    assert!(matches!(phone_commands(&rec)[..], [Command::CancelPhone { request: 1 }]));

    use_password(&view, cx);
    view.update(cx, |v, cx| v.open_phone_window(cx));
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 1);
    view.update(cx, |v, cx| v.lock_now(crate::away::Why::Asked, cx));
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 0);
    view.update(cx, |v, cx| v.open_phone_window(cx));
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 0, "and none opens behind the lock");
}

/// The lock comes while the window is still being made.
#[gpui::test]
fn a_window_that_opens_during_a_lock_closes(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    use_password(&view, cx);
    view.update(cx, |v, cx| {
        v.open_phone_window(cx);
        v.lock_now(crate::away::Why::Asked, cx);
    });
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 0);
    assert!(phone_commands(&rec).is_empty(), "no QR code was made");
}

/// The password was asked before the window opened. "New QR code" in a window that was left
/// open would hand the passwords to whoever walks by.
#[gpui::test]
fn a_window_left_open_closes_by_itself(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    show(&view, cx);
    let mut phone = phone_window(&view, cx).unwrap();
    say(&rec, 1, PhoneStep::Ended(TransferError::Expired), cx);
    click(&mut phone, "phone-new-code");
    cx.executor().advance_clock(crate::phone_window::LEFT_OPEN);
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 1, "someone is still busy with it");
    say(&rec, 2, PhoneStep::Ended(TransferError::Expired), cx);
    cx.executor().advance_clock(crate::phone_window::LEFT_OPEN);
    cx.run_until_parked();
    assert_eq!(phone_windows(cx), 0);
}

/// Tab goes to the accounts and buttons; Confirm only joins in when there is something to confirm.
#[gpui::test]
fn the_window_works_with_the_keys(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    show(&view, cx);
    let mut phone = phone_window(&view, cx).unwrap();
    say(&rec, 1, compare(), cx);
    phone_commands(&rec);
    let enter = |phone: &mut VisualTestContext| {
        phone.simulate_keystrokes("enter");
        phone.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
        phone.run_until_parked();
    };
    enter(&mut phone);
    assert!(phone_commands(&rec).is_empty(), "Enter by itself confirms nothing");
    phone.simulate_keystrokes("tab tab tab");
    enter(&mut phone);
    assert!(matches!(phone_commands(&rec)[..], [Command::ConfirmPhone { .. }]));
}
