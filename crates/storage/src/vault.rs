//! The key that encrypts the database, and where it is kept.
//!
//! The database is encrypted with SQLCipher (AES-256) using one random 32-byte
//! key. That key is kept in a [`KeySlot`] (Windows Credential Manager in the app),
//! in one of two ways:
//! - `device`: the key as is. Rustle opens without asking anything; the key is
//!   as safe as the Windows account.
//! - `password`: the key locked with the user's unlock password (Argon2id to
//!   turn the password into a key, AES-256-GCM to lock). Rustle asks for the
//!   password at start; without it the key, and so the mail, cannot be read.
//!
//! Changing or removing the password only locks the same key again, so the
//! database itself is never rewritten for it.

use std::fmt;
use std::sync::Mutex;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use rustle_domain::{AccountId, DraftContent, DraftId};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use zeroize::Zeroizing;

pub const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;

/// Argon2id settings for new passwords: 64 MiB, 3 passes. About half a second
/// on a normal PC, which makes guessing many passwords slow.
const ARGON_MEMORY_KIB: u32 = 64 * 1024;
const ARGON_PASSES: u32 = 3;
const ARGON_LANES: u32 = 1;

/// Shortest unlock password accepted.
pub const MIN_PASSWORD_CHARS: usize = 8;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("wrong password")]
    WrongPassword,
    #[error("the password must be at least {MIN_PASSWORD_CHARS} characters")]
    PasswordTooShort,
    #[error("the database key could not be read or saved: {0}")]
    Slot(String),
    #[error("the saved database key is damaged: {0}")]
    Damaged(String),
    #[error("no database key is saved for this encrypted database")]
    MissingKey,
    #[error("encryption failed")]
    Crypto,
}

/// The database key. Wiped from memory when dropped; never printed.
#[derive(Clone)]
pub struct DbKey(Zeroizing<[u8; KEY_LEN]>);

impl DbKey {
    pub fn generate() -> Result<Self, VaultError> {
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        aws_lc_rs::rand::fill(k.as_mut()).map_err(|_| VaultError::Crypto)?;
        Ok(Self(k))
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    fn from_hex(text: &str) -> Result<Self, VaultError> {
        let mut k = Zeroizing::new([0u8; KEY_LEN]);
        hex::decode_to_slice(text, k.as_mut()).map_err(|e| VaultError::Damaged(e.to_string()))?;
        Ok(Self(k))
    }

    fn to_hex(&self) -> Zeroizing<String> {
        Zeroizing::new(hex::encode(self.0.as_ref()))
    }

    /// The value for `PRAGMA key`: a raw key, so SQLCipher skips its own slow
    /// password step and opening stays fast.
    pub(crate) fn sql_literal(&self) -> Zeroizing<String> {
        Zeroizing::new(format!("\"x'{}'\"", self.to_hex().as_str()))
    }
}

/// An in-memory fallback for a draft that could not be written before locking.
/// Only ciphertext crosses the lock screen. The database key can still be dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct LockedDraft {
    nonce: [u8; NONCE_LEN],
    sealed: Vec<u8>,
}

impl fmt::Debug for LockedDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LockedDraft(hidden)")
    }
}

/// Unsaved form fields only. They are never inserted into Drafts or the address book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedContact(LockedDraft);

/// Uncommitted text from Contacts. A member belongs to a particular group,
/// even if another group sorts before it after unlocking.
#[derive(Default, Serialize, Deserialize)]
pub struct ContactEdits {
    pub form: Option<(Option<i64>, String, String)>,
    pub new_group: String,
    pub member: Option<(i64, String, String)>,
}

