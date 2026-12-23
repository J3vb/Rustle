//! Passwords and refresh tokens live in the OS credential store
//! (Windows Credential Manager), never in the database.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use rustle_domain::AccountId;
use tracing::debug;

use crate::AccountsError;
use crate::long_secret::{self, Entries};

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

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn service_name_for(home: Option<&std::ffi::OsStr>) -> String {
    service_name_for_os(home, cfg!(windows))
}

fn service_name_for_os(home: Option<&std::ffi::OsStr>, windows: bool) -> String {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        return SERVICE.to_string();
    };
    let normalized = normalize_home_path(&home.to_string_lossy(), windows);
    format!("{SERVICE}-{:016x}", fnv1a_64(normalized.as_bytes()))
}

/// Previous keyring service names to probe and migrate from when `RUSTLE_HOME` is active,
/// in priority order:
/// 1. The pre-normalization raw-path hash (`rustle-<raw_hash>`) if normalization changed it
///    (e.g. `C:\Users\Alice\Rustle` -> `c:/users/alice/rustle` on Windows).
/// 2. The legacy unscoped `"rustle"` service from before `RUSTLE_HOME` scoping.
fn legacy_services_for_os(home: Option<&std::ffi::OsStr>, windows: bool) -> Vec<String> {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        return Vec::new();
    };
    let scoped = service_name_for_os(Some(home), windows);
    let raw = format!("{SERVICE}-{:016x}", fnv1a_64(home.to_string_lossy().as_bytes()));
    let mut out = Vec::with_capacity(2);
    if raw != scoped {
        out.push(raw);
    }
    out.push(SERVICE.to_string());
    out
}

fn legacy_services() -> Vec<String> {
    legacy_services_for_os(std::env::var_os("RUSTLE_HOME").as_deref(), cfg!(windows))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretKind {
    Password,
    /// A password and its verified endpoints, in one atomic keyring record.
    ServerPassword,
    RefreshToken,
}

impl SecretKind {
    fn as_str(self) -> &'static str {
        match self {
            SecretKind::Password => "password",
            SecretKind::ServerPassword => "server_password",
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
        let pw =
            self.delete(account, SecretKind::Password).and_then(|()| self.delete(account, SecretKind::ServerPassword));
        let rt = self.delete(account, SecretKind::RefreshToken);
        pw.and(rt)
    }
}

/// The real OS credential store.
#[derive(Default)]
pub struct KeyringSecrets;

impl KeyringSecrets {
    fn profile() -> ServiceSecrets {
        ServiceSecrets(service_name())
    }
}

/// The entries of one keyring service.
struct ServiceSecrets(String);

impl ServiceSecrets {
    fn entry(&self, name: &str) -> Result<keyring::Entry, AccountsError> {
        keyring::Entry::new(&self.0, name).map_err(|e| AccountsError::Secret(e.to_string()))
    }
}

impl Entries for ServiceSecrets {
    fn read(&self, name: &str) -> Result<Option<String>, AccountsError> {
        match self.entry(name)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(AccountsError::Secret(e.to_string())),
        }
    }

    fn write(&self, name: &str, value: &str) -> Result<(), AccountsError> {
        self.entry(name)?.set_password(value).map_err(|e| AccountsError::Secret(e.to_string()))
    }

    fn remove(&self, name: &str) -> Result<(), AccountsError> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(AccountsError::Secret(e.to_string())),
        }
    }
}

impl SecretStore for ServiceSecrets {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        long_secret::get(self, &entry_name(account, kind))
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        long_secret::set(self, &entry_name(account, kind), value)
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        long_secret::remove(self, &entry_name(account, kind))
    }
}

