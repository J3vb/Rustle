//! Virus check for attachments before Rustle previews a PDF, saves or opens an
//! attachment, or saves a whole mail. (Picture previews are not checked yet.) On
//! Windows it asks the installed virus scanner (Windows Security or another one
//! that plugs into AMSI). The EICAR test file is always caught, so the warning
//! can be tried on any PC without real malware.

use tracing::{info, warn};

/// What the virus check said about an attachment.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// The scanner looked and found nothing.
    #[cfg_attr(not(windows), allow(dead_code))]
    Clean,
    /// The scanner says it is dangerous. `by` names who said so.
    Flagged { by: &'static str },
    /// No scanner could look at it; the reason is for the log.
    NotScanned(String),
}

impl Verdict {
    #[cfg(test)]
    pub fn is_flagged(&self) -> bool {
        matches!(self, Verdict::Flagged { .. })
    }
}

/// The error a save or open returns for a flagged attachment.
#[derive(Debug)]
pub struct Flagged {
    pub name: String,
    pub by: &'static str,
}

impl std::fmt::Display for Flagged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} says \"{}\" is dangerous. Rustle did not save or open it.", self.by, self.name)
    }
}

impl std::error::Error for Flagged {}

/// The standard harmless test file every virus scanner flags, stored backwards so
/// that scanners do not flag rustle.exe itself.
const EICAR_BACKWARDS: &[u8] = b"*H+H$!ELIF-TSET-SURIVITNA-DRADNATS-RACIE$}7)CC7)^P(45XZP\\4[PA@%P!O5X";

fn eicar_bytes() -> Vec<u8> {
    EICAR_BACKWARDS.iter().rev().copied().collect()
}

/// The EICAR rule scanners use: the file starts with the test string and is at
/// most 128 bytes, so a document that only quotes it is not flagged.
fn is_eicar(bytes: &[u8], eicar: &[u8]) -> bool {
    bytes.len() <= 128 && bytes.starts_with(eicar)
}

/// Check `bytes` (the attachment called `name`) for viruses.
pub fn scan(bytes: &[u8], name: &str) -> Verdict {
    let eicar = eicar_bytes();
    let verdict = match platform_scan(bytes, name) {
        Verdict::Flagged { by } => Verdict::Flagged { by },
        other if is_eicar(bytes, &eicar) => {
            info!(scanner = ?other, "EICAR test file found by Rustle itself");
            Verdict::Flagged { by: "The virus check" }
        }
        other => other,
    };
    match &verdict {
        Verdict::Flagged { by } => warn!(by, bytes = bytes.len(), "attachment flagged as dangerous"),
        // On Windows a check that does not run is a problem worth seeing in the log.
        Verdict::NotScanned(reason) if cfg!(windows) => warn!(%reason, "attachment not virus checked"),
        Verdict::NotScanned(reason) => info!(%reason, "attachment not virus checked"),
        Verdict::Clean => {}
    }
    verdict
}

/// Check, and turn a flagged result into an error that says what happened.
pub fn refuse_if_flagged(bytes: &[u8], name: &str) -> Result<(), Flagged> {
    match scan(bytes, name) {
        Verdict::Flagged { by } => Err(Flagged { name: crate::attachments::display_name(name), by }),
        _ => Ok(()),
    }
}

/// Check one attachment before it is saved or opened. A mail attached to the mail
/// (`.eml`) is also checked part by part, because a scanner may not look inside it.
pub fn refuse_attachment(bytes: &[u8], name: &str) -> Result<(), Flagged> {
    refuse_if_flagged(bytes, name)?;
    if looks_like_a_mail(bytes, name) {
        refuse_if_any_attachment_flagged(bytes)?;
    }
    Ok(())
}

/// A `.eml` name, or a first line that starts with a header every mail has.
fn looks_like_a_mail(bytes: &[u8], name: &str) -> bool {
    const HEADERS: &[&str] =
        &["from:", "received:", "return-path:", "mime-version:", "subject:", "date:", "to:", "message-id:"];
    let first = bytes.split(|b| *b == b'\n').next().unwrap_or_default();
    let first = String::from_utf8_lossy(&first[..first.len().min(40)]).to_ascii_lowercase();
    name.to_ascii_lowercase().ends_with(".eml") || HEADERS.iter().any(|h| first.starts_with(h))
}

/// Longest a virus check of one PDF may take before its preview is given up.
pub const TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Check `bytes` on a thread of its own and wait at most `limit` (or until
/// `cancel` is set), so a scanner that hangs cannot hold up the next preview.
/// Gives the bytes back with the answer.
pub fn scan_in_time(
    bytes: Vec<u8>,
    name: String,
    limit: std::time::Duration,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<(Vec<u8>, Verdict), &'static str> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let span = tracing::Span::current();
    std::thread::spawn(move || {
        let _span = span.entered();
        let verdict = scan(&bytes, &name);
        let _ = tx.send((bytes, verdict));
    });
    let deadline = std::time::Instant::now() + limit;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(answer) => return Ok(answer),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("the virus check stopped"),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("the preview was no longer needed");
        }
        if std::time::Instant::now() >= deadline {
            warn!("the virus check took too long; no preview");
            return Err("the virus check took too long");
        }
    }
}