impl DbKey {
    fn draft_key(&self) -> Result<LessSafeKey, VaultError> {
        use aws_lc_rs::hmac;
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.0.as_ref());
        let derived = hmac::sign(&key, b"Rustle draft recovery v1");
        Ok(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, derived.as_ref()).map_err(|_| VaultError::Crypto)?))
    }

    pub fn lock_draft(
        &self,
        id: Option<DraftId>,
        account: AccountId,
        draft: &DraftContent,
    ) -> Result<LockedDraft, VaultError> {
        self.seal_edits(b"rustle-draft", &(id, account, draft))
    }

    pub fn unlock_draft(&self, draft: &LockedDraft) -> Result<(Option<DraftId>, AccountId, DraftContent), VaultError> {
        self.open_edits(b"rustle-draft", draft)
    }

    pub fn lock_contact(&self, id: Option<i64>, name: &str, addresses: &str) -> Result<LockedContact, VaultError> {
        let form = Some((id, name.to_owned(), addresses.to_owned()));
        self.lock_contact_edits(&ContactEdits { form, ..Default::default() })
    }

    pub fn unlock_contact(&self, contact: &LockedContact) -> Result<(Option<i64>, String, String), VaultError> {
        self.unlock_contact_edits(contact)?.form.ok_or(VaultError::Crypto)
    }

    pub fn lock_contact_edits(&self, edits: &ContactEdits) -> Result<LockedContact, VaultError> {
        self.seal_edits(b"rustle-contact", edits).map(LockedContact)
    }

    pub fn unlock_contact_edits(&self, contact: &LockedContact) -> Result<ContactEdits, VaultError> {
        self.open_edits(b"rustle-contact", &contact.0)
    }

    fn seal_edits(&self, kind: &[u8], edits: &impl Serialize) -> Result<LockedDraft, VaultError> {
        let nonce = random()?;
        let mut data = Zeroizing::new(serde_json::to_vec(edits).map_err(|_| VaultError::Crypto)?);
        self.draft_key()?
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(kind), &mut *data)
            .map_err(|_| VaultError::Crypto)?;
        Ok(LockedDraft { nonce, sealed: std::mem::take(&mut *data) })
    }

    fn open_edits<T: serde::de::DeserializeOwned>(&self, kind: &[u8], draft: &LockedDraft) -> Result<T, VaultError> {
        let mut data = Zeroizing::new(draft.sealed.clone());
        let opened = self
            .draft_key()?
            .open_in_place(Nonce::assume_unique_for_key(draft.nonce), Aad::from(kind), &mut data)
            .map_err(|_| VaultError::Crypto)?;
        serde_json::from_slice(opened).map_err(|_| VaultError::Crypto)
    }
}

impl fmt::Debug for DbKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DbKey(hidden)")
    }
}

/// Where the (possibly locked) key text is kept. One small text value.
pub trait KeySlot: Send + Sync {
    fn load(&self) -> Result<Option<String>, String>;
    fn save(&self, value: &str) -> Result<(), String>;
}

/// A slot in memory, for tests and the demo.
#[derive(Default)]
pub struct MemorySlot(Mutex<Option<String>>);

impl MemorySlot {
    pub fn raw(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl KeySlot for MemorySlot {
    fn load(&self) -> Result<Option<String>, String> {
        Ok(self.raw())
    }
    fn save(&self, value: &str) -> Result<(), String> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(value.to_string());
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "lowercase")]
enum Saved {
    Device { key: String },
    Password { salt: String, memory_kib: u32, passes: u32, lanes: u32, nonce: String, sealed: String },
}

impl Drop for Saved {
    fn drop(&mut self) {
        if let Saved::Device { key } = self {
            use zeroize::Zeroize;
            key.zeroize();
        }
    }
}

/// How the key is kept right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// No key yet: the first start, or the key was lost.
    None,
    /// Opens without asking.
    Device,
    /// Needs the unlock password.
    Password,
}

pub struct Vault<'a> {
    slot: &'a dyn KeySlot,
}

impl<'a> Vault<'a> {
    pub fn new(slot: &'a dyn KeySlot) -> Self {
        Self { slot }
    }

    fn read(&self) -> Result<Option<Saved>, VaultError> {
        let Some(text) = self.slot.load().map_err(VaultError::Slot)? else { return Ok(None) };
        let text = Zeroizing::new(text);
        serde_json::from_str(&text).map(Some).map_err(|e| VaultError::Damaged(e.to_string()))
    }

    fn write(&self, saved: &Saved) -> Result<(), VaultError> {
        let text = Zeroizing::new(serde_json::to_string(saved).map_err(|e| VaultError::Damaged(e.to_string()))?);
        self.slot.save(&text).map_err(VaultError::Slot)
    }

