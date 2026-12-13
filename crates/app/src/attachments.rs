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

/// File types that run code (or point Windows at code) when opened. Rustle saves
/// these but never opens them for you: one click on a mail must not start a program.
const RUNS_CODE: &[&str] = &[
    "exe",
    "com",
    "scr",
    "pif",
    "cpl",
    "msi",
    "msp",
    "mst",
    "msix",
    "msixbundle",
    "appx",
    "appxbundle",
    "appinstaller",
    "application",
    "appref-ms",
    "gadget",
    "bat",
    "cmd",
    "ps1",
    "ps1xml",
    "ps2",
    "ps2xml",
    "psc1",
    "psc2",
    "psd1",
    "psm1",
    "vb",
    "vbs",
    "vbe",
    "js",
    "jse",
    "ws",
    "wsf",
    "wsc",
    "wsh",
    "sct",
    "hta",
    "jar",
    "jnlp",
    "py",
    "pyw",
    "sh",
    "lnk",
    "url",
    "scf",
    "inf",
    "reg",
    "dll",
    "sys",
    "ocx",
    "drv",
    "chm",
    "hlp",
    "msc",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "xll",
    "wll",
    "library-ms",
    "search-ms",
    "settingcontent-ms",
    "website",
    "diagcab",
    "theme",
    "themepack",
];

/// False for files that can run code when opened, going by the last extension
/// (so `invoice.pdf.exe` counts as a program).
pub fn safe_to_open(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let name = name.trim_end_matches(['.', ' ']);
    match name.rsplit_once('.') {
        Some((_, ext)) => !RUNS_CODE.contains(&ext.trim().to_ascii_lowercase().as_str()),
        None => true,
    }
}

/// Tell Windows the file came from outside, like a browser download does. Windows
/// and Office then warn or open it in protected view. Does nothing on other systems.
fn mark_as_downloaded(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(e) = std::fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            tracing::debug!(error = %e, "could not mark the attachment as downloaded");
        }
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
    mark_as_downloaded(&path);
    info!(message_id = message.0, index, bytes = bytes.len(), "attachment saved");
    Ok(path)
}

/// Write attachment `index` of a cached message to the exact file the user chose.
/// An existing file is replaced: the system's save window already asked about that.
pub fn save_to(store: &Store, message: MessageId, index: usize, path: &Path) -> anyhow::Result<()> {
    let raw = store.get_body(message)?.ok_or_else(|| anyhow!("message is not downloaded yet"))?;
    let bytes = rustle_protocol::mime::attachment_bytes(&raw, index).ok_or_else(|| anyhow!("attachment not found"))?;
    std::fs::write(path, &bytes).with_context(|| format!("writing {}", path.display()))?;
    mark_as_downloaded(path);
    info!(message_id = message.0, index, bytes = bytes.len(), "attachment saved to a chosen place");
    Ok(())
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

    /// Review finding: one click on an attachment saved it and ran it, whatever it was.
    #[test]
    fn programs_and_scripts_are_not_safe_to_open() {
        for name in [
            "setup.exe",
            "invoice.pdf.exe",
            "Photo.JPG.Scr",
            "run.bat",
            "run.cmd",
            "x.ps1",
            "x.vbs",
            "x.js",
            "x.hta",
            "x.msi",
            "x.jar",
            "shortcut.lnk",
            "link.url",
            "disk.iso",
            "keys.reg",
            "trailing.exe. ",
        ] {
            assert!(!safe_to_open(Path::new(name)), "{name} must not be opened");
        }
    }

    #[test]
    fn documents_and_pictures_are_safe_to_open() {
        for name in ["Factuur maart.pdf", "photo.jpg", "notes.txt", "sheet.xlsx", "archive.zip", "exe.pdf", "README"] {
            assert!(safe_to_open(Path::new(name)), "{name} should open");
        }
    }

    #[cfg(windows)]
    #[test]
    fn saved_files_are_marked_as_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, b"x").unwrap();
        mark_as_downloaded(&path);
        let mut stream = path.into_os_string();
        stream.push(":Zone.Identifier");
        assert!(std::fs::read_to_string(stream).unwrap().contains("ZoneId=3"));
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
                    has_attachments: false,
                    references: Vec::new(),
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