/// Check every file part of a whole mail (attachments, inline pictures, files in
/// forwarded mails), and the mail as a whole, before the mail is written to disk.
pub fn refuse_if_any_attachment_flagged(raw: &[u8]) -> Result<(), Flagged> {
    refuse_if_flagged(raw, "mail.eml")?;
    for (name, bytes) in rustle_protocol::mime::every_file_part(raw) {
        refuse_if_flagged(&bytes, &name)?;
    }
    Ok(())
}

#[cfg(windows)]
fn platform_scan(bytes: &[u8], name: &str) -> Verdict {
    use windows::Win32::System::Antimalware::{
        AMSI_RESULT_BLOCKED_BY_ADMIN_END, AMSI_RESULT_BLOCKED_BY_ADMIN_START, AMSI_RESULT_DETECTED, AmsiInitialize,
        AmsiScanBuffer, AmsiUninitialize,
    };
    use windows::core::{HSTRING, w};

    let Ok(len) = u32::try_from(bytes.len()) else { return Verdict::NotScanned("too big for the scanner".into()) };
    let content_name = HSTRING::from(crate::attachments::safe_file_name(name));
    // AMSI talks to the scanner through COM, and Rustle's worker threads never set
    // COM up. A thread that already has it (in another mode) is fine as it is.
    let _com = Com::init();
    // SAFETY: the context is opened and closed here; the buffer and name outlive the scan.
    unsafe {
        let ctx = match AmsiInitialize(w!("Rustle")) {
            Ok(ctx) => ctx,
            Err(e) => return Verdict::NotScanned(format!("AMSI not available ({e})")),
        };
        let result = AmsiScanBuffer(ctx, bytes.as_ptr().cast(), len, &content_name, None);
        AmsiUninitialize(ctx);
        match result {
            Ok(r) if r.0 >= AMSI_RESULT_DETECTED.0 => Verdict::Flagged { by: "Windows Security" },
            Ok(r) if (AMSI_RESULT_BLOCKED_BY_ADMIN_START.0..=AMSI_RESULT_BLOCKED_BY_ADMIN_END.0).contains(&r.0) => {
                Verdict::Flagged { by: "Your administrator's policy" }
            }
            Ok(_) => Verdict::Clean,
            Err(e) => Verdict::NotScanned(format!("the scanner gave an error ({e})")),
        }
    }
}

/// COM for this thread, for as long as it lives; undone only if this set it up.
#[cfg(windows)]
struct Com(bool);

#[cfg(windows)]
impl Com {
    fn init() -> Com {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        // SAFETY: balanced by CoUninitialize in drop when it succeeded.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

#[cfg(windows)]
impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful CoInitializeEx on this thread.
            unsafe { windows::Win32::System::Com::CoUninitialize() };
        }
    }
}