    pub fn lock(&self) -> Result<Lock, VaultError> {
        Ok(match self.read()? {
            None => Lock::None,
            Some(Saved::Device { .. }) => Lock::Device,
            Some(Saved::Password { .. }) => Lock::Password,
        })
    }

    /// The key when no password is set. Makes and saves a new key on the first start.
    /// `Ok(None)` means a password is needed.
    pub fn open_without_password(&self) -> Result<Option<DbKey>, VaultError> {
        match self.read()? {
            Some(Saved::Device { ref key }) => Ok(Some(DbKey::from_hex(key)?)),
            Some(Saved::Password { .. }) => Ok(None),
            None => {
                let key = DbKey::generate()?;
                let mut hex_str = key.to_hex();
                self.write(&Saved::Device { key: std::mem::take(&mut *hex_str) })?;
                info!("new database key made and saved");
                Ok(Some(key))
            }
        }
    }

    /// Like [`Self::open_without_password`], but refuses to mint and save a new random
    /// key when `db_path` already holds an encrypted database (returning [`VaultError::MissingKey`]
    /// instead of overwriting the slot and masking any recoverable legacy key).
    pub fn open_without_password_for(&self, db_path: &std::path::Path) -> Result<Option<DbKey>, VaultError> {
        match self.read()? {
            Some(Saved::Device { ref key }) => Ok(Some(DbKey::from_hex(key)?)),
            Some(Saved::Password { .. }) => Ok(None),
            None => {
                if crate::encrypt::is_encrypted_database(db_path) {
                    warn!(path = %db_path.display(), "refusing to mint a new key for an existing encrypted database");
                    return Err(VaultError::MissingKey);
                }
                let key = DbKey::generate()?;
                let mut hex_str = key.to_hex();
                self.write(&Saved::Device { key: std::mem::take(&mut *hex_str) })?;
                info!("new database key made and saved");
                Ok(Some(key))
            }
        }
    }

    /// The key, unlocked with the user's password.
    pub fn unlock(&self, password: &str) -> Result<DbKey, VaultError> {
        match self.read()? {
            Some(Saved::Password { ref salt, memory_kib, passes, lanes, ref nonce, ref sealed }) => {
                let salt = hex::decode(salt).map_err(|e| VaultError::Damaged(e.to_string()))?;
                let wrap = password_key(password, &salt, memory_kib, passes, lanes)?;
                let mut nonce_bytes = [0u8; NONCE_LEN];
                hex::decode_to_slice(nonce, &mut nonce_bytes).map_err(|e| VaultError::Damaged(e.to_string()))?;
                let mut data = Zeroizing::new(hex::decode(sealed).map_err(|e| VaultError::Damaged(e.to_string()))?);
                let opened = sealing_key(&wrap)?
                    .open_in_place(Nonce::assume_unique_for_key(nonce_bytes), Aad::from(b"rustle-db-key"), &mut data)
                    .map_err(|_| {
                        warn!("unlock refused: wrong password");
                        VaultError::WrongPassword
                    })?;
                if opened.len() != KEY_LEN {
                    return Err(VaultError::Damaged("key length".into()));
                }
                let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
                bytes.copy_from_slice(opened);
                info!("database key unlocked with the password");
                Ok(DbKey(bytes))
            }
            Some(Saved::Device { ref key }) => Ok(DbKey::from_hex(key)?),
            None => Err(VaultError::Damaged("no key saved".into())),
        }
    }

