//! Saving attachments to disk, after a virus check, marked as coming from the internet.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use rustle_domain::MessageId;
use rustle_storage::Store;
use tracing::info;

/// The user's Downloads folder, or the home folder if there is none.
pub fn downloads() -> Option<PathBuf> {
    let dirs = directories::UserDirs::new()?;
    Some(dirs.download_dir().map(Path::to_path_buf).unwrap_or_else(|| dirs.home_dir().to_path_buf()))
}

/// Where a click on an attachment saves it: a `Rustle` folder inside Downloads.
/// Not Downloads itself: rustle.exe often runs from there, and Windows looks for
/// programs and DLLs next to the running exe first.
pub fn download_dir() -> Option<PathBuf> {
    Some(downloads()?.join("Rustle"))
}

/// Characters that change the reading direction or are invisible. They let
/// `invoice\u{202E}fdp.exe` look like `invoiceexe.pdf`.
fn hides_the_real_name(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{061C}' | '\u{FEFF}')
}

/// Maximum characters kept in a sanitized attachment file name (fits Windows path limits).
const MAX_SAFE_NAME_CHARS: usize = 200;
/// Linux also counts bytes (255 at most); this leaves room for " (2)". Windows counts
/// characters only.
const MAX_SAFE_NAME_BYTES: usize = if cfg!(windows) { 1024 } else { 240 };

/// The longest start of `text` within both limits.
fn start_of(text: &str, chars: usize, bytes: usize) -> &str {
    let end = text.char_indices().take(chars).map(|(at, c)| at + c.len_utf8()).take_while(|end| *end <= bytes).last();
    &text[..end.unwrap_or(0)]
}

/// An attachment name as it may be shown: without direction marks, invisible or control characters.
pub fn display_name(name: &str) -> String {
    name.chars().filter(|c| !hides_the_real_name(*c) && !c.is_control()).collect()
}

/// Make an attachment's name safe to use as a file name on Windows: no folders,
/// no reserved characters or device names, no trailing dots or spaces, and capped length.
pub fn safe_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut out: String = base
        .chars()
        .filter(|c| !hides_the_real_name(*c))
        .map(|c| if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    let mut out = out.trim_start().to_string();
    if out.chars().count() > MAX_SAFE_NAME_CHARS || out.len() > MAX_SAFE_NAME_BYTES {
        let truncated = match out.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.chars().count() <= 20 => {
                let chars = MAX_SAFE_NAME_CHARS.saturating_sub(ext.chars().count() + 1);
                let head = start_of(stem, chars, MAX_SAFE_NAME_BYTES.saturating_sub(ext.len() + 1));
                format!("{}.{ext}", head.trim_end_matches(['.', ' ']))
            }
            _ => start_of(&out, MAX_SAFE_NAME_CHARS, MAX_SAFE_NAME_BYTES).to_string(),
        };
        out = truncated.trim_end_matches(['.', ' ']).to_string();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && matches!(&stem[3..], "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    if out.is_empty() || out.chars().all(|c| c == '.') {
        "attachment".into()
    } else if reserved {
        format!("_{out}")
    } else {
        out
    }
}

/// File types that one click opens with their app. Everything else is saved but not
/// opened: a list of dangerous types always misses some (`.html`, `.rdp`, `.one`, ...),
/// so this lists the safe ones instead. Office files that can hold macros are not here.
const OPENS_WITH_ONE_CLICK: &[&str] = &[
    "pdf", "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "heic", "heif", "avif", "txt", "csv", "ics",
    "vcf", "eml", "docx", "xlsx", "pptx", "odt", "ods", "odp", "zip", "mp3", "m4a", "wav", "mp4", "mov",
];

/// True only for file types on the safe list, going by the last extension
/// (so `invoice.pdf.exe` is a program, and a name without extension is not opened).
pub fn safe_to_open(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    let name = name.trim_end_matches(['.', ' ']);
    match name.rsplit_once('.') {
        Some((_, ext)) => OPENS_WITH_ONE_CLICK.contains(&ext.trim().to_ascii_lowercase().as_str()),
        None => false,
    }
}

