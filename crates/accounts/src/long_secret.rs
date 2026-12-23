//! Secrets too long for one entry of the credential store.
//!
//! Windows Credential Manager takes at most 2560 bytes in an entry and text is stored as
//! UTF-16, so 1280 characters. A Microsoft refresh token can be longer. Such a secret is
//! cut into parts (`<name>.a0`, `<name>.a1`, …) and the entry itself says how many there
//! are. A short one is stored whole, so entries written by older versions read as before.
//!
//! A new long secret goes into the other set of parts (`a` or `b`) and the entry is
//! switched over last, so a write that fails halfway leaves the old secret as it was.

use tracing::{debug, warn};
use zeroize::Zeroizing;

use crate::AccountsError;

/// Characters (UTF-16 units) in one entry: a little under what Windows takes.
const MAX_UNITS: usize = 1200;
/// Far more than any sign-in token needs.
const MAX_PARTS: usize = 64;
/// How an entry that only points at its parts starts.
const MARK: &str = "rustle-parts:1:";
const SLOTS: [char; 2] = ['a', 'b'];

/// The credential store itself: entries with a name and a text.
pub(crate) trait Entries {
    fn read(&self, name: &str) -> Result<Option<String>, AccountsError>;
    fn write(&self, name: &str, value: &str) -> Result<(), AccountsError>;
    /// Removing an entry that is not there is fine.
    fn remove(&self, name: &str) -> Result<(), AccountsError>;
}

/// What the entry of a long secret says.
struct Head {
    slot: char,
    count: usize,
    /// Of the whole secret, to notice parts that are missing or from another write.
    check: u64,
}

impl Head {
    fn parse(text: &str) -> Option<Self> {
        let mut fields = text.strip_prefix(MARK)?.split(':');
        let slot_name = fields.next()?;
        let slot = SLOTS.into_iter().find(|s| slot_name == s.to_string())?;
        let count = fields.next()?.parse().ok().filter(|n| (1..=MAX_PARTS).contains(n))?;
        let check = u64::from_str_radix(fields.next()?, 16).ok()?;
        Some(Self { slot, count, check })
    }

    fn render(&self) -> String {
        format!("{MARK}{}:{}:{:016x}", self.slot, self.count, self.check)
    }
}

fn part_name(name: &str, slot: char, index: usize) -> String {
    format!("{name}.{slot}{index}")
}

/// Pieces of at most [`MAX_UNITS`], cut between characters.
fn split(value: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let (mut start, mut units) = (0, 0);
    for (at, c) in value.char_indices() {
        if units + c.len_utf16() > MAX_UNITS {
            pieces.push(&value[start..at]);
            (start, units) = (at, 0);
        }
        units += c.len_utf16();
    }
    pieces.push(&value[start..]);
    pieces
}

fn head_of(store: &dyn Entries, name: &str) -> Option<Head> {
    match store.read(name) {
        Ok(text) => text.map(Zeroizing::new).and_then(|t| Head::parse(&t)),
        Err(e) => {
            debug!(entry = name, error = %e, "could not read the old entry; writing over it");
            None
        }
    }
}

/// Remove the parts of one set, from number `from` on: the last one first, so that a
/// removal cut off halfway leaves no gap that hides the rest from the next one. Up to
/// `known` they are removed whether or not one before them is missing.
fn sweep(store: &dyn Entries, name: &str, slot: char, from: usize, known: usize) -> Result<(), AccountsError> {
    let mut end = from.max(known);
    while end < MAX_PARTS && store.read(&part_name(name, slot, end))?.map(Zeroizing::new).is_some() {
        end += 1;
    }
    (from..end).rev().try_for_each(|i| store.remove(&part_name(name, slot, i)))
}

/// [`sweep`] after a write: what stays behind is only clutter.
fn tidy(store: &dyn Entries, name: &str, slot: char, from: usize) {
    if let Err(e) = sweep(store, name, slot, from, 0) {
        debug!(entry = name, error = %e, "could not remove old parts of a secret");
    }
}

pub(crate) fn get(store: &dyn Entries, name: &str) -> Result<Option<String>, AccountsError> {
    let Some(mut entry) = store.read(name)? else { return Ok(None) };
    // Another write can switch the entry over while the parts are read: then look again.
    for _ in 0..3 {
        let Some(head) = Head::parse(&entry) else { return Ok(Some(entry)) };
        let mut whole = Zeroizing::new(String::with_capacity(head.count * MAX_UNITS));
        for i in 0..head.count {
            let Some(part) = store.read(&part_name(name, head.slot, i))?.map(Zeroizing::new) else { break };
            whole.push_str(&part);
        }
        if crate::secrets::fnv1a_64(whole.as_bytes()) == head.check {
            return Ok(Some(std::mem::take(&mut *whole)));
        }
        match store.read(name)? {
            Some(now) if now != entry => entry = now,
            _ => break,
        }
    }
    // Missing, so that the user is asked to sign in again.
    warn!(entry = name, "a long secret is incomplete");
    Ok(None)
}

