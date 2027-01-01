//! Taking the accounts over from Rustle on the computer: the app scans the QR code, shows
//! the digits, and saves what comes over after Confirm (`rustle-transfer`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use rustle_accounts::{OAuthClients, oauth::ClientConfig};
use rustle_domain::{AuthKind, Provider, Secret};
use rustle_engine::Command;
use rustle_engine::setup::keep_moved_account;
use rustle_transfer::{Bundle, Limits, MovedAccount, MovedClient, MovedSecret, Receiver, TransferError};
use tokio::sync::Notify;
use tracing::{info, instrument, warn};

use crate::CoreError;
use crate::mailbox::Mailbox;

/// Where the colours of the moved accounts are kept: mail address to colour name.
const COLOURS: &str = "account_colours";

#[derive(uniffi::Record)]
pub struct Moved {
    pub added: u32,
    /// One line that can be shown for every account that was not added.
    pub missed: Vec<String>,
}

/// A connection to the computer. Dropping it hangs up.
#[derive(uniffi::Object)]
pub struct ComputerLink {
    mailbox: Arc<Mailbox>,
    code: String,
    receiver: Mutex<Option<Receiver>>,
    hang_up: Notify,
}

#[uniffi::export(async_runtime = "tokio")]
impl Mailbox {
    /// `scanned` is the text of the QR code. It holds a key: it is never logged.
    #[instrument(skip_all)]
    pub async fn scan_computer(self: Arc<Self>, scanned: String) -> Result<Arc<ComputerLink>, CoreError> {
        let receiver = Receiver::connect(&scanned, Limits::default()).await.map_err(CoreError::new)?;
        let code = receiver.code().spaced();
        Ok(Arc::new(ComputerLink { mailbox: self, code, receiver: Mutex::new(Some(receiver)), hang_up: Notify::new() }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ComputerLink {
    /// The digits, as the computer shows them.
    pub fn code(&self) -> String {
        self.code.clone()
    }

    /// Wait for Confirm on the computer and save the accounts.
    #[instrument(skip_all)]
    pub async fn receive(&self) -> Result<Moved, CoreError> {
        let receiver = self.receiver.lock().unwrap_or_else(PoisonError::into_inner).take();
        let mut receiver = receiver.ok_or_else(|| CoreError::new("Scan the code again."))?;
        let bundle = tokio::select! {
            biased;
            () = self.hang_up.notified() => Err(TransferError::Cancelled),
            bundle = receiver.receive() => bundle,
        };
        let bundle = bundle.map_err(CoreError::new)?;
        let kept = self.mailbox.keep_moved(&bundle);
        receiver.saved(matches!(&kept, Ok((_, false)))).await;
        let (moved, _) = kept?;
        info!(added = moved.added, missed = moved.missed.len(), "accounts from the computer");
        if moved.added > 0 {
            self.mailbox.send(Command::SyncAll)?;
            self.mailbox.events.changed();
        }
        Ok(moved)
    }

    /// Hang up. A `receive` that is waiting stops; accounts that already came in are saved.
    pub fn cancel(&self) {
        self.hang_up.notify_one();
        self.receiver.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

fn client(moved: MovedClient) -> ClientConfig {
    ClientConfig { client_id: moved.client_id, client_secret: moved.client_secret.map(|s| s.expose().to_string()) }
}

/// The phone's ids after a transfer. Where an account of that provider is signed in here
/// already, its id stays: the sign-in was made with it.
fn sign_in_ids(mut own: OAuthClients, bundle: &Bundle, signed_in: &[Provider]) -> OAuthClients {
    let keep = |provider, id: &Option<ClientConfig>| id.is_some() && signed_in.contains(&provider);
    if !keep(Provider::Gmail, &own.google) {
        own.google = bundle.google.clone().map(client).or(own.google);
    }
    if !keep(Provider::Microsoft, &own.microsoft) {
        own.microsoft = bundle.microsoft.clone().map(client).or(own.microsoft);
    }
    own
}

/// Whether a sign-in of `provider` from the computer cannot work here: it was made with
/// an id other than the one the phone keeps.
fn other_id(kept: &OAuthClients, bundle: &Bundle, provider: Provider) -> bool {
    let (kept, moved) = match provider {
        Provider::Gmail => (&kept.google, &bundle.google),
        Provider::Microsoft => (&kept.microsoft, &bundle.microsoft),
        _ => return false,
    };
    matches!((kept, moved), (Some(k), Some(m)) if k.client_id != m.client_id)
}

impl Mailbox {
    /// Also says whether saving failed for one of them, so the computer can tell.
    pub(crate) fn keep_moved(&self, bundle: &Bundle) -> Result<(Moved, bool), CoreError> {
        let ids = self.keep_sign_in_ids(bundle)?;
        let here: Vec<String> = self.store.list_accounts()?.into_iter().map(|a| a.config.email).collect();
        let mut colours = self.colours()?;
        let mut moved = Moved { added: 0, missed: Vec::new() };
        let mut failed = false;
        for account in &bundle.accounts {
            let name = &account.config.email;
            if account.config.auth == AuthKind::OAuth2
                && !here.iter().any(|h| h.eq_ignore_ascii_case(name))
                && other_id(&ids, bundle, account.config.provider)
            {
                failed |= account.secret.is_some();
                moved.missed.push(format!("{name} uses another sign-in id on the computer. Add it here yourself."));
                continue;
            }
            match self.keep_one(account) {
                Ok(Some(())) => {
                    moved.added += 1;
                    if let Some(colour) = &account.colour {
                        colours.insert(name.clone(), colour.clone());
                    }
                }
                Ok(None) => moved.missed.push(format!("{name} is already on this phone.")),
                Err(e) => {
                    failed |= account.secret.is_some();
                    warn!(error = %e, "an account from the computer was not saved");
                    moved.missed.push(format!("{name}: {e}"));
                }
            }
        }
        self.keep_colours(&colours)?;
        Ok((moved, failed))
    }

    fn keep_one(&self, account: &MovedAccount) -> Result<Option<()>, CoreError> {
        let secret: &Secret = match (&account.secret, account.config.auth) {
            (Some(MovedSecret::Password(secret)), AuthKind::Password)
            | (Some(MovedSecret::RefreshToken(secret)), AuthKind::OAuth2) => secret,
            _ => {
                return Err(CoreError::new(
                    "its password or sign-in did not come along. Add it here yourself, or send it again with passwords.",
                ));
            }
        };
        let added =
            keep_moved_account(&self.store, self.secrets.as_ref(), &account.config, secret).map_err(CoreError::new)?;
        let Some(id) = added else { return Ok(None) };
        self.store.set_signature(id, &account.signature)?;
        self.store.set_aliases(id, &account.aliases)?;
        Ok(Some(()))
    }

    /// The user's own Google and Microsoft ids: a moved sign-in only works with these.
    fn keep_sign_in_ids(&self, bundle: &Bundle) -> Result<OAuthClients, CoreError> {
        if bundle.google.is_none() && bundle.microsoft.is_none() {
            return Ok(OAuthClients::default());
        }
        // A file that cannot be read is replaced.
        let ids = OAuthClients::load(&self.oauth_file).unwrap_or_default();
        let signed_in: Vec<Provider> = self
            .store
            .list_accounts()?
            .into_iter()
            .filter(|a| a.config.auth == AuthKind::OAuth2)
            .map(|a| a.config.provider)
            .collect();
        let ids = sign_in_ids(ids, bundle, &signed_in);
        ids.save(&self.oauth_file).map_err(CoreError::new)?;
        Ok(ids)
    }

    pub(crate) fn keep_colours(&self, colours: &BTreeMap<String, String>) -> Result<(), CoreError> {
        let text = serde_json::to_string(colours).map_err(CoreError::new)?;
        self.store.set_ui_state(COLOURS, &text)?;
        Ok(())
    }

    pub(crate) fn colours(&self) -> Result<BTreeMap<String, String>, CoreError> {
        let text = self.store.ui_state(COLOURS)?;
        Ok(text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests;
