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

/// Normalize `RUSTLE_HOME` before hashing so path-spelling differences (trailing slashes,
/// forward/back slashes, or ASCII case on Windows) resolve to the same keyring service.
fn normalize_home_path(raw: &str, windows: bool) -> String {
    let mut s = if windows { raw.replace('\\', "/").to_ascii_lowercase() } else { raw.to_string() };
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    while s.len() > 1 && s.ends_with('/') && !(windows && s.len() == 3 && s.as_bytes()[1] == b':') {
        s.pop();
    }
    s
}

fn service_name_for(home: Option<&std::ffi::OsStr>) -> String {
    service_name_for_os(home, cfg!(windows))
}

fn service_name_for_os(home: Option<&std::ffi::OsStr>, windows: bool) -> String {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        return SERVICE.to_string();
    };
    let normalized = normalize_home_path(&home.to_string_lossy(), windows);
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in normalized.as_bytes() {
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
    fn entry_in(service: &str, account: AccountId, kind: SecretKind) -> Result<keyring::Entry, AccountsError> {
        keyring::Entry::new(service, &entry_name(account, kind)).map_err(|e| AccountsError::Secret(e.to_string()))
    }

    fn entry(account: AccountId, kind: SecretKind) -> Result<keyring::Entry, AccountsError> {
        Self::entry_in(&service_name(), account, kind)
    }
}

struct ServiceSecrets(&'static str);

impl SecretStore for ServiceSecrets {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        match KeyringSecrets::entry_in(self.0, account, kind)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(AccountsError::Secret(e.to_string())),
        }
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        KeyringSecrets::entry_in(self.0, account, kind)?
            .set_password(value)
            .map_err(|e| AccountsError::Secret(e.to_string()))
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        match KeyringSecrets::entry_in(self.0, account, kind)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AccountsError::Secret(e.to_string())),
        }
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

/// KeySlot backed by a fixed keyring service name.
struct ServiceKeySlot(String);

impl rustle_storage::KeySlot for ServiceKeySlot {
    fn load(&self) -> Result<Option<String>, String> {
        match keyring::Entry::new(&self.0, "database-key").map_err(|e| e.to_string())?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn save(&self, value: &str) -> Result<(), String> {
        keyring::Entry::new(&self.0, "database-key")
            .map_err(|e| e.to_string())?
            .set_password(value)
            .map_err(|e| e.to_string())?;
        debug!("database key slot saved");
        Ok(())
    }
}

/// Read-only in-memory wrapper used to inspect a candidate legacy slot without writing to it.
struct ReadOnlySlot<'a>(&'a str);

impl rustle_storage::KeySlot for ReadOnlySlot<'_> {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(Some(self.0.to_string()))
    }

    fn save(&self, _: &str) -> Result<(), String> {
        Err("read-only key slot".into())
    }
}

/// Load the profile's key slot from `scoped`. When `RUSTLE_HOME` is active and an existing
/// encrypted database has no scoped slot yet, check `legacy` (`"rustle"`) and accept it only
/// after verifying a device key opens the database (or returning a password-locked slot so
/// the unlock screen / CLI verifies it against the database before migration commits).
/// Transient busy/IO probe failures are propagated instead of falling through to `Ok(None)`.
fn load_key_with_legacy(
    scoped: &dyn rustle_storage::KeySlot,
    legacy: Option<&dyn rustle_storage::KeySlot>,
    is_existing_encrypted_db: bool,
    probe_db: impl FnOnce(&rustle_storage::DbKey) -> rustle_storage::encrypt::KeyProbe,
) -> Result<Option<String>, String> {
    use rustle_storage::encrypt::KeyProbe;
    if let Some(raw) = scoped.load()? {
        return Ok(Some(raw));
    }
    let (Some(legacy), true) = (legacy, is_existing_encrypted_db) else {
        return Ok(None);
    };
    let Some(raw) = legacy.load()?.map(zeroize::Zeroizing::new) else {
        return Ok(None);
    };
    let probe = ReadOnlySlot(&raw);
    match rustle_storage::Vault::new(&probe).open_without_password() {
        Ok(Some(key)) => match probe_db(&key) {
            KeyProbe::Opens => Ok(Some(raw.to_string())),
            KeyProbe::WrongKey => Ok(None),
            KeyProbe::Unavailable(e) => Err(format!("could not verify legacy key against database: {e}")),
        },
        Ok(None) => Ok(Some(raw.to_string())),
        Err(_) => Ok(None),
    }
}

/// `ui_state` key recording that a `RUSTLE_HOME` profile has finished one-time migration
/// of legacy `"rustle"` account secrets (tracked independently of `database-key` so upgrading
/// an unencrypted `RUSTLE_HOME` DB or a profile with a pre-existing scoped key still migrates).
pub const LEGACY_KEYRING_MIGRATED_KEY: &str = "legacy_keyring_migrated";