pub(crate) fn set(store: &dyn Entries, name: &str, value: &str) -> Result<(), AccountsError> {
    let old = head_of(store, name);
    if value.encode_utf16().count() <= MAX_UNITS && !value.starts_with(MARK) {
        store.write(name, value)?;
        if old.is_some() {
            SLOTS.into_iter().for_each(|slot| tidy(store, name, slot, 0));
        }
        return Ok(());
    }
    let pieces = split(value);
    if pieces.len() > MAX_PARTS {
        return Err(AccountsError::Secret("the secret is too long to store".into()));
    }
    let [a, b] = SLOTS;
    let (slot, other) = if old.is_some_and(|h| h.slot == a) { (b, a) } else { (a, b) };
    let head = Head { slot, count: pieces.len(), check: crate::secrets::fnv1a_64(value.as_bytes()) };
    // The parts first: until the entry is switched, the old secret is still whole.
    let written = pieces
        .iter()
        .enumerate()
        .try_for_each(|(i, piece)| store.write(&part_name(name, slot, i), piece))
        .and_then(|()| store.write(name, &head.render()));
    if let Err(e) = written {
        tidy(store, name, slot, 0);
        return Err(e);
    }
    tidy(store, name, other, 0);
    tidy(store, name, slot, head.count);
    debug!(entry = name, parts = head.count, "long secret saved in parts");
    Ok(())
}

/// The parts first: should that fail halfway, the entry is still there to try again.
pub(crate) fn remove(store: &dyn Entries, name: &str) -> Result<(), AccountsError> {
    let head = head_of(store, name);
    SLOTS.into_iter().try_for_each(|slot| {
        let known = head.as_ref().filter(|h| h.slot == slot).map_or(0, |h| h.count);
        sweep(store, name, slot, 0, known)
    })?;
    store.remove(name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;

    /// A store as strict as Windows, that can be told to stop taking writes.
    #[derive(Default)]
    struct Fake {
        entries: Mutex<BTreeMap<String, String>>,
        writes_left: Mutex<Option<usize>>,
    }

    impl Fake {
        fn names(&self) -> Vec<String> {
            self.entries.lock().unwrap().keys().cloned().collect()
        }
    }

    impl Entries for Fake {
        fn read(&self, name: &str) -> Result<Option<String>, AccountsError> {
            Ok(self.entries.lock().unwrap().get(name).cloned())
        }
        fn write(&self, name: &str, value: &str) -> Result<(), AccountsError> {
            assert!(value.encode_utf16().count() * 2 <= 2560, "an entry is too long for Windows");
            if let Some(left) = self.writes_left.lock().unwrap().as_mut() {
                *left = left.checked_sub(1).ok_or_else(|| AccountsError::Secret("full".into()))?;
            }
            self.entries.lock().unwrap().insert(name.into(), value.into());
            Ok(())
        }
        fn remove(&self, name: &str) -> Result<(), AccountsError> {
            self.entries.lock().unwrap().remove(name);
            Ok(())
        }
    }

    fn long(letter: char, length: usize) -> String {
        std::iter::repeat_n(letter, length).collect()
    }

    #[test]
    fn long_and_short_secrets_replace_each_other_without_leftovers() {
        let store = Fake::default();
        // Also characters that take two UTF-16 units, and a short text that looks like a head.
        let values = [
            long('x', 5000),
            long('y', 1300),
            long('😀', 1500),
            "short".into(),
            long('z', 1201),
            format!("{MARK}a:2:00"),
            long('w', 1200),
        ];
        for value in values {
            set(&store, "rt", &value).unwrap();
            assert_eq!(get(&store, "rt").unwrap().as_deref(), Some(value.as_str()));
            let parts =
                if value.encode_utf16().count() > 1200 || value.starts_with(MARK) { split(&value).len() } else { 0 };
            assert_eq!(store.names().len(), 1 + parts, "{:?}", store.names());
        }
        set(&store, "rt", &long('x', 5000)).unwrap();
        remove(&store, "rt").unwrap();
        assert!(store.names().is_empty(), "{:?}", store.names());
        assert_eq!(get(&store, "rt").unwrap(), None);
    }

    #[test]
    fn an_entry_of_an_older_version_reads_as_it_is() {
        let store = Fake::default();
        store.write("rt", "old-refresh-token").unwrap();
        assert_eq!(get(&store, "rt").unwrap().as_deref(), Some("old-refresh-token"));
        set(&store, "rt", &long('n', 2000)).unwrap();
        assert_eq!(get(&store, "rt").unwrap(), Some(long('n', 2000)));
    }

    #[test]
    fn a_write_that_fails_halfway_keeps_the_old_secret() {
        for old in [long('o', 3000), "short-old".into()] {
            // Three parts and the entry: stop before each of the four writes.
            for writes in 0..4 {
                let store = Fake::default();
                set(&store, "rt", &old).unwrap();
                let before = store.names();
                *store.writes_left.lock().unwrap() = Some(writes);
                assert!(set(&store, "rt", &long('n', 3000)).is_err());
                assert_eq!(get(&store, "rt").unwrap().as_deref(), Some(old.as_str()), "after {writes} writes");
                assert_eq!(store.names(), before, "no half-written parts stay behind");
            }
        }
    }

    #[test]
    fn a_missing_or_foreign_part_means_no_secret_not_half_of_one() {
        let store = Fake::default();
        set(&store, "rt", &long('x', 3000)).unwrap();
        store.write("rt.a1", "from another write").unwrap();
        assert_eq!(get(&store, "rt").unwrap(), None);
        store.remove("rt.a1").unwrap();
        assert_eq!(get(&store, "rt").unwrap(), None);
        remove(&store, "rt").unwrap();
        assert!(store.names().is_empty(), "a part behind the gap goes too: {:?}", store.names());
    }
}
