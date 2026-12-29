//! Adding an account, changing it, signing in again and taking it off the phone.

use rustle_accounts::{preset, presets::guess_provider};
use rustle_domain::{AccountId, AuthKind, Provider, Secret};
use rustle_engine::Command;
use rustle_engine::setup::SetupAttempt;
use tracing::{info, instrument};

use crate::mailbox::closed;
use crate::types::{NewAccount, Servers};
use crate::{CoreError, Mailbox};

#[uniffi::export]
impl Mailbox {
    /// Check the login, save the account and start its first sync. Returns its id.
    #[instrument(skip_all)]
    pub async fn add_account(&self, account: NewAccount) -> Result<i64, CoreError> {
        let email = account.email.trim().to_string();
        let provider = guess_provider(&email);
        if provider == Provider::Custom && (account.imap.is_none() || account.smtp.is_none()) {
            return Err(CoreError::new("Enter the incoming and outgoing server for this address."));
        }
        let mut config = preset(provider, &email, account.name.trim());
        // A password was typed: for Gmail that is an app password.
        config.auth = AuthKind::Password;
        if let Some(imap) = account.imap {
            config.imap = imap.into();
        }
        if let Some(smtp) = account.smtp {
            config.smtp = smtp.into();
        }
        let id = self.set_up(Command::AddAccount { config, password: Some(Secret::new(account.password)) }).await?;
        info!(account = %id, "account added");
        Ok(id.0)
    }

    /// The name people see on the mail that goes out. An empty one becomes the address.
    pub fn set_account_name(&self, account: i64, name: String) -> Result<(), CoreError> {
        Ok(self.store.set_display_name(AccountId(account), &name)?)
    }

    /// The text put under new mail from this account. Empty takes it away.
    pub fn set_account_signature(&self, account: i64, signature: String) -> Result<(), CoreError> {
        Ok(self.store.set_signature(AccountId(account), &signature)?)
    }

    /// `colour` is a name from the ten of the computer.
    pub fn set_account_colour(&self, account: i64, colour: String) -> Result<(), CoreError> {
        let email = self.store.get_account(AccountId(account))?.config.email;
        let mut colours = self.colours()?;
        colours.insert(email, colour);
        self.keep_colours(&colours)
    }

    /// A new password, and new servers for an account that has its own. Nothing is kept
    /// unless signing in with them works. Another incoming server means all mail is fetched again.
    #[instrument(skip(self, password, servers))]
    pub async fn sign_in(&self, account: i64, password: String, servers: Option<Servers>) -> Result<(), CoreError> {
        let servers = servers.map(|s| (s.imap.into(), s.smtp.into()));
        let account = AccountId(account);
        self.set_up(Command::SignIn { account, password: Some(Secret::new(password)), servers }).await?;
        Ok(())
    }

    /// Sign a Gmail or Outlook account in again: opens the browser and waits. The account
    /// keeps its mail, drafts and what was not sent yet.
    #[instrument(skip(self))]
    pub async fn sign_in_again(&self, account: i64) -> Result<(), CoreError> {
        let account = AccountId(account);
        if self.store.get_account(account)?.config.auth != AuthKind::OAuth2 {
            return Err(CoreError::new("This account signs in with a password."));
        }
        self.set_up(Command::SignIn { account, password: None, servers: None }).await?;
        info!(%account, "signed in again");
        Ok(())
    }

    /// Take the account and its mail off the phone, with its drafts and unsent mail.
    /// The mail on the server stays.
    #[instrument(skip(self))]
    pub async fn remove_account(&self, account: i64) -> Result<(), CoreError> {
        let attempt = SetupAttempt::for_removal();
        let answer = self.events.wait_for_setup(attempt.clone());
        self.offer_setup(Command::RemoveAccount(AccountId(account)), attempt)?;
        answer.await.map_err(|_| closed())?.map_err(CoreError::new)?;
        Ok(())
    }
}

impl Mailbox {
    fn offer_setup(&self, command: Command, attempt: SetupAttempt) -> Result<(), CoreError> {
        let taken = self.with_engine(|engine| engine.offer_with_attempt(command, Some(attempt)))?;
        if taken { Ok(()) } else { Err(closed()) }
    }

    /// Have the engine check a login and wait for what came of it.
    pub(crate) async fn set_up(&self, command: Command) -> Result<AccountId, CoreError> {
        let attempt = SetupAttempt::default();
        let answer = self.events.wait_for_setup(attempt.clone());
        self.offer_setup(command, attempt.clone())?;
        // Kotlin gives up on the call (the back button): the sign-in stops too.
        let cancel = CancelOnDrop(Some(attempt));
        let id = answer.await.map_err(|_| closed())?.map_err(CoreError::new)?;
        cancel.done();
        Ok(id)
    }
}

struct CancelOnDrop(Option<SetupAttempt>);

impl CancelOnDrop {
    fn done(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(attempt) = self.0.take() {
            // Too late when the account is being saved already; it then stays.
            let stopped = attempt.cancel();
            info!(stopped, "sign-in given up");
        }
    }
}