/// After `Store::open` succeeded for a `RUSTLE_HOME` profile, copy any missing account secrets
/// and (when absent) the legacy `database-key` from `"rustle"` into the scoped service,
/// leaving `"rustle"` untouched for any default profile.
fn migrate_legacy_profile_with(
    scoped_slot: &dyn rustle_storage::KeySlot,
    legacy_slot: &dyn rustle_storage::KeySlot,
    scoped_secrets: &dyn SecretStore,
    legacy_secrets: &dyn SecretStore,
    accounts: &[AccountId],
    already_migrated: bool,
) -> Result<bool, String> {
    let mut migrated = false;
    if !already_migrated {
        for &account in accounts {
            for kind in [SecretKind::Password, SecretKind::RefreshToken] {
                if scoped_secrets.get(account, kind).map_err(|e| e.to_string())?.is_none()
                    && let Some(secret) =
                        legacy_secrets.get(account, kind).map_err(|e| e.to_string())?.map(zeroize::Zeroizing::new)
                {
                    scoped_secrets.set(account, kind, &secret).map_err(|e| e.to_string())?;
                    migrated = true;
                }
            }
        }
    }
    if scoped_slot.load()?.is_none()
        && let Some(legacy_key) = legacy_slot.load()?.map(zeroize::Zeroizing::new)
    {
        scoped_slot.save(&legacy_key)?;
        migrated = true;
    }
    if migrated {
        tracing::info!(accounts = accounts.len(), "migrated legacy RUSTLE_HOME keyring entries to scoped service");
    }
    Ok(migrated)
}

/// The database key's slot in Windows Credential Manager (`rustle` / `database-key`, or
/// `rustle-<hash>` when `RUSTLE_HOME` is set).
#[derive(Default)]
pub struct KeyringKeySlot {
    db_path: Option<std::path::PathBuf>,
}

impl KeyringKeySlot {
    /// Tie the slot to `db_path` so an existing `RUSTLE_HOME` profile upgrading from the
    /// legacy shared `"rustle"` service verifies and migrates its key and account secrets once.
    pub fn for_db(db_path: std::path::PathBuf) -> Self {
        Self { db_path: Some(db_path) }
    }

    /// Commit legacy `"rustle"` -> scoped `rustle-<hash>` migration once `Store::open` has
    /// verified the database opens. Tracks account-secret migration via `store.ui_state`
    /// independently of `database-key` so unencrypted `RUSTLE_HOME` upgrades never lose secrets.
    pub fn migrate_legacy_profile(
        &self,
        store: &rustle_storage::Store,
        accounts: &[AccountId],
        secrets: &KeyringSecrets,
    ) -> Result<bool, String> {
        let scoped_service = service_name();
        if scoped_service == SERVICE {
            return Ok(false);
        }
        let already_migrated =
            store.ui_state(LEGACY_KEYRING_MIGRATED_KEY).map_err(|e| e.to_string())?.as_deref() == Some("1");
        let scoped_slot = ServiceKeySlot(scoped_service);
        let legacy_slot = ServiceKeySlot(SERVICE.to_string());
        let legacy_secrets = ServiceSecrets(SERVICE);
        let migrated = migrate_legacy_profile_with(
            &scoped_slot,
            &legacy_slot,
            secrets,
            &legacy_secrets,
            accounts,
            already_migrated,
        )?;
        if !already_migrated {
            store.set_ui_state(LEGACY_KEYRING_MIGRATED_KEY, "1").map_err(|e| e.to_string())?;
        }
        Ok(migrated)
    }
}

impl rustle_storage::KeySlot for KeyringKeySlot {
    fn load(&self) -> Result<Option<String>, String> {
        let scoped_service = service_name();
        let scoped = ServiceKeySlot(scoped_service.clone());
        let legacy = (scoped_service != SERVICE).then(|| ServiceKeySlot(SERVICE.to_string()));
        let encrypted = self.db_path.as_deref().is_some_and(rustle_storage::encrypt::is_encrypted_database);
        load_key_with_legacy(&scoped, legacy.as_ref().map(|l| l as &dyn rustle_storage::KeySlot), encrypted, |key| {
            self.db_path
                .as_deref()
                .map_or(rustle_storage::encrypt::KeyProbe::WrongKey, |p| rustle_storage::encrypt::probe_key(p, key))
        })
    }

