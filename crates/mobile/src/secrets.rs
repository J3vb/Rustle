//! Passwords, sign-in tokens and the database key live in the phone's Keystore. Kotlin
//! does the storing; this adapts it to the two traits the core already uses.

use std::sync::Arc;

use rustle_accounts::{AccountsError, SecretKind, SecretStore};
use rustle_domain::AccountId;
use rustle_storage::KeySlot;

use crate::CoreError;

/// Implemented in Kotlin. Values must be encrypted with a key from the Android Keystore
/// and must never be logged or backed up.
#[uniffi::export(with_foreign)]
pub trait PhoneSecrets: Send + Sync {
    fn read(&self, name: String) -> Result<Option<String>, CoreError>;
    fn write(&self, name: String, value: String) -> Result<(), CoreError>;
    /// Removing a name that is not there is fine.
    fn remove(&self, name: String) -> Result<(), CoreError>;
}

const DATABASE_KEY: &str = "database-key";

fn entry_name(account: AccountId, kind: SecretKind) -> String {
    let kind = match kind {
        SecretKind::Password => "password",
        SecretKind::ServerPassword => "server_password",
        SecretKind::RefreshToken => "refresh_token",
    };
    format!("account-{}-{kind}", account.0)
}

pub(crate) struct Keystore(pub(crate) Arc<dyn PhoneSecrets>);

fn secret_error(e: CoreError) -> AccountsError {
    AccountsError::Secret(e.to_string())
}

impl SecretStore for Keystore {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        self.0.read(entry_name(account, kind)).map_err(secret_error)
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        self.0.write(entry_name(account, kind), value.to_string()).map_err(secret_error)
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        self.0.remove(entry_name(account, kind)).map_err(secret_error)
    }
}

impl KeySlot for Keystore {
    fn load(&self) -> Result<Option<String>, String> {
        self.0.read(DATABASE_KEY.to_string()).map_err(|e| e.to_string())
    }

    fn save(&self, value: &str) -> Result<(), String> {
        self.0.write(DATABASE_KEY.to_string(), value.to_string()).map_err(|e| e.to_string())
    }
}
