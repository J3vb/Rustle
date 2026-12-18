//! Passwords and refresh tokens live in the OS credential store
//! (Windows Credential Manager), never in the database.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use rustle_domain::AccountId;
use tracing::debug;

use crate::AccountsError;

const SERVICE: &str = "rustle";

/// Keyring service name: `"rustle"` by default, or isolated per `RUSTLE_HOME` profile so
/// separate profiles do not overwrite each other's database key or account credentials.
fn service_name() -> String {
    service_name_for(std::env::var_os("RUSTLE_HOME").as_deref())
}

fn service_name_for(home: Option<&std::ffi::OsStr>) -> String {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        return SERVICE.to_string();
    };
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in home.to_string_lossy().as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{SERVICE}-{hash:016x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    Password,
    RefreshToken,
}

impl SecretKind {
    fn as_str(self) -> &'static str {
        match self {
            SecretKind::Password => "password",
            SecretKind::RefreshToken => "refresh_token",
        }
    }
}

fn entry_name(account: AccountId, kind: SecretKind) -> String {
    format!("account-{}-{}", account.0, kind.as_str())
}

pub trait SecretStore: Send + Sync {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError>;
    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError>;
    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError>;

    fn delete_all(&self, account: AccountId) -> Result<(), AccountsError> {
        let pw = self.delete(account, SecretKind::Password);
        let rt = self.delete(account, SecretKind::RefreshToken);
        pw.and(rt)
    }
}

/// The real OS credential store.
#[derive(Default)]
pub struct KeyringSecrets;

impl KeyringSecrets {
    fn entry(account: AccountId, kind: SecretKind) -> Result<keyring::Entry, AccountsError> {
        keyring::Entry::new(&service_name(), &entry_name(account, kind))
            .map_err(|e| AccountsError::Secret(e.to_string()))
    }
}

impl SecretStore for KeyringSecrets {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        match Self::entry(account, kind)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(AccountsError::Secret(e.to_string())),
        }
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        Self::entry(account, kind)?.set_password(value).map_err(|e| AccountsError::Secret(e.to_string()))?;
        debug!(%account, kind = kind.as_str(), "secret saved");
        Ok(())
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        match Self::entry(account, kind)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AccountsError::Secret(e.to_string())),
        }
    }
}

/// The database key's slot in Windows Credential Manager (`rustle` / `database-key`).
#[derive(Default)]
pub struct KeyringKeySlot;

impl KeyringKeySlot {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(&service_name(), "database-key").map_err(|e| e.to_string())
    }
}

impl rustle_storage::KeySlot for KeyringKeySlot {
    fn load(&self) -> Result<Option<String>, String> {
        match Self::entry()?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self, value: &str) -> Result<(), String> {
        Self::entry()?.set_password(value).map_err(|e| e.to_string())?;
        debug!("database key slot saved");
        Ok(())
    }
}

/// In-memory store for tests and the demo mode.
#[derive(Default)]
pub struct MemorySecrets {
    map: Mutex<HashMap<(AccountId, SecretKind), String>>,
}

impl SecretStore for MemorySecrets {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        Ok(self.map.lock().unwrap_or_else(PoisonError::into_inner).get(&(account, kind)).cloned())
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner).insert((account, kind), value.to_string());
        Ok(())
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner).remove(&(account, kind));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_roundtrip() {
        let s = MemorySecrets::default();
        let a = AccountId(1);
        assert_eq!(s.get(a, SecretKind::Password).unwrap(), None);
        s.set(a, SecretKind::Password, "hunter2").unwrap();
        assert_eq!(s.get(a, SecretKind::Password).unwrap().as_deref(), Some("hunter2"));
        assert_eq!(s.get(a, SecretKind::RefreshToken).unwrap(), None);
        s.delete_all(a).unwrap();
        assert_eq!(s.get(a, SecretKind::Password).unwrap(), None);
    }

    #[test]
    fn entry_names_are_distinct_per_kind() {
        assert_ne!(entry_name(AccountId(1), SecretKind::Password), entry_name(AccountId(1), SecretKind::RefreshToken));
    }

    #[test]
    fn keyring_service_is_scoped_when_rustle_home_is_set() {
        assert_eq!(service_name_for(None), "rustle");
        assert_eq!(service_name_for(Some(std::ffi::OsStr::new(""))), "rustle");
        let a = service_name_for(Some(std::ffi::OsStr::new("/tmp/profile-a")));
        let b = service_name_for(Some(std::ffi::OsStr::new("/tmp/profile-b")));
        assert!(a.starts_with("rustle-"));
        assert_ne!(a, b);
    }
}
