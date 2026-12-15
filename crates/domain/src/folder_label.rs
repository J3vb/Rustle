//! Folder names in logs. A name you made yourself can be private ("Lawyer",
//! "Health"), so only the standard names of mail folders are written out; every
//! other part becomes a short code. While Rustle runs the same name gets the same
//! code, so a log still shows which lines are about one folder. The code is mixed
//! with a random key made at each start, so a list of guessed names cannot be
//! checked against a log.

use std::borrow::Cow;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::sync::OnceLock;

/// Parts of folder paths that every mailbox has, in lower case.
const STANDARD: &[&str] = &[
    "inbox",
    "sent",
    "sent items",
    "sent mail",
    "sent messages",
    "drafts",
    "trash",
    "bin",
    "deleted items",
    "deleted messages",
    "junk",
    "junk email",
    "junk e-mail",
    "spam",
    "archive",
    "archives",
    "all mail",
    "important",
    "starred",
    "outbox",
    "notes",
    "conversation history",
    "sync issues",
    "conflicts",
    "local failures",
    "server failures",
    "[gmail]",
    "[google mail]",
];

/// `INBOX/Lawyer` becomes `INBOX/#3f9a`: standard parts stay, the rest is a code.
pub fn folder_label(path: &str) -> Cow<'_, str> {
    if path.split('/').all(is_standard) {
        return Cow::Borrowed(path);
    }
    let parts: Vec<String> =
        path.split('/').map(|p| if is_standard(p) { p.to_string() } else { format!("#{:04x}", code(p)) }).collect();
    Cow::Owned(parts.join("/"))
}

fn is_standard(part: &str) -> bool {
    STANDARD.contains(&part.to_lowercase().as_str())
}

/// A keyed hash (SipHash with this run's random key), folded to 16 bits.
fn code(part: &str) -> u16 {
    static KEY: OnceLock<RandomState> = OnceLock::new();
    let h = KEY.get_or_init(RandomState::new).hash_one(part);
    (h ^ (h >> 16) ^ (h >> 32) ^ (h >> 48)) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_folders_stay_and_own_names_become_a_code() {
        assert_eq!(folder_label("INBOX"), "INBOX");
        assert_eq!(folder_label("[Gmail]/Sent Mail"), "[Gmail]/Sent Mail");
        assert!(matches!(folder_label("Deleted Items"), Cow::Borrowed(_)));
        let lawyer = folder_label("INBOX/Lawyer");
        assert!(lawyer.starts_with("INBOX/#") && !lawyer.contains("Lawyer"), "{lawyer}");
        assert_eq!(folder_label("INBOX/Lawyer"), lawyer, "the same name, the same code");
        let codes: std::collections::HashSet<_> =
            ["Doctor", "Bank", "School", "Lawyer", "Family"].iter().map(|p| code(p)).collect();
        assert!(codes.len() > 1, "other names, other codes");
        assert!(!folder_label("Private.Stuff").contains("Stuff"));
    }
}