    /// Lock the key with a (new) password. The old way of keeping it is replaced.
    pub fn set_password(&self, key: &DbKey, password: &str) -> Result<(), VaultError> {
        if password.chars().count() < MIN_PASSWORD_CHARS {
            return Err(VaultError::PasswordTooShort);
        }
        let salt: [u8; SALT_LEN] = random()?;
        let nonce: [u8; NONCE_LEN] = random()?;
        let wrap = password_key(password, &salt, ARGON_MEMORY_KIB, ARGON_PASSES, ARGON_LANES)?;
        let mut data = Zeroizing::new(key.0.to_vec());
        sealing_key(&wrap)?
            .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(b"rustle-db-key"), &mut *data)
            .map_err(|_| VaultError::Crypto)?;
        self.write(&Saved::Password {
            salt: hex::encode(salt),
            memory_kib: ARGON_MEMORY_KIB,
            passes: ARGON_PASSES,
            lanes: ARGON_LANES,
            nonce: hex::encode(nonce),
            sealed: hex::encode(&*data),
        })?;
        info!("unlock password set");
        Ok(())
    }

    /// Back to opening without a password.
    pub fn remove_password(&self, key: &DbKey) -> Result<(), VaultError> {
        let mut hex_str = key.to_hex();
        self.write(&Saved::Device { key: std::mem::take(&mut *hex_str) })?;
        info!("unlock password removed");
        Ok(())
    }

    /// Forget the key (used by "start fresh" after a lost key or password).
    pub fn reset(&self) -> Result<DbKey, VaultError> {
        let key = DbKey::generate()?;
        let mut hex_str = key.to_hex();
        self.write(&Saved::Device { key: std::mem::take(&mut *hex_str) })?;
        warn!("database key replaced; the old database cannot be read anymore");
        Ok(key)
    }
}

/// Fresh random bytes from the system's generator.
fn random<const N: usize>() -> Result<[u8; N], VaultError> {
    use aws_lc_rs::rand::{SystemRandom, generate};
    Ok(generate::<[u8; N]>(&SystemRandom::new()).map_err(|_| VaultError::Crypto)?.expose())
}

fn password_key(
    password: &str,
    salt: &[u8],
    memory_kib: u32,
    passes: u32,
    lanes: u32,
) -> Result<Zeroizing<[u8; KEY_LEN]>, VaultError> {
    use argon2::{Algorithm, Argon2, Params, Version};
    // The slot is read from outside the database: values far from Rustle's own are
    // refused, so a changed slot cannot make every start use gigabytes or hours.
    if !(8 * 1024..=1024 * 1024).contains(&memory_kib) || !(1..=10).contains(&passes) || !(1..=8).contains(&lanes) {
        return Err(VaultError::Damaged(format!(
            "unusual password settings ({memory_kib} KiB, {passes} passes, {lanes} lanes)"
        )));
    }
    let params =
        Params::new(memory_kib, passes, lanes, Some(KEY_LEN)).map_err(|e| VaultError::Damaged(e.to_string()))?;
    let mut out = Zeroizing::new([0u8; KEY_LEN]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, out.as_mut())
        .map_err(|_| VaultError::Crypto)?;
    Ok(out)
}