#[cfg(not(windows))]
fn platform_scan(_bytes: &[u8], _name: &str) -> Verdict {
    Verdict::NotScanned("the virus check needs Windows".into())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The EICAR test file, as an attachment would carry it.
    pub fn eicar() -> Vec<u8> {
        eicar_bytes()
    }

    #[test]
    fn the_test_virus_is_flagged() {
        assert!(scan(&eicar(), "eicar.com").is_flagged());
        let mut with_newline = eicar();
        with_newline.extend_from_slice(b"\r\n");
        assert!(scan(&with_newline, "eicar.txt").is_flagged(), "a line end after it is fine");
    }

    /// Review finding: a newsletter that quotes the test string is not a virus.
    #[test]
    fn a_file_that_only_quotes_the_test_virus_is_not_flagged_by_rustle() {
        let mut quoted = b"To test your scanner, save this line: ".to_vec();
        quoted.extend_from_slice(&eicar());
        assert!(!is_eicar(&quoted, &eicar()));
        let mut long = eicar();
        long.extend_from_slice(&[b' '; 200]);
        assert!(!is_eicar(&long, &eicar()));
    }

    #[test]
    fn a_normal_file_is_not_flagged() {
        let v = scan(&crate::pdf::tests::sample_pdf(), "plan.pdf");
        assert!(!v.is_flagged(), "{v:?}");
        if cfg!(not(windows)) {
            assert!(matches!(v, Verdict::NotScanned(_)));
        }
    }

    /// Review finding: "Save as .eml" wrote a mail with a flagged attachment to disk.
    #[test]
    fn a_whole_mail_with_a_flagged_attachment_is_refused() {
        let mut raw = b"From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: application/pdf; name=\"x.pdf\"\r\nContent-Disposition: attachment; filename=\"x.pdf\"\r\n\r\n".to_vec();
        let clean = [raw.clone(), b"%PDF-1.4\r\n--b--\r\n".to_vec()].concat();
        assert!(refuse_if_any_attachment_flagged(&clean).is_ok());
        raw.extend(eicar());
        raw.extend_from_slice(b"\r\n--b--\r\n");
        assert_eq!(refuse_if_any_attachment_flagged(&raw).unwrap_err().name, "x.pdf");
    }

    /// Review finding: an inline "picture" or a file inside a forwarded mail was
    /// not checked before Save as .eml.
    #[test]
    fn hidden_parts_of_a_whole_mail_are_checked_too() {
        let b64 = |b: &[u8]| {
            const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for c in b.chunks(3) {
                let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
                for i in 0..4 {
                    out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
                }
            }
            out
        };
        let virus = b64(&eicar());
        let inline = format!(
            "From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/html\r\n\r\n<img src=cid:p>\r\n--b\r\nContent-Type: image/png\r\nContent-ID: <p>\r\nContent-Disposition: inline\r\nContent-Transfer-Encoding: base64\r\n\r\n{virus}\r\n--b--\r\n"
        );
        assert!(refuse_if_any_attachment_flagged(inline.as_bytes()).is_err(), "inline picture");

        let inner = format!(
            "From: c@d.e\r\nSubject: y\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"i\"\r\n\r\n--i\r\nContent-Type: text/plain\r\n\r\nsee file\r\n--i\r\nContent-Type: application/octet-stream; name=\"tool.exe\"\r\nContent-Disposition: attachment; filename=\"tool.exe\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{virus}\r\n--i--\r\n"
        );
        let outer = format!(
            "From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"o\"\r\n\r\n--o\r\nContent-Type: text/plain\r\n\r\nfwd\r\n--o\r\nContent-Type: message/rfc822; name=\"fwd.eml\"\r\nContent-Disposition: attachment; filename=\"fwd.eml\"\r\n\r\n{inner}\r\n--o--\r\n"
        );
        assert_eq!(
            refuse_if_any_attachment_flagged(outer.as_bytes()).unwrap_err().name,
            "tool.exe",
            "file in a forwarded mail"
        );
    }

    /// Review finding: a text attachment (a script) was not checked before Save as .eml.
    #[test]
    fn text_attachments_of_a_whole_mail_are_checked() {
        let mut raw = b"From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nhi\r\n--b\r\nContent-Type: text/plain; name=\"run.vbs\"\r\nContent-Disposition: attachment; filename=\"run.vbs\"\r\n\r\n".to_vec();
        raw.extend(eicar());
        raw.extend_from_slice(b"\r\n--b--\r\n");
        assert_eq!(refuse_if_any_attachment_flagged(&raw).unwrap_err().name, "run.vbs");
    }

    /// Review finding: a forwarded mail saved from its chip was not checked inside.
    #[test]
    fn an_attached_mail_is_checked_inside_before_it_is_saved() {
        let mut inner = b"From: c@d.e\r\nSubject: y\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"i\"\r\n\r\n--i\r\nContent-Type: text/plain\r\n\r\nsee file\r\n--i\r\nContent-Type: application/octet-stream; name=\"tool.exe\"\r\nContent-Disposition: attachment; filename=\"tool.exe\"\r\n\r\n".to_vec();
        inner.extend(eicar());
        inner.extend_from_slice(b"\r\n--i--\r\n");
        assert_eq!(refuse_attachment(&inner, "fwd.eml").unwrap_err().name, "tool.exe");
        assert_eq!(refuse_attachment(&inner, "attachment").unwrap_err().name, "tool.exe", "found by its header too");
        assert!(refuse_attachment(b"%PDF-1.4 hello", "a.pdf").is_ok());
        assert!(!looks_like_a_mail(b"%PDF-1.4\n", "a.pdf"));
        assert!(!looks_like_a_mail(b"INFO: started\n", "server.log"), "a log is not a mail");
        assert!(looks_like_a_mail(b"Received: from x\r\n", "attachment"));
    }

    #[test]
    fn a_scan_in_time_gives_the_bytes_back() {
        let no = std::sync::atomic::AtomicBool::new(false);
        let (bytes, verdict) = scan_in_time(eicar(), "x.pdf".into(), TIME_LIMIT, &no).unwrap();
        assert_eq!(bytes, eicar());
        assert!(verdict.is_flagged());
    }

    #[test]
    fn the_refusal_names_the_file_and_who_flagged_it() {
        let e = refuse_if_flagged(&eicar(), "invoice\u{202E}fdp.exe").unwrap_err();
        let text = e.to_string();
        assert!(text.ends_with(" says \"invoicefdp.exe\" is dangerous. Rustle did not save or open it."), "{text}");
        assert!(refuse_if_flagged(b"hello", "a.txt").is_ok());
    }
}
