//! Which sign-in ids the phone keeps after a transfer from the computer.

use rustle_accounts::{OAuthClients, oauth::ClientConfig};
use rustle_domain::Provider;
use rustle_transfer::{Bundle, MovedClient};

use super::{other_id, sign_in_ids};

fn ids(id: &str) -> Option<ClientConfig> {
    Some(ClientConfig { client_id: id.into(), client_secret: None })
}

#[test]
fn the_ids_of_an_account_on_the_phone_are_not_replaced() {
    let moved = |id: &str| Some(MovedClient { client_id: id.into(), client_secret: None });
    let bundle = Bundle { google: moved("computer-g"), microsoft: moved("computer-m"), ..Default::default() };
    let own = OAuthClients { google: ids("phone-g"), microsoft: ids("phone-m") };
    let google = |c: &OAuthClients| c.google.as_ref().map(|c| c.client_id.clone());
    let microsoft = |c: &OAuthClients| c.microsoft.as_ref().map(|c| c.client_id.clone());

    // Gmail is signed in on the phone with its own id; no Outlook account yet.
    let kept = sign_in_ids(own, &bundle, &[Provider::Gmail]);
    assert_eq!(google(&kept).as_deref(), Some("phone-g"));
    assert_eq!(microsoft(&kept).as_deref(), Some("computer-m"));

    // A phone without ids takes the computer's.
    let kept = sign_in_ids(OAuthClients::default(), &bundle, &[Provider::Gmail]);
    assert_eq!(google(&kept).as_deref(), Some("computer-g"));
}

#[test]
fn a_sign_in_made_with_another_id_cannot_move() {
    let moved = Some(MovedClient { client_id: "computer-g".into(), client_secret: None });
    let bundle = Bundle { google: moved, ..Default::default() };
    let with = |id| OAuthClients { google: ids(id), microsoft: None };
    assert!(other_id(&with("phone-g"), &bundle, Provider::Gmail));
    assert!(!other_id(&with("computer-g"), &bundle, Provider::Gmail));
    assert!(!other_id(&with("phone-g"), &bundle, Provider::Microsoft));
}