/// What the log may say about a failed save or open: the kind of failure, never the file
/// name or the path (the error itself has both).
pub fn failure_for_log(e: &anyhow::Error) -> String {
    if let Some(flagged) = e.downcast_ref::<crate::scan::Flagged>() {
        return format!("flagged by {}", flagged.by);
    }
    match e.chain().find_map(|cause| cause.downcast_ref::<std::io::Error>()) {
        Some(io) => match io.raw_os_error() {
            Some(code) => format!("{:?} (os error {code})", io.kind()),
            None => format!("{:?}", io.kind()),
        },
        None => "other, shown on screen".into(),
    }
}

/// Tell Windows the file came from outside, like a browser download does. Windows
/// and Office then warn or open it in protected view. Does nothing on other systems.
pub fn mark_as_downloaded(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        if let Err(e) = std::fs::write(&stream, "[ZoneTransfer]\r\nZoneId=3\r\n") {
            tracing::debug!(error = %e, "could not mark the attachment as downloaded");
        }
    }
}

/// Atomically create a new file in `dir` without overwriting an existing file (`create_new`),
/// trying `name`, then `stem (2)ext`, `stem (3)ext`, ... on collision.
fn create_unique_file(dir: &Path, name: &str, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for attempt in 1u64..=10_000 {
        let candidate = if attempt == 1 { dir.join(name) } else { dir.join(format!("{stem} ({attempt}){ext}")) };
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes) {
                    drop(file);
                    let _ = std::fs::remove_file(&candidate);
                    return Err(e).with_context(|| format!("writing {}", candidate.display()));
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("writing {}", candidate.display())),
        }
    }
    Err(anyhow!("could not pick a free file name for {name}"))
}

/// Write attachment `index` of a cached message into `dir`. Returns the file written,
/// and whether a virus scanner looked at it.
#[cfg_attr(not(test), expect(dead_code, reason = "production callers extract bytes first and call save_bytes"))]
pub fn save(
    store: &Store,
    message: MessageId,
    index: usize,
    filename: &str,
    dir: &Path,
) -> anyhow::Result<(PathBuf, bool)> {
    let raw = store.get_body(message)?.ok_or_else(|| anyhow!("message is not downloaded yet"))?;
    let bytes = rustle_protocol::mime::attachment_bytes(&raw, index).ok_or_else(|| anyhow!("attachment not found"))?;
    save_bytes(bytes, message, index, filename, dir, None)
}

/// Scan pre-extracted attachment bytes and write them into `dir`, aborting if `cancel` is set.
pub fn save_bytes(
    bytes: Vec<u8>,
    message: MessageId,
    index: usize,
    filename: &str,
    dir: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> anyhow::Result<(PathBuf, bool)> {
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(anyhow!("Rustle locked before the file was saved"));
    }
    let (bytes, checked) = crate::scan::attachment_in_time_cancelable(bytes, filename.to_string(), cancel)?;
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(anyhow!("Rustle locked before the file was saved"));
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let path = create_unique_file(dir, &safe_file_name(filename), &bytes)?;
    mark_as_downloaded(&path);
    info!(message_id = message.0, index, bytes = bytes.len(), checked, "attachment saved");
    Ok((path, checked))
}

/// Write attachment `index` of a cached message to the exact file the user chose.
/// An existing file is replaced: the system's save window already asked about that.
/// Returns whether a virus scanner looked at it.
#[cfg_attr(not(test), expect(dead_code, reason = "production callers extract bytes first and call save_bytes_to"))]
pub fn save_to(store: &Store, message: MessageId, index: usize, filename: &str, path: &Path) -> anyhow::Result<bool> {
    let raw = store.get_body(message)?.ok_or_else(|| anyhow!("message is not downloaded yet"))?;
    let bytes = rustle_protocol::mime::attachment_bytes(&raw, index).ok_or_else(|| anyhow!("attachment not found"))?;
    save_bytes_to(bytes, message, index, filename, path, None)
}

/// Scan pre-extracted attachment bytes and write them to `path`, aborting if `cancel` is set.
pub fn save_bytes_to(
    bytes: Vec<u8>,
    message: MessageId,
    index: usize,
    filename: &str,
    path: &Path,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> anyhow::Result<bool> {
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(anyhow!("Rustle locked before the file was saved"));
    }
    // The scanner and the warning get the attachment's own name, not the one typed in the save window.
    let (bytes, checked) = crate::scan::attachment_in_time_cancelable(bytes, filename.to_string(), cancel)?;
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(anyhow!("Rustle locked before the file was saved"));
    }
    replace_download(path, &bytes, cancel).with_context(|| format!("writing {}", path.display()))?;
    info!(message_id = message.0, index, bytes = bytes.len(), checked, "attachment saved to a chosen place");
    Ok(checked)
}