fn sealing_key(key: &[u8; KEY_LEN]) -> Result<LessSafeKey, VaultError> {
    Ok(LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| VaultError::Crypto)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_edits_require_the_same_profile_and_are_not_mail_drafts() {
        let key = DbKey::generate().unwrap();
        let edits = key.lock_contact(Some(42), "Alex", "alex@example.org, partial").unwrap();
        assert_eq!(key.unlock_contact(&edits).unwrap(), (Some(42), "Alex".into(), "alex@example.org, partial".into()));
        assert!(DbKey::generate().unwrap().unlock_contact(&edits).is_err());
        assert!(key.unlock_draft(&edits.0).is_err());
        assert!(!format!("{edits:?}").contains("Alex"));
    }

    #[test]
    fn only_the_same_vault_recovers_unsaved_edits() {
        let key = DbKey::generate().unwrap();
        let data = DraftContent { body: "Final edits".into(), ..Default::default() };
        let backup = key.lock_draft(Some(DraftId(7)), AccountId(1), &data).unwrap();
        assert_eq!(key.unlock_draft(&backup).unwrap(), (Some(DraftId(7)), AccountId(1), data));
        assert!(DbKey::generate().unwrap().unlock_draft(&backup).is_err());
    }

    /// A made-up password, different every run (no fixed passwords in the code).
    fn made_up() -> String {
        hex::encode(random::<8>().unwrap())
    }

    #[test]
    fn first_start_makes_one_key_and_keeps_it() {
        let slot = MemorySlot::default();
        let v = Vault::new(&slot);
        assert_eq!(v.lock().unwrap(), Lock::None);
        let a = v.open_without_password().unwrap().unwrap();
        let b = v.open_without_password().unwrap().unwrap();
        assert_eq!(a.0.as_ref(), b.0.as_ref());
        assert_eq!(v.lock().unwrap(), Lock::Device);
    }

    #[test]
    fn password_locks_the_same_key() {
        let slot = MemorySlot::default();
        let v = Vault::new(&slot);
        let key = v.open_without_password().unwrap().unwrap();
        let (first, second, wrong) = (made_up(), made_up(), made_up());
        v.set_password(&key, &first).unwrap();
        assert_eq!(v.lock().unwrap(), Lock::Password);
        assert!(v.open_without_password().unwrap().is_none(), "needs the password now");
        assert!(!slot.raw().unwrap().contains(&key.to_hex().as_str()[..16]), "key not saved readable");

        assert!(matches!(v.unlock(&wrong), Err(VaultError::WrongPassword)));
        assert_eq!(v.unlock(&first).unwrap().0.as_ref(), key.0.as_ref());

        v.set_password(&key, &second).unwrap();
        assert!(matches!(v.unlock(&first), Err(VaultError::WrongPassword)));
        assert_eq!(v.unlock(&second).unwrap().0.as_ref(), key.0.as_ref());

        v.remove_password(&key).unwrap();
        assert_eq!(v.lock().unwrap(), Lock::Device);
        assert_eq!(v.open_without_password().unwrap().unwrap().0.as_ref(), key.0.as_ref());
    }

    #[test]
    fn short_passwords_are_refused() {
        let slot = MemorySlot::default();
        let v = Vault::new(&slot);
        let key = v.open_without_password().unwrap().unwrap();
        assert!(matches!(v.set_password(&key, &made_up()[..5]), Err(VaultError::PasswordTooShort)));
        assert_eq!(v.lock().unwrap(), Lock::Device);
    }

    /// Security review: the Argon2 settings come from the slot, outside the
    /// database. A changed slot asking for 4 GB made every start run out of memory.
    #[test]
    fn unusual_password_settings_are_refused_before_any_work() {
        let slot = MemorySlot::default();
        let v = Vault::new(&slot);
        let key = v.open_without_password().unwrap().unwrap();
        let password = made_up();
        v.set_password(&key, &password).unwrap();
        let raw = slot.raw().unwrap();
        let huge = raw.replace(&format!("\"memory_kib\":{ARGON_MEMORY_KIB}"), "\"memory_kib\":4194304");
        assert_ne!(raw, huge, "the slot holds the memory setting");
        slot.save(&huge).unwrap();
        assert!(matches!(v.unlock(&password), Err(VaultError::Damaged(m)) if m.contains("unusual")));
        let slow = raw.replace(&format!("\"passes\":{ARGON_PASSES}"), "\"passes\":100000");
        slot.save(&slow).unwrap();
        assert!(matches!(v.unlock(&password), Err(VaultError::Damaged(_))));
        slot.save(&raw).unwrap();
        assert_eq!(v.unlock(&password).unwrap().0.as_ref(), key.0.as_ref());
    }

    #[test]
    fn the_key_never_shows_in_debug_output() {
        let key = DbKey::from_bytes([0xAB; KEY_LEN]);
        assert_eq!(format!("{key:?}"), "DbKey(hidden)");
    }

    #[test]
    fn a_damaged_slot_is_an_error_not_a_new_key() {
        let slot = MemorySlot::default();
        slot.save("not json").unwrap();
        assert!(matches!(Vault::new(&slot).open_without_password(), Err(VaultError::Damaged(_))));
        assert_eq!(slot.raw().unwrap(), "not json", "left alone");
    }

    #[test]
    fn empty_slot_refuses_to_mint_new_key_for_existing_encrypted_db() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("rustle.db");
        let real_key = DbKey::generate().unwrap();
        crate::Store::open(&db, &real_key).unwrap();
        let slot = MemorySlot::default();
        assert!(matches!(Vault::new(&slot).open_without_password_for(&db), Err(VaultError::MissingKey)));
        assert!(slot.raw().is_none(), "slot must stay empty instead of masking the lost key");
    }
}
