//! Moving accounts to a phone, from the store on the computer to what the phone receives.

use std::net::Ipv4Addr;
use std::sync::Mutex;

use rustle_accounts::credentials::server_password;
use rustle_accounts::oauth::ClientConfig;
use rustle_accounts::{MemorySecrets, StoredCredentials, preset};
use rustle_domain::Address;
use rustle_transfer::Receiver;

use super::*;

const HERE: LocalNet = LocalNet { address: Ipv4Addr::LOCALHOST, netmask: Ipv4Addr::new(255, 0, 0, 0) };

struct World {
    sources: Sources,
    own: AccountId,
    gmail: AccountId,
    telenet: AccountId,
}

fn clients() -> OAuthClients {
    let client = |id: &str| Some(ClientConfig { client_id: id.into(), client_secret: Some("client-hush".into()) });
    OAuthClients { google: client("google-id"), microsoft: client("microsoft-id") }
}

/// An account with its own servers, a Gmail sign-in, and one whose password is lost.
fn world() -> World {
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    let own_config = preset(Provider::Custom, "me@example.org", "Own");
    let own = store.insert_account(&own_config).unwrap();
    secrets.set(own, SecretKind::ServerPassword, server_password(&own_config, &Secret::new("pw-1")).expose()).unwrap();
    store.set_signature(own, "Groetjes").unwrap();
    store.set_aliases(own, &[Address { name: None, email: "info@example.org".into() }]).unwrap();
    let mut gmail_config = preset(Provider::Gmail, "me@gmail.com", "Gmail");
    gmail_config.auth = AuthKind::OAuth2;
    let gmail = store.insert_account(&gmail_config).unwrap();
    secrets.set(gmail, SecretKind::RefreshToken, "rt-1").unwrap();
    let telenet = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Telenet")).unwrap();
    let credentials = Arc::new(StoredCredentials::new(secrets.clone(), clients()));
    World { sources: Sources { store, secrets, credentials }, own, gmail, telenet }
}

impl World {
    fn pick(&self, accounts: &[AccountId], secrets: bool) -> PhonePick {
        PhonePick { accounts: accounts.iter().map(|a| (*a, "Teal".into())).collect(), secrets, clients: clients() }
    }
}

/// Run a transfer with a phone that scans at once. `answer` is what the user does at the digits.
async fn run(
    world: &World,
    answer: Option<PhonePick>,
) -> (Result<PhoneStep, TransferError>, Result<Bundle, TransferError>) {
    let (confirm, confirmed) = oneshot::channel();
    let (qr_out, qr_in) = oneshot::channel();
    let (qr_out, confirm) = (Mutex::new(Some(qr_out)), Mutex::new(Some(confirm)));
    let digits = Mutex::new(String::new());
    let tell = |step| match step {
        PhoneStep::Scan { qr, .. } => drop(qr_out.lock().unwrap().take().unwrap().send(qr)),
        PhoneStep::Compare { code, .. } => {
            *digits.lock().unwrap() = code.digits().to_string();
            let confirm = confirm.lock().unwrap().take().unwrap();
            if let Some(pick) = answer.clone() {
                confirm.send(pick).unwrap();
            }
        }
        PhoneStep::Ended(why) => assert_eq!(why, TransferError::Cancelled),
        other => panic!("{other:?}"),
    };
    let phone = async {
        let mut phone = Receiver::connect(qr_in.await.unwrap().expose(), Limits::default()).await?;
        let code = phone.code().digits().to_string();
        let got = phone.receive().await;
        assert_eq!(code, *digits.lock().unwrap(), "the same digits on both");
        phone.saved(got.is_ok()).await;
        got
    };
    tokio::join!(move_to_phone(&world.sources, &[HERE], Limits::default(), confirmed, &tell), phone)
}

