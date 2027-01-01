//! Moving accounts to a phone with a QR code: the engine's side of `rustle-transfer`.
//!
//! One transfer at a time. Passwords are only read from the secret store after the user
//! pressed Confirm, and only for the accounts that were picked.

use std::sync::{Arc, PoisonError};
use std::time::Duration;

use rustle_accounts::{CredentialSource, Credentials, OAuthClients, SecretKind, SecretStore};
use rustle_domain::{Account, AccountId, AuthKind, Provider, Secret};
use rustle_storage::Store;
use rustle_transfer::{
    Bundle, Code, Limits, LocalNet, MovedAccount, MovedClient, MovedSecret, Offer, QrText, TransferError,
};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use super::{Engine, Event};

/// What the user picked in the window with the QR code, sent along with Confirm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhonePick {
    /// In the order of the folder list, each with the name of its colour.
    pub accounts: Vec<(AccountId, String)>,
    /// Passwords and sign-ins go along.
    pub secrets: bool,
    /// The user's own Gmail and Outlook ids; only those a picked account needs are sent.
    pub clients: OAuthClients,
}

/// Where a transfer is, for the window with the QR code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneStep {
    /// Show this QR code.
    Scan { qr: QrText, works_for: Duration },
    /// A phone scanned it: show the digits and let the user confirm.
    Compare { code: Code, works_for: Duration },
    /// The transfer is done. `accounts`: how many the phone adds. `sign_in`: the names of those
    /// that went without a password or sign-in, which the phone does not add.
    Moved { accounts: usize, sign_in: Vec<String> },
    /// It did not happen. The text of the error is for the user.
    Ended(TransferError),
}

/// The transfer that is going on. Dropping `confirm` cancels it.
pub(super) struct PhoneMove {
    request: u64,
    confirm: oneshot::Sender<PhonePick>,
}

/// Where the accounts and their secrets are read from.
struct Sources {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    credentials: Arc<dyn CredentialSource>,
}

impl Engine {
    /// Make a QR code and wait for a phone. An earlier one stops working.
    pub(super) fn show_phone_code(self: &Arc<Self>, request: u64) {
        let (confirm, confirmed) = oneshot::channel();
        *self.phone.lock().unwrap_or_else(PoisonError::into_inner) = Some(PhoneMove { request, confirm });
        let me = self.clone();
        self.spawn_reading(async move {
            let sources = Sources {
                store: me.cfg.store.clone(),
                secrets: me.cfg.secrets.clone(),
                credentials: me.cfg.credentials.clone(),
            };
            // The event channel has no limit, so this never waits.
            let tell = |step| drop(me.events.try_send(Event::Phone { request, step }));
            match move_to_phone(&sources, &LocalNet::list(), Limits::default(), confirmed, &tell).await {
                Ok(moved) => tell(moved),
                // The user cancelled here: the window knows already.
                Err(TransferError::Cancelled) => {}
                Err(e) => {
                    info!(reason = %e, "no accounts moved to a phone");
                    tell(PhoneStep::Ended(e));
                }
            }
        });
    }

    /// The user compared the digits and pressed Confirm in the window of this request.
    pub(super) fn confirm_phone(&self, request: u64, pick: PhonePick) {
        match self.take_phone(request) {
            // When the transfer just ended, its own event says why.
            Some(phone) => drop(phone.confirm.send(pick)),
            None => debug!("Confirm for a QR code that is gone"),
        }
    }

    pub(super) fn cancel_phone(&self, request: u64) {
        drop(self.take_phone(request));
    }

    fn take_phone(&self, request: u64) -> Option<PhoneMove> {
        self.phone.lock().unwrap_or_else(PoisonError::into_inner).take_if(|p| p.request == request)
    }
}