/// Publish a scanned file only after the complete download has reached disk.
/// A sibling temp file keeps the rename on one volume and takes the Windows
/// Zone.Identifier stream with it. Dropping it cleans up any failed write.
pub fn replace_download(
    path: &Path,
    bytes: &[u8],
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> std::io::Result<()> {
    use std::io::Write;
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    mark_as_downloaded(temp.path());
    if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst)) {
        return Err(std::io::Error::other("Rustle locked before the file was saved"));
    }
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn a_long_name_in_another_script_can_still_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        for name in [format!("{}.pdf", "請".repeat(150)), "é".repeat(200)] {
            let safe = safe_file_name(&name);
            assert!(safe.len() <= MAX_SAFE_NAME_BYTES, "{}", safe.len());
            assert_eq!(safe.ends_with(".pdf"), name.ends_with(".pdf"));
            // Twice: the second gets " (2)".
            for _ in 0..2 {
                create_unique_file(dir.path(), &safe, b"x").unwrap();
            }
        }
    }

    #[test]
    fn the_log_gets_the_kind_of_failure_and_never_the_file_name() {
        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "C:\\Users\\Ann\\payslip.pdf");
        let chain = anyhow::Error::new(denied).context("could not save payslip.pdf");
        assert_eq!(failure_for_log(&chain), "PermissionDenied");
        assert_eq!(failure_for_log(&anyhow::anyhow!("no room for payslip.pdf")), "other, shown on screen");
    }

    #[test]
    fn cancelled_and_failed_saves_keep_the_old_file_and_leave_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mail.eml");
        std::fs::write(&path, b"old").unwrap();
        let locked = std::sync::atomic::AtomicBool::new(true);
        assert!(replace_download(&path, b"partial", Some(&locked)).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        let folder = dir.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(replace_download(&folder, b"new", None).is_err());
        assert!(folder.is_dir());
        replace_download(&path, b"complete", None).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"complete");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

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
        assert_eq!(safe_file_name("COM0"), "_COM0");
        assert_eq!(safe_file_name("COM1"), "_COM1");
        assert_eq!(safe_file_name("LPT0.txt"), "_LPT0.txt");
        assert_eq!(safe_file_name("COMPANY.txt"), "COMPANY.txt");
        assert_eq!(safe_file_name("Factuur maart.pdf"), "Factuur maart.pdf");
        assert_eq!(safe_file_name("CONOUT$.txt"), "_CONOUT$.txt");
        assert_eq!(safe_file_name("lpt²"), "_lpt²");
    }

    /// Security review finding 8: a right-to-left mark (U+202E) made `invoice<RLO>fdp.exe`
    /// look like `invoiceexe.pdf`, in Rustle and in Explorer.
    #[test]
    fn direction_marks_cannot_hide_the_real_extension() {
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(display_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("a\u{2066}b\u{200F}c\u{FEFF}.pdf"), "abc.pdf");
        assert!(!safe_to_open(Path::new(&safe_file_name("invoice\u{202E}fdp.exe"))));
    }

    #[test]
    fn a_click_saves_into_a_folder_of_its_own() {
        if let (Some(dir), Some(downloads)) = (download_dir(), downloads()) {
            assert_eq!(dir, downloads.join("Rustle"));
        }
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
            "page.html",
            "page.HTM",
            "drawing.svg",
            "remote.rdp",
            "sandbox.wsb",
            "notes.one",
            "update.cab",
            "pack.7z",
            "pack.rar",
            "macro.docm",
            "old.doc",
            "query.iqy",
            "cert.cer",
            "README",
        ] {
            assert!(!safe_to_open(Path::new(name)), "{name} must not be opened");
        }
    }

    #[test]
    fn documents_and_pictures_are_safe_to_open() {
        for name in
            ["Factuur maart.pdf", "photo.jpg", "notes.txt", "sheet.xlsx", "archive.zip", "exe.pdf", "Photo.JPEG"]
        {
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
        assert_eq!(create_unique_file(dir.path(), "a.pdf", b"1").unwrap(), dir.path().join("a.pdf"));
        assert_eq!(create_unique_file(dir.path(), "a.pdf", b"2").unwrap(), dir.path().join("a (2).pdf"));
        assert_eq!(create_unique_file(dir.path(), "a.pdf", b"3").unwrap(), dir.path().join("a (3).pdf"));
        assert_eq!(create_unique_file(dir.path(), "README", b"1").unwrap(), dir.path().join("README"));
        assert_eq!(create_unique_file(dir.path(), "README", b"2").unwrap(), dir.path().join("README (2)"));
    }

    /// A store with one message whose body is `raw`.
    fn store_with(raw: &[u8]) -> (Store, MessageId) {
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
                    cc: Vec::new(),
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
        store.save_body(id, raw).unwrap();
        (store, id)
    }

    #[test]
    fn save_writes_the_attachment_bytes() {
        let raw = b"From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/plain; name=\"note.txt\"\r\nContent-Disposition: attachment; filename=\"../note.txt\"\r\n\r\nsecret notes\r\n--b--\r\n";
        let (store, id) = store_with(raw);
        let dir = tempfile::tempdir().unwrap();
        let body = rustle_protocol::mime::parse_body(raw);
        let a = &body.attachments[0];
        let (path, _) = save(&store, id, a.index, &a.filename, dir.path()).unwrap();
        assert_eq!(path, dir.path().join("note.txt"));
        assert_eq!(std::fs::read_to_string(path).unwrap().trim_end(), "secret notes");
    }

    /// Jeroen: "need to also make sure the .pdf are not virusses". A flagged
    /// attachment is never written to disk, by a click or by Save as.
    #[test]
    fn a_flagged_attachment_is_not_saved() {
        let mut raw = b"From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: application/pdf; name=\"invoice.pdf\"\r\nContent-Disposition: attachment; filename=\"invoice.pdf\"\r\n\r\n".to_vec();
        raw.extend(crate::scan::tests::eicar());
        raw.extend_from_slice(b"\r\n--b--\r\n");
        let (store, id) = store_with(&raw);
        let a = rustle_protocol::mime::parse_body(&raw).attachments[0].clone();
        let dir = tempfile::tempdir().unwrap();

        let err = save(&store, id, a.index, &a.filename, dir.path()).unwrap_err();
        assert!(err.downcast_ref::<crate::scan::Flagged>().is_some(), "{err}");
        assert!(!dir.path().join("invoice.pdf").exists());

        let chosen = dir.path().join("chosen.pdf");
        assert!(save_to(&store, id, a.index, &a.filename, &chosen).is_err());
        assert!(!chosen.exists());
    }

    #[test]
    fn hardened_names_and_atomic_save() {
        assert_eq!(display_name("ok\r\n\x1b[31m\u{202E}bad.pdf"), "ok[31mbad.pdf");
        assert_eq!(safe_file_name("CON .txt"), "_CON .txt");
        assert_eq!(safe_file_name("aux .pdf"), "_aux .pdf");
        let long = format!("{}.pdf", "a".repeat(300));
        let cleaned = safe_file_name(&long);
        assert!(cleaned.chars().count() <= MAX_SAFE_NAME_CHARS);
        assert!(cleaned.ends_with(".pdf"));

        let dir = tempfile::tempdir().unwrap();
        let p1 = create_unique_file(dir.path(), "note.txt", b"one").unwrap();
        let p2 = create_unique_file(dir.path(), "note.txt", b"two").unwrap();
        assert_eq!(p1, dir.path().join("note.txt"));
        assert_eq!(p2, dir.path().join("note (2).txt"));
        assert_eq!(std::fs::read(&p1).unwrap(), b"one");
        assert_eq!(std::fs::read(&p2).unwrap(), b"two");
    }

    #[test]
    fn save_bytes_aborts_when_cancelled_on_lock() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(true);
        assert!(save_bytes(b"secret".to_vec(), MessageId(1), 0, "note.txt", dir.path(), Some(&cancel)).is_err());
        assert!(!dir.path().join("note.txt").exists());
        let chosen = dir.path().join("chosen.txt");
        assert!(save_bytes_to(b"secret".to_vec(), MessageId(1), 0, "note.txt", &chosen, Some(&cancel)).is_err());
        assert!(!chosen.exists());
    }
}