impl SecretStore for KeyringSecrets {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        Self::profile().get(account, kind)
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        Self::profile().set(account, kind, value)?;
        debug!(%account, kind = kind.as_str(), "secret saved");
        Ok(())
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        Self::profile().delete(account, kind)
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
/// encrypted database has no scoped slot yet, probe `legacy_slots` in priority order (the
/// pre-normalization raw-path scoped service first, then unscoped `"rustle"`) and accept a
/// device key only after verifying it opens the database (or returning a password-locked slot
/// so the unlock screen / CLI verifies it before migration commits).
/// Transient busy/IO probe failures are propagated instead of falling through to `Ok(None)`.
fn load_key_with_legacy(
    scoped: &dyn rustle_storage::KeySlot,
    legacy_slots: &[&dyn rustle_storage::KeySlot],
    is_existing_encrypted_db: bool,
    mut probe_db: impl FnMut(&rustle_storage::DbKey) -> rustle_storage::encrypt::KeyProbe,
) -> Result<Option<String>, String> {
    use rustle_storage::encrypt::KeyProbe;
    if let Some(raw) = scoped.load()? {
        return Ok(Some(raw));
    }
    if !is_existing_encrypted_db {
        return Ok(None);
    }
    for legacy in legacy_slots {
        let Some(raw) = legacy.load()?.map(zeroize::Zeroizing::new) else {
            continue;
        };
        let probe = ReadOnlySlot(&raw);
        match rustle_storage::Vault::new(&probe).open_without_password() {
            Ok(Some(key)) => match probe_db(&key) {
                KeyProbe::Opens => return Ok(Some(raw.to_string())),
                KeyProbe::WrongKey => continue,
                KeyProbe::Unavailable(e) => return Err(format!("could not verify legacy key against database: {e}")),
            },
            Ok(None) => return Ok(Some(raw.to_string())),
            Err(_) => continue,
        }
    }
    Ok(None)
}

/// `ui_state` key recording the scoped service name that finished one-time migration of legacy
/// keyring entries (storing the target service name ensures a profile migrating across a service
/// hash change re-runs migration against the previous scoped service cleanly).
pub const LEGACY_KEYRING_MIGRATED_KEY: &str = "legacy_keyring_migrated";

/// A candidate legacy keyring service (its database-key slot and account secrets store).
struct LegacyCandidate<'a> {
    slot: &'a dyn rustle_storage::KeySlot,
    secrets: &'a dyn SecretStore,
}