#[tokio::test]
async fn picked_accounts_arrive_with_their_settings_and_secrets() {
    let w = world();
    let (done, got) = run(&w, Some(w.pick(&[w.gmail, w.own, w.telenet], true))).await;
    let got = got.unwrap();
    assert_eq!(done, Ok(PhoneStep::Moved { accounts: 3, sign_in: vec!["Telenet".into()] }), "that one has no password");
    let names: Vec<&str> = got.accounts.iter().map(|a| a.config.display_name.as_str()).collect();
    assert_eq!(names, ["Gmail", "Own", "Telenet"], "the order of the folder list");
    assert_eq!(got.accounts[0].secret, Some(MovedSecret::RefreshToken(Secret::new("rt-1"))));
    let own = &got.accounts[1];
    assert_eq!(own.secret, Some(MovedSecret::Password(Secret::new("pw-1"))), "without the server names around it");
    assert_eq!((own.signature.as_str(), own.aliases.len(), own.colour.as_deref()), ("Groetjes", 1, Some("Teal")));
    assert_eq!(own.config, w.sources.store.get_account(w.own).unwrap().config);
    assert_eq!(got.google.unwrap().client_id, "google-id");
    assert_eq!(got.microsoft, None, "no Outlook account was picked");
}

#[tokio::test]
async fn an_account_that_was_not_picked_stays_here() {
    let w = world();
    let (_, got) = run(&w, Some(w.pick(&[w.telenet], true))).await;
    let got = got.unwrap();
    assert_eq!(got.accounts.len(), 1);
    assert_eq!((got.google, got.microsoft), (None, None));
}

#[tokio::test]
async fn without_passwords_none_is_sent() {
    let w = world();
    let (done, got) = run(&w, Some(w.pick(&[w.own, w.gmail], false))).await;
    assert!(got.unwrap().accounts.iter().all(|a| a.secret.is_none()));
    assert_eq!(done, Ok(PhoneStep::Moved { accounts: 2, sign_in: vec!["Own".into(), "Gmail".into()] }));
}

/// Without the user's own ids a sign-in cannot be renewed on the phone, so it does not leave.
#[tokio::test]
async fn a_sign_in_without_its_ids_is_not_sent() {
    let w = world();
    let pick = PhonePick { clients: OAuthClients::default(), ..w.pick(&[w.gmail], true) };
    let (done, got) = run(&w, Some(pick)).await;
    assert_eq!(got.unwrap().accounts[0].secret, None);
    assert_eq!(done, Ok(PhoneStep::Moved { accounts: 1, sign_in: vec!["Gmail".into()] }));
}

/// The servers were changed and the password still belongs to the old ones.
#[tokio::test]
async fn a_password_of_other_servers_is_not_sent() {
    let w = world();
    let mut config = w.sources.store.get_account(w.own).unwrap().config;
    config.imap.host = "imap.elsewhere.org".into();
    w.sources.store.set_servers(w.own, &config.imap, &config.smtp).unwrap();
    let (_, got) = run(&w, Some(w.pick(&[w.own], true))).await;
    assert_eq!(got.unwrap().accounts[0].secret, None);
}

#[tokio::test]
async fn cancel_or_nothing_left_to_send_ends_it_on_both_sides() {
    let w = world();
    let (done, got) = run(&w, None).await;
    assert_eq!((done, got.err()), (Err(TransferError::Cancelled), Some(TransferError::Cancelled)));
    w.sources.store.delete_account(w.own).unwrap();
    let (done, got) = run(&w, Some(w.pick(&[w.own], true))).await;
    assert_eq!((done, got.err()), (Err(TransferError::Cancelled), Some(TransferError::Cancelled)), "removed meanwhile");
}

/// Confirm can only answer digits that are on the screen.
#[tokio::test]
async fn a_confirm_before_the_digits_ends_the_transfer() {
    let w = world();
    let (confirm, confirmed) = oneshot::channel();
    confirm.send(w.pick(&[w.own], true)).unwrap();
    let steps = Mutex::new(0);
    let tell = |_| *steps.lock().unwrap() += 1;
    let done = move_to_phone(&w.sources, &[HERE], Limits::default(), confirmed, &tell).await;
    assert_eq!(done, Err(TransferError::Cancelled));
    assert_eq!(*steps.lock().unwrap(), 1, "only the QR code was shown");
}

#[test]
fn logs_and_debug_text_hold_no_secret() {
    let w = world();
    let pick = w.pick(&[w.own], true);
    let command = crate::Command::ConfirmPhone { request: 7, pick: Box::new(pick) };
    for text in [command.summary(), format!("{command:?}")] {
        assert!(!text.contains("hush"), "the log or debug text shows a secret");
    }
}
