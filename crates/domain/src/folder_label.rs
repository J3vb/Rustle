//! Folder names in logs. A name you made yourself can be private ("Lawyer",
//! "Health"), so only the standard names of mail folders are written out; every
//! other part becomes a short code. The same name always gets the same code, so a
//! log still shows which lines are about one folder.

use std::borrow::Cow;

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

/// FNV-1a, folded to 16 bits: short, the same on every PC and in every version.
fn code(part: &str) -> u16 {
    let mut h: u32 = 0x811c_9dc5;
    for b in part.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    ((h >> 16) ^ (h & 0xffff)) as u16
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
        assert_ne!(folder_label("INBOX/Doctor"), lawyer);
        assert!(!folder_label("Private.Stuff").contains("Stuff"));
    }
}