/// After `Store::open` succeeded for a `RUSTLE_HOME` profile, copy missing account secrets and
/// (when absent) the verified `database-key` from the highest-priority matching legacy service
/// (previous raw-path scoped service first, then unscoped `"rustle"`), leaving legacy entries
/// untouched. Stopping after the first legacy service that owns data for this profile prevents
/// copying unrelated secrets from the default `"rustle"` service when a profile was already scoped.
fn migrate_legacy_profile_with(
    scoped_slot: &dyn rustle_storage::KeySlot,
    scoped_secrets: &dyn SecretStore,
    candidates: &[LegacyCandidate<'_>],
    accounts: &[AccountId],
    already_migrated: bool,
    mut verify_key: impl FnMut(&rustle_storage::DbKey) -> rustle_storage::encrypt::KeyProbe,
) -> Result<bool, String> {
    use rustle_storage::encrypt::KeyProbe;
    let mut migrated = false;
    let mut chosen_index: Option<usize> = None;

    let scoped_key = scoped_slot.load()?.map(zeroize::Zeroizing::new);
    if let Some(scoped_key) = &scoped_key {
        // The profile has its key already: only a legacy service holding that same key is ours.
        for (idx, candidate) in candidates.iter().enumerate() {
            if candidate.slot.load()?.map(zeroize::Zeroizing::new).as_deref() == Some(scoped_key) {
                chosen_index = Some(idx);
                break;
            }
        }
    } else {
        for (idx, candidate) in candidates.iter().enumerate() {
            let Some(legacy_key) = candidate.slot.load()?.map(zeroize::Zeroizing::new) else {
                continue;
            };
            let probe = ReadOnlySlot(&legacy_key);
            let accepted = match rustle_storage::Vault::new(&probe).open_without_password() {
                Ok(Some(key)) => match verify_key(&key) {
                    KeyProbe::Opens => true,
                    KeyProbe::WrongKey => false,
                    KeyProbe::Unavailable(e) => {
                        return Err(format!("could not verify legacy key during migration: {e}"));
                    }
                },
                Ok(None) => true,
                Err(_) => false,
            };
            if accepted {
                scoped_slot.save(&legacy_key)?;
                migrated = true;
                chosen_index = Some(idx);
                break;
            }
        }
    }

    if !already_migrated {
        // Without a key that proves it, only a service with no key of its own can hold this
        // profile's secrets (from before the database was encrypted). A service with another
        // key is another profile, whose passwords must never come here.
        let source_indices: Vec<usize> = match chosen_index {
            Some(idx) => vec![idx],
            None => {
                let mut keyless = Vec::new();
                for (idx, candidate) in candidates.iter().enumerate() {
                    if candidate.slot.load()?.is_none() {
                        keyless.push(idx);
                    }
                }
                keyless
            }
        };
        for idx in source_indices {
            let candidate = &candidates[idx];
            let mut found_in_candidate = false;
            for &account in accounts {
                for kind in [SecretKind::ServerPassword, SecretKind::Password, SecretKind::RefreshToken] {
                    if scoped_secrets.get(account, kind).map_err(|e| e.to_string())?.is_none()
                        && let Some(secret) = candidate
                            .secrets
                            .get(account, kind)
                            .map_err(|e| e.to_string())?
                            .map(zeroize::Zeroizing::new)
                    {
                        scoped_secrets.set(account, kind, &secret).map_err(|e| e.to_string())?;
                        migrated = true;
                        found_in_candidate = true;
                    }
                }
            }
            if found_in_candidate || candidate.slot.load()?.is_some() {
                break;
            }
        }
    }

    if migrated {
        tracing::info!(accounts = accounts.len(), "migrated legacy RUSTLE_HOME keyring entries to scoped service");
    }
    Ok(migrated)
}

/// Review finding B4: the profile is behind an unlock password, while a keyring service it used
/// before still holds a key without one that opens its database. Migration leaves old services
/// as they are (the unscoped one can belong to the default profile), so this only reports it.
fn unprotected_copy_with(
    scoped: &dyn rustle_storage::KeySlot,
    legacy_slots: &[&dyn rustle_storage::KeySlot],
    mut opens: impl FnMut(&rustle_storage::DbKey) -> rustle_storage::encrypt::KeyProbe,
) -> Result<bool, String> {
    use rustle_storage::{Lock, Vault, encrypt::KeyProbe};
    if !matches!(Vault::new(scoped).lock(), Ok(Lock::Password)) {
        return Ok(false);
    }
    for legacy in legacy_slots {
        let Some(raw) = legacy.load()?.map(zeroize::Zeroizing::new) else {
            continue;
        };
        let probe = ReadOnlySlot(&raw);
        if let Ok(Some(key)) = Vault::new(&probe).open_without_password()
            && matches!(opens(&key), KeyProbe::Opens)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The database key's slot in Windows Credential Manager (`rustle` / `database-key`, or
/// `rustle-<hash>` when `RUSTLE_HOME` is set).
#[derive(Default)]
pub struct KeyringKeySlot {
    db_path: Option<std::path::PathBuf>,
}

impl KeyringKeySlot {
    /// Tie the slot to `db_path` so an existing `RUSTLE_HOME` profile upgrading from a legacy
    /// raw-path scoped service or shared `"rustle"` service verifies and migrates its credentials once.
    pub fn for_db(db_path: std::path::PathBuf) -> Self {
        Self { db_path: Some(db_path) }
    }

    /// Commit legacy -> scoped `rustle-<hash>` migration once `Store::open` has verified the
    /// database opens. Tracks account-secret migration per target `scoped_service` in
    /// `store.ui_state` so both pre-scoping upgrades and raw-to-normalized hash upgrades migrate cleanly.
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
        let already_migrated = store.ui_state(LEGACY_KEYRING_MIGRATED_KEY).map_err(|e| e.to_string())?.as_deref()
            == Some(scoped_service.as_str());
        let scoped_slot = ServiceKeySlot(scoped_service.clone());
        let legacy_names = legacy_services();
        let legacy_backing: Vec<(ServiceKeySlot, ServiceSecrets)> =
            legacy_names.into_iter().map(|svc| (ServiceKeySlot(svc.clone()), ServiceSecrets(svc))).collect();
        let candidates: Vec<LegacyCandidate<'_>> =
            legacy_backing.iter().map(|(slot, sec)| LegacyCandidate { slot, secrets: sec }).collect();
        let migrated =
            migrate_legacy_profile_with(&scoped_slot, secrets, &candidates, accounts, already_migrated, |key| {
                self.probe(key)
            })?;
        if !already_migrated {
            store.set_ui_state(LEGACY_KEYRING_MIGRATED_KEY, &scoped_service).map_err(|e| e.to_string())?;
        }
        let legacy_slots: Vec<&dyn rustle_storage::KeySlot> =
            legacy_backing.iter().map(|(slot, _)| slot as &dyn rustle_storage::KeySlot).collect();
        match unprotected_copy_with(&scoped_slot, &legacy_slots, |key| self.probe(key)) {
            Ok(true) => tracing::warn!(
                "an older copy of this profile's database key is in Credential Manager without a password: \
                 the unlock password does not protect this profile (SECURITY.md says what to do)"
            ),
            Ok(false) => {}
            Err(e) => tracing::debug!(error = %e, "could not look for an older copy of the database key"),
        }
        Ok(migrated)
    }

    fn probe(&self, key: &rustle_storage::DbKey) -> rustle_storage::encrypt::KeyProbe {
        self.db_path
            .as_deref()
            .map_or(rustle_storage::encrypt::KeyProbe::WrongKey, |p| rustle_storage::encrypt::probe_key(p, key))
    }
}

impl rustle_storage::KeySlot for KeyringKeySlot {
    fn load(&self) -> Result<Option<String>, String> {
        let scoped_service = service_name();
        let scoped = ServiceKeySlot(scoped_service);
        let legacy_slots: Vec<ServiceKeySlot> = legacy_services().into_iter().map(ServiceKeySlot).collect();
        let legacy_refs: Vec<&dyn rustle_storage::KeySlot> =
            legacy_slots.iter().map(|s| s as &dyn rustle_storage::KeySlot).collect();
        let encrypted = self.db_path.as_deref().is_some_and(rustle_storage::encrypt::is_encrypted_database);
        load_key_with_legacy(&scoped, &legacy_refs, encrypted, |key| self.probe(key))
    }

    fn save(&self, value: &str) -> Result<(), String> {
        ServiceKeySlot(service_name()).save(value)
    }
}

/// In-memory store for tests and the demo mode.
#[derive(Default)]
pub struct MemorySecrets {
    entries: Mutex<HashMap<String, String>>,
}

impl MemorySecrets {
    fn entries(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Entries for MemorySecrets {
    fn read(&self, name: &str) -> Result<Option<String>, AccountsError> {
        Ok(self.entries().get(name).cloned())
    }

    fn write(&self, name: &str, value: &str) -> Result<(), AccountsError> {
        // As strict as Windows Credential Manager: 2560 bytes of UTF-16 in one entry.
        if value.encode_utf16().count() * 2 > 2560 {
            return Err(AccountsError::Secret("too long for one entry".into()));
        }
        self.entries().insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), AccountsError> {
        self.entries().remove(name);
        Ok(())
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, account: AccountId, kind: SecretKind) -> Result<Option<String>, AccountsError> {
        long_secret::get(self, &entry_name(account, kind))
    }

    fn set(&self, account: AccountId, kind: SecretKind, value: &str) -> Result<(), AccountsError> {
        long_secret::set(self, &entry_name(account, kind), value)
    }

    fn delete(&self, account: AccountId, kind: SecretKind) -> Result<(), AccountsError> {
        long_secret::remove(self, &entry_name(account, kind))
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

    /// Windows takes 1280 characters in one entry; a Microsoft refresh token can be longer.
    #[test]
    fn a_long_sign_in_token_fits() {
        let s = MemorySecrets::default();
        let token = "M.C5".to_string() + &"x".repeat(3000);
        s.set(AccountId(1), SecretKind::RefreshToken, &token).unwrap();
        assert_eq!(s.get(AccountId(1), SecretKind::RefreshToken).unwrap(), Some(token));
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
        // Existing Windows RUSTLE_HOME path includes its pre-normalization raw hash before "rustle".
        let legacy_win = legacy_services_for_os(Some(std::ffi::OsStr::new(r"C:\Users\Alice\Rustle")), true);
        let expected_raw = format!("rustle-{:016x}", fnv1a_64(br"C:\Users\Alice\Rustle"));
        assert_eq!(legacy_win, vec![expected_raw, "rustle".to_string()]);
        // Already-normalized path does not duplicate its own hash in legacy candidates.
        let legacy_norm = legacy_services_for_os(Some(std::ffi::OsStr::new("/tmp/profile-a")), false);
        assert_eq!(legacy_norm, vec!["rustle".to_string()]);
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
        let slots: [&dyn rustle_storage::KeySlot; 1] = [&legacy_slot];

        // Brand-new profile (no existing encrypted DB) must NEVER inherit legacy key.
        let fresh = load_key_with_legacy(&scoped_slot, &slots, false, |_| KeyProbe::Opens).unwrap();
        assert!(fresh.is_none(), "fresh profile must get its own key");

        // Existing DB encrypted with a different key must NOT accept legacy key.
        let wrong_db = dir.path().join("other.db");
        let other_key = rustle_storage::DbKey::generate().unwrap();
        let _other = Store::open(&wrong_db, &other_key).unwrap();
        let refused =
            load_key_with_legacy(&scoped_slot, &slots, true, |k| rustle_storage::encrypt::probe_key(&wrong_db, k))
                .unwrap();
        assert!(refused.is_none(), "unrelated legacy key must be refused");

        // Transient busy/IO errors during probe propagate as Err instead of falling through to None.
        let busy =
            load_key_with_legacy(&scoped_slot, &slots, true, |_| KeyProbe::Unavailable("database is locked".into()));
        assert!(busy.is_err(), "busy/IO probe failure must not be mistaken for missing key");

        // Existing DB encrypted with the legacy key loads it, then migrates secrets + key.
        let matched =
            load_key_with_legacy(&scoped_slot, &slots, true, |k| rustle_storage::encrypt::probe_key(&db, k)).unwrap();
        assert_eq!(matched, legacy_slot.raw());
        assert!(scoped_slot.raw().is_none(), "not committed until Store::open confirms");

        let candidates = [LegacyCandidate { slot: &legacy_slot, secrets: &legacy_secrets }];
        assert!(
            migrate_legacy_profile_with(&scoped_slot, &scoped_secrets, &candidates, &[AccountId(1)], false, |k| {
                rustle_storage::encrypt::probe_key(&db, k)
            })
            .unwrap()
        );
        assert_eq!(scoped_slot.raw(), legacy_slot.raw());
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(), Some("old-pw"));
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::RefreshToken).unwrap().as_deref(), Some("old-rt"));
        // Legacy entries remain intact for any default profile.
        assert_eq!(legacy_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(), Some("old-pw"));
        // Second call after already_migrated=true is an idempotent no-op.
        assert!(
            !migrate_legacy_profile_with(&scoped_slot, &scoped_secrets, &candidates, &[AccountId(1)], true, |k| {
                rustle_storage::encrypt::probe_key(&db, k)
            })
            .unwrap()
        );
    }

    #[test]
    fn raw_scoped_service_takes_precedence_over_unscoped_default_during_upgrade() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("alice.db");
        let raw_slot = MemorySlot::default();
        let alice_key = Vault::new(&raw_slot).open_without_password().unwrap().unwrap();
        let _alice_store = Store::open(&db, &alice_key).unwrap();
        let raw_secrets = MemorySecrets::default();
        raw_secrets.set(AccountId(1), SecretKind::Password, "alice-pw").unwrap();

        // Unscoped default profile belongs to Bob with a different key and an OAuth refresh token.
        let default_slot = MemorySlot::default();
        let _bob_key = Vault::new(&default_slot).open_without_password().unwrap().unwrap();
        let default_secrets = MemorySecrets::default();
        default_secrets.set(AccountId(1), SecretKind::Password, "bob-pw").unwrap();
        default_secrets.set(AccountId(1), SecretKind::RefreshToken, "bob-rt").unwrap();

        let scoped_slot = MemorySlot::default();
        let scoped_secrets = MemorySecrets::default();
        let slots: [&dyn rustle_storage::KeySlot; 2] = [&raw_slot, &default_slot];

        let matched =
            load_key_with_legacy(&scoped_slot, &slots, true, |k| rustle_storage::encrypt::probe_key(&db, k)).unwrap();
        assert_eq!(matched, raw_slot.raw(), "raw-path scoped key opens Alice's DB");

        let candidates = [
            LegacyCandidate { slot: &raw_slot, secrets: &raw_secrets },
            LegacyCandidate { slot: &default_slot, secrets: &default_secrets },
        ];
        assert!(
            migrate_legacy_profile_with(&scoped_slot, &scoped_secrets, &candidates, &[AccountId(1)], false, |k| {
                rustle_storage::encrypt::probe_key(&db, k)
            })
            .unwrap()
        );
        assert_eq!(scoped_slot.raw(), raw_slot.raw());
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(), Some("alice-pw"));
        assert_eq!(
            scoped_secrets.get(AccountId(1), SecretKind::RefreshToken).unwrap(),
            None,
            "must not pull Bob's unrelated refresh token from default 'rustle' once raw-scoped service matched"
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

        let candidates = [LegacyCandidate { slot: &legacy_slot, secrets: &legacy_secrets }];
        assert!(
            migrate_legacy_profile_with(&scoped_slot, &scoped_secrets, &candidates, &[AccountId(1)], false, |_| {
                rustle_storage::encrypt::KeyProbe::WrongKey
            })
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
        let slots: [&dyn rustle_storage::KeySlot; 1] = [&legacy_slot];

        let got =
            load_key_with_legacy(&scoped_slot, &slots, true, |_| rustle_storage::encrypt::KeyProbe::WrongKey).unwrap();
        assert_eq!(got, legacy_slot.raw(), "password-locked legacy slot prompts unlock");
        assert!(scoped_slot.raw().is_none(), "scoped slot stays empty until password unlocks the DB");
    }

    #[test]
    fn an_already_scoped_profile_never_takes_secrets_from_another_profiles_service() {
        // The default profile ("rustle") has its own key and its own passwords.
        let default_slot = MemorySlot::default();
        let _default_key = Vault::new(&default_slot).open_without_password().unwrap().unwrap();
        let default_secrets = MemorySecrets::default();
        default_secrets.set(AccountId(1), SecretKind::Password, "personal-pw").unwrap();
        default_secrets.set(AccountId(1), SecretKind::RefreshToken, "personal-rt").unwrap();
        // This RUSTLE_HOME profile was scoped already, with a key of its own.
        let scoped_slot = MemorySlot::default();
        let _work_key = Vault::new(&scoped_slot).open_without_password().unwrap().unwrap();
        let scoped_secrets = MemorySecrets::default();
        scoped_secrets.set(AccountId(1), SecretKind::Password, "work-pw").unwrap();

        let candidates = [LegacyCandidate { slot: &default_slot, secrets: &default_secrets }];
        let moved =
            migrate_legacy_profile_with(&scoped_slot, &scoped_secrets, &candidates, &[AccountId(1)], false, |_| {
                rustle_storage::encrypt::KeyProbe::WrongKey
            })
            .unwrap();
        assert!(!moved);
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::RefreshToken).unwrap(), None);
        assert_eq!(scoped_secrets.get(AccountId(1), SecretKind::Password).unwrap().as_deref(), Some("work-pw"));
    }

    /// Review finding B4: a `RUSTLE_HOME` profile from 0.1 or 0.2 keeps its key in the old
    /// service, where an unlock password set later does not reach it.
    #[test]
    fn an_old_key_copy_next_to_an_unlock_password_is_noticed() {
        use rustle_storage::encrypt::probe_key;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let legacy_slot = MemorySlot::default();
        let key = Vault::new(&legacy_slot).open_without_password().unwrap().unwrap();
        let _store = Store::open(&db, &key).unwrap();
        // 0.3 copied the key to the profile's own service and left the old one alone.
        let scoped_slot = MemorySlot::default();
        rustle_storage::KeySlot::save(&scoped_slot, &legacy_slot.raw().unwrap()).unwrap();
        let slots: [&dyn rustle_storage::KeySlot; 1] = [&legacy_slot];
        let noticed = |scoped: &MemorySlot, slots: &[&dyn rustle_storage::KeySlot]| {
            unprotected_copy_with(scoped, slots, |k| probe_key(&db, k)).unwrap()
        };

        assert!(!noticed(&scoped_slot, &slots), "without an unlock password there is no promise to break");
        let password = format!("{:?}-made-up", std::time::Instant::now());
        Vault::new(&scoped_slot).set_password(&key, &password).unwrap();
        assert!(noticed(&scoped_slot, &slots), "the old copy still opens the database without the password");

        assert!(!noticed(&scoped_slot, &[]), "no older service, nothing to find");
        let other_slot = MemorySlot::default();
        Vault::new(&other_slot).open_without_password().unwrap().unwrap();
        assert!(!noticed(&scoped_slot, &[&other_slot]), "another profile's key is not a copy of this one");
        let sealed_slot = MemorySlot::default();
        Vault::new(&sealed_slot).set_password(&key, &password).unwrap();
        assert!(!noticed(&scoped_slot, &[&sealed_slot]), "an old copy behind a password is fine");
    }
}