/// The whole transfer. `confirmed` brings the user's pick; when its other end is dropped, the
/// user cancelled.
async fn move_to_phone(
    sources: &Sources,
    nets: &[LocalNet],
    limits: Limits,
    mut confirmed: oneshot::Receiver<PhonePick>,
    tell: &(dyn Fn(PhoneStep) + Send + Sync),
) -> Result<PhoneStep, TransferError> {
    let offer = Offer::open_on(nets, limits).await?;
    tell(PhoneStep::Scan { qr: offer.qr().clone(), works_for: limits.scan });
    let phone = tokio::select! {
        phone = offer.phone() => phone?,
        // Also a Confirm that comes before there is anything to compare.
        _ = &mut confirmed => return Err(TransferError::Cancelled),
    };
    tell(PhoneStep::Compare { code: phone.code().clone(), works_for: limits.confirm });
    let pick = tokio::select! {
        pick = &mut confirmed => pick,
        why = phone.ended() => return Err(why),
    };
    let Ok(pick) = pick else {
        phone.cancel().await;
        return Err(TransferError::Cancelled);
    };
    let (bundle, sign_in) = gather(sources, &pick).await;
    if bundle.accounts.is_empty() {
        phone.cancel().await;
        // The user did not cancel this: the picked accounts were removed meanwhile.
        tell(PhoneStep::Ended(TransferError::Cancelled));
        return Err(TransferError::Cancelled);
    }
    phone.send(&bundle).await?;
    // The phone only adds an account that came with its password or sign-in.
    let accounts = bundle.accounts.iter().filter(|a| a.secret.is_some()).count();
    Ok(PhoneStep::Moved { accounts, sign_in })
}

/// The picked accounts with everything the phone needs, and the names of those without a secret.
async fn gather(sources: &Sources, pick: &PhonePick) -> (Bundle, Vec<String>) {
    let mut bundle = Bundle::default();
    let mut sign_in = Vec::new();
    for (id, colour) in &pick.accounts {
        let Ok(account) = sources.store.get_account(*id) else {
            warn!(account = %id, "account is gone; not moved to the phone");
            continue;
        };
        // A moved sign-in only works with the ids it was made with: without them it stays here.
        let mut usable = true;
        if account.config.auth == AuthKind::OAuth2 {
            let moved = |client: &rustle_accounts::oauth::ClientConfig| MovedClient {
                client_id: client.client_id.clone(),
                client_secret: client.client_secret.clone().map(Secret::new),
            };
            usable = match account.config.provider {
                Provider::Gmail => {
                    bundle.google = pick.clients.google.as_ref().map(moved);
                    bundle.google.is_some()
                }
                Provider::Microsoft => {
                    bundle.microsoft = pick.clients.microsoft.as_ref().map(moved);
                    bundle.microsoft.is_some()
                }
                Provider::Telenet | Provider::Custom => true,
            };
        }
        let secret = if pick.secrets && usable { secret_of(sources, &account).await } else { None };
        if secret.is_none() {
            sign_in.push(account.config.display_name.clone());
        }
        bundle.accounts.push(MovedAccount {
            signature: sources.store.signature(*id).unwrap_or_else(|e| {
                warn!(account = %id, error = %e, "could not read the signature; moved without it");
                String::new()
            }),
            aliases: sources.store.aliases(*id).unwrap_or_else(|e| {
                warn!(account = %id, error = %e, "could not read the send-as addresses; moved without them");
                Vec::new()
            }),
            colour: Some(colour.clone()),
            config: account.config,
            secret,
        });
    }
    (bundle, sign_in)
}

async fn secret_of(sources: &Sources, account: &Account) -> Option<MovedSecret> {
    let found = match account.config.auth {
        // Through the login code: it checks that the password belongs to these servers.
        AuthKind::Password => sources.credentials.credentials(account).await.map(|login| match &login {
            Credentials::Password(password) => Some(MovedSecret::Password(Secret::new(password.as_str()))),
            Credentials::OAuth2 { .. } => None,
        }),
        AuthKind::OAuth2 => sources
            .secrets
            .get(account.id, SecretKind::RefreshToken)
            .map(|token| token.map(|token| MovedSecret::RefreshToken(Secret::new(token)))),
    };
    found.unwrap_or_else(|e| {
        warn!(account = %account.id, error = %e, "no usable password or sign-in; moved without it");
        None
    })
}

#[cfg(test)]
mod tests;
