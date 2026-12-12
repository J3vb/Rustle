//! Saving attachments to disk.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use rustle_domain::MessageId;
use rustle_storage::Store;
use tracing::info;

/// Where attachments go: the user's Downloads folder, or the home folder if there is none.
pub fn download_dir() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    Some(dirs.download_dir().map(Path::to_path_buf).unwrap_or_else(|| dirs.home_dir().to_path_buf()))
}

/// Make an attachment's name safe to use as a file name on Windows: no folders,
/// no reserved characters or device names, no trailing dots or spaces.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out: String = base
        .chars()
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    let out = out.trim_start().to_string();
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if out.is_empty() || out.chars().all(|c| c == '.') {
        "attachment".into()
    } else if reserved {
        format!("_{out}")
    } else {
        out
    }
}

/// `dir/name`, or `dir/name (2).ext` etc. if that file already exists.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).expect("ran out of file names")
}

/// Write attachment `index` of a cached message into `dir`. Returns the file written.
pub fn save(store: &Store, message: MessageId, index: usize, filename: &str, dir: &Path) -> anyhow::Result<PathBuf> {
    let raw = store.get_body(message)?.ok_or_else(|| anyhow!("message is not downloaded yet"))?;
    let bytes = rustle_protocol::mime::attachment_bytes(&raw, index).ok_or_else(|| anyhow!("attachment not found"))?;
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = unique_path(dir, &safe_file_name(filename));
    std::fs::write(&path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    info!(message_id = message.0, index, bytes = bytes.len(), "attachment saved");
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_cannot_escape_the_folder() {
        assert_eq!(safe_file_name("../../evil.exe"), "evil.exe");
        assert_eq!(safe_file_name("C:\\Windows\\x.dll"), "x.dll");
        assert_eq!(safe_file_name(".."), "attachment");
        assert_eq!(safe_file_name(""), "attachment");
    }

    #[test]
    fn windows_rules() {
        assert_eq!(safe_file_name("a:b?.txt"), "a_b_.txt");
        assert_eq!(safe_file_name("report.pdf. "), "report.pdf");
        assert_eq!(safe_file_name("con.txt"), "_con.txt");
        assert_eq!(safe_file_name("COM1"), "_COM1");
        assert_eq!(safe_file_name("COMPANY.txt"), "COMPANY.txt");
        assert_eq!(safe_file_name("Factuur maart.pdf"), "Factuur maart.pdf");
    }

    #[test]
    fn unique_names_count_up() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(unique_path(dir.path(), "a.pdf"), dir.path().join("a.pdf"));
        std::fs::write(dir.path().join("a.pdf"), b"x").unwrap();
        assert_eq!(unique_path(dir.path(), "a.pdf"), dir.path().join("a (2).pdf"));
        std::fs::write(dir.path().join("a (2).pdf"), b"x").unwrap();
        assert_eq!(unique_path(dir.path(), "a.pdf"), dir.path().join("a (3).pdf"));
        std::fs::write(dir.path().join("README"), b"x").unwrap();
        assert_eq!(unique_path(dir.path(), "README"), dir.path().join("README (2)"));
    }

    #[test]
    fn save_writes_the_attachment_bytes() {
        let store = Store::open_in_memory().unwrap();
        let acc = store
            .insert_account(&rustle_accounts::preset(rustle_domain::Provider::Telenet, "me@telenet.be", "Me"))
            .unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), None).unwrap();
        store
            .upsert_messages(
                inbox,
                &[rustle_domain::MessageHeaders {
                    uid: 1,
                    subject: "x".into(),
                    from: None,
                    to: vec![],
                    date: 0,
                    flags: Default::default(),
                    size: 1,
                    message_id_header: None,
                }],
            )
            .unwrap();
        let id = store.list_messages(inbox, 1, 0).unwrap()[0].id;
        let raw = b"From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/plain; name=\"note.txt\"\r\nContent-Disposition: attachment; filename=\"../note.txt\"\r\n\r\nsecret notes\r\n--b--\r\n";
        store.save_body(id, raw).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let body = rustle_protocol::mime::parse_body(raw);
        let a = &body.attachments[0];
        let path = save(&store, id, a.index, &a.filename, dir.path()).unwrap();
        assert_eq!(path, dir.path().join("note.txt"));
        assert_eq!(std::fs::read_to_string(path).unwrap().trim_end(), "secret notes");
    }
}