    fn save(&self, value: &str) -> Result<(), String> {
        ServiceKeySlot(service_name()).save(value)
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
    use rustle_storage::{MemorySlot, Store, Vault};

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
        assert_eq!(
            service_name_for_os(Some(std::ffi::OsStr::new("/tmp/profile-a/")), false),
            service_name_for_os(Some(std::ffi::OsStr::new("/tmp//profile-a")), false),
            "trailing and duplicate slashes normalize on Unix"
        );
        assert_eq!(
            service_name_for_os(Some(std::ffi::OsStr::new(r"C:\Users\Alice\Rustle\")), true),
            service_name_for_os(Some(std::ffi::OsStr::new("c:/users/alice/rustle")), true),
            "slashes and ASCII case normalize on Windows"
        );
    }

    #[test]
    fn legacy_rustle_home_profile_migrates_only_when_key_matches_existing_db() {
        use rustle_storage::encrypt::KeyProbe;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let legacy_slot = MemorySlot::default();
        let legacy_key = Vault::new(&legacy_slot).open_without_password().unwrap().unwrap();
        let _store = Store::open(&db, &legacy_key).unwrap();
        let legacy_secrets = MemorySecrets::default();
        legacy_secrets.set(AccountId(1), SecretKind::Password, "old-pw").unwrap();
        legacy_secrets.set(AccountId(1), SecretKind::RefreshToken, "old-rt").unwrap();

        let scoped_slot = MemorySlot::default();
        let scoped_secrets = MemorySecrets::default();

        // Brand-new profile (no existing encrypted DB) must NEVER inherit legacy key.
        let fresh = load_key_with_legacy(&scoped_slot, Some(&legacy_slot), false, |_| KeyProbe::Opens).unwrap();
        assert!(fresh.is_none(), "fresh profile must get its own key");

        // Existing DB encrypted with a different key must NOT accept legacy key.
        let wrong_db = dir.path().join("other.db");
        let other_key = rustle_storage::DbKey::generate().unwrap();
        let _other = Store::open(&wrong_db, &other_key).unwrap();
        let refused = load_key_with_legacy(&scoped_slot, Some(&legacy_slot), true, |k| {
            rustle_storage::encrypt::probe_key(&wrong_db, k)
        })
        .unwrap();
        assert!(refused.is_none(), "unrelated legacy key must be refused");

        // Transient busy/IO errors during probe propagate as Err instead of falling through to None.
        let busy = load_key_with_legacy(&scoped_slot, Some(&legacy_slot), true, |_| {
            KeyProbe::Unavailable("database is locked".into())
        });
        assert!(busy.is_err(), "busy/IO probe failure must not be mistaken for missing key");

        // Existing DB encrypted with the legacy key loads it, then migrates secrets + key.
        let matched = load_key_with_legacy(&scoped_slot, Some(&legacy_slot), true, |k| {
            rustle_storage::encrypt::probe_key(&db, k)
        })
        .unwrap();
        assert_eq!(matched, legacy_slot.raw());
        assert!(scoped_slot.raw().is_none(), "not committed until Store::open confirms");

        assert!(
            migrate_legacy_profile_with(
                &scoped_slot,
                &legacy_slot,
                &scoped_secrets,
                &legacy_secrets,
                &[AccountId(1)],
                false
            )
            .unwrap()
        );
        assert_eq!(scoped_slot.raw(), legacy_slot.raw());
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(), Some("old-pw"));
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::RefreshToken).unwrap().as_deref(), Some("old-rt"));
        // Legacy entries remain intact for any default profile.
        assert_eq!(legacy_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(), Some("old-pw"));
        // Second call after already_migrated=true is an idempotent no-op.
        assert!(
            !migrate_legacy_profile_with(
                &scoped_slot,
                &legacy_slot,
                &scoped_secrets,
                &legacy_secrets,
                &[AccountId(1)],
                true
            )
            .unwrap()
        );
    }

    #[test]
    fn unencrypted_rustle_home_upgrade_still_migrates_account_secrets_when_scoped_key_exists() {
        let legacy_slot = MemorySlot::default();
        let scoped_slot = MemorySlot::default();
        let _new_key = Vault::new(&scoped_slot).open_without_password().unwrap().unwrap();
        let legacy_secrets = MemorySecrets::default();
        legacy_secrets.set(AccountId(1), SecretKind::Password, "plain-upgrade-pw").unwrap();
        let scoped_secrets = MemorySecrets::default();

        assert!(
            migrate_legacy_profile_with(
                &scoped_slot,
                &legacy_slot,
                &scoped_secrets,
                &legacy_secrets,
                &[AccountId(1)],
                false
            )
            .unwrap()
        );
        assert_eq!(
            scoped_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(),
            Some("plain-upgrade-pw")
        );
    }

    #[test]
    fn legacy_password_locked_slot_is_offered_for_existing_encrypted_db() {
        let legacy_slot = MemorySlot::default();
        let key = Vault::new(&legacy_slot).open_without_password().unwrap().unwrap();
        let password = format!("{:?}-made-up", std::time::Instant::now());
        Vault::new(&legacy_slot).set_password(&key, &password).unwrap();
        let scoped_slot = MemorySlot::default();

        let got = load_key_with_legacy(&scoped_slot, Some(&legacy_slot), true, |_| {
            rustle_storage::encrypt::KeyProbe::WrongKey
        })
        .unwrap();
        assert_eq!(got, legacy_slot.raw(), "password-locked legacy slot prompts unlock");
        assert!(scoped_slot.raw().is_none(), "scoped slot stays empty until password unlocks the DB");
    }
}
