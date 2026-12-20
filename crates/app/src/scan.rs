//! Virus check for attachments before Rustle previews a PDF or a picture, saves
//! or opens an attachment, saves a whole mail or forwards its attachments. On
//! Windows it asks the installed virus scanner (Windows Security or another one
//! that plugs into AMSI). The EICAR test file is always caught, so the warning
//! can be tried on any PC without real malware.
//!
//! Known limit: when no scanner is registered with AMSI, Windows answers "clean"
//! rather than an error, so Rustle cannot tell "checked and clean" from "nobody
//! looked". Windows Security is on by default, so this only matters on PCs where
//! it was turned off without another scanner taking its place.

#![cfg_attr(windows, expect(unsafe_code, reason = "AMSI and COM calls; each block says why it is safe"))]

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use tracing::{info, warn};

/// What the virus check said about an attachment.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    /// The scanner looked and found nothing.
    #[cfg_attr(not(windows), expect(dead_code, reason = "only a Windows scanner says clean"))]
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

/// A note for the screen when a file was not checked, because no virus scanner
/// answered on this Windows PC (none that works with AMSI, it is turned off, or
/// it gave an error). Such a file is still allowed, as in other mail programs;
/// the note says so. Empty when the file was checked.
pub fn not_checked_note(checked: bool) -> &'static str {
    if cfg!(windows) && !checked { " Not checked for viruses: no virus scanner answered." } else { "" }
}

/// The status line after a save. The path is left without a full stop after it,
/// so it can be copied as it is.
pub fn saved_status(path: &std::path::Path, checked: bool) -> String {
    if not_checked_note(checked).is_empty() {
        format!("Saved {}", path.display())
    } else {
        format!("Saved {} (not checked for viruses: no virus scanner answered)", path.display())
    }
}

/// Check, and turn a flagged result into an error that says what happened.
/// Ok(true) when a scanner looked, Ok(false) when none could.
pub fn refuse_if_flagged(bytes: &[u8], name: &str) -> Result<bool, Flagged> {
    match scan(bytes, name) {
        Verdict::Flagged { by } => Err(Flagged { name: crate::attachments::display_name(name), by }),
        Verdict::Clean => Ok(true),
        Verdict::NotScanned(_) => Ok(false),
    }
}

/// Check one attachment before it is saved or opened. When it is a mail itself
/// (an attached `.eml`), each file inside it is checked too, because a scanner
/// may not look inside a mail.
pub fn refuse_attachment(bytes: &[u8], name: &str) -> Result<bool, Flagged> {
    refuse_nested(bytes, name, 0)
}

/// How deep mails inside mails are unpacked.
const MAX_DEPTH: usize = 4;

fn refuse_nested(bytes: &[u8], name: &str, depth: usize) -> Result<bool, Flagged> {
    let verdict = refuse_if_flagged(bytes, name);
    if depth < MAX_DEPTH && is_a_mail(bytes, name) {
        return check_mail_parts(bytes, depth, verdict);
    }
    verdict
}

fn check_mail_parts(bytes: &[u8], depth: usize, verdict: Result<bool, Flagged>) -> Result<bool, Flagged> {
    // Windows may flag the whole message first. Prefer a more specific file
    // name if a part is flagged too, but always keep the original refusal.
    let mut parts_checked = true;
    for (inner, part) in rustle_protocol::mime::every_file_part(bytes) {
        parts_checked &= refuse_nested(&part, &inner, depth + 1)?;
    }
    verdict.map(|checked| checked && parts_checked)
}

/// A `.eml` name, or a header block that starts the file: only `Name: value`
/// lines (and their folded lines) up to the first empty line, with at least one
/// header every mail has. A PDF, zip or video never looks like that.
fn is_a_mail(bytes: &[u8], name: &str) -> bool {
    const KNOWN: &[&str] =
        &["from", "to", "subject", "date", "received", "return-path", "mime-version", "message-id", "content-type"];
    if crate::attachments::safe_file_name(name).to_ascii_lowercase().ends_with(".eml") {
        return true;
    }
    // Long Received and signature chains can take many kilobytes.
    let mut head = &bytes[..bytes.len().min(1_048_576)];
    head = head.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(head);
    while let [b' ' | b'\t' | b'\r' | b'\n', rest @ ..] = head {
        head = rest;
    }
    // A mailbox file starts with a "From sender date" line before the headers.
    if head.starts_with(b"From ") {
        let Some(end) = head.iter().position(|b| *b == b'\n') else { return false };
        head = &head[end + 1..];
    }
    let mut known = false;
    for (n, line) in head.split(|b| *b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() {
            return known && n > 0;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            if n == 0 {
                return false;
            }
            continue;
        }
        let Some(colon) = line.iter().position(|b| *b == b':') else { return false };
        let field = &line[..colon];
        if field.is_empty() || !field.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-') {
            return false;
        }
        known |= KNOWN.iter().any(|k| field.eq_ignore_ascii_case(k.as_bytes()));
    }
    false
}

/// [`refuse_attachment`] with a time limit; gives the bytes back when they may be
/// used, and whether a scanner looked at them.
#[cfg(test)]
pub fn attachment_in_time(bytes: Vec<u8>, name: String) -> anyhow::Result<(Vec<u8>, bool)> {
    attachment_in_time_cancelable(bytes, name, None)
}

/// [`refuse_attachment`] with a time limit, aborting early when `cancel` is set (e.g. on lock).
pub fn attachment_in_time_cancelable(
    bytes: Vec<u8>,
    name: String,
    cancel: Option<&AtomicBool>,
) -> anyhow::Result<(Vec<u8>, bool)> {
    let len = bytes.len();
    let (bytes, verdict) = in_time(
        move || {
            let verdict = refuse_attachment(&bytes, &name);
            (bytes, verdict)
        },
        limit_for(len),
        cancel,
    )
    .map_err(|e| anyhow::anyhow!("{e}. Rustle did not save or open it."))?;
    let checked = verdict?;
    Ok((bytes, checked))
}

/// [`refuse_if_any_attachment_flagged`] with a time limit, aborting early when `cancel` is set.
pub fn whole_mail_in_time_cancelable(raw: Vec<u8>, cancel: Option<&AtomicBool>) -> anyhow::Result<(Vec<u8>, bool)> {
    let len = raw.len();
    let (raw, verdict) = in_time(
        move || {
            let verdict = refuse_if_any_attachment_flagged(&raw);
            (raw, verdict)
        },
        limit_for(len),
        cancel,
    )
    .map_err(|e| anyhow::anyhow!("{e}. Rustle did not save the mail."))?;
    let checked = verdict?;
    Ok((raw, checked))
}

/// Why a forward's attachments may not go out.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    /// The scanner flagged one; the text says which and who.
    Flagged(String),
    /// The check did not finish; trying again may help.
    NotChecked(String),
}

/// Check a mail whose attachments go along with a forward. Ok(false) when no
/// scanner answered (allowed, as for a save).
pub fn forwarded_in_time(raw: Vec<u8>) -> Result<bool, Refusal> {
    let len = raw.len();
    let (_, verdict) = in_time(
        move || {
            let verdict = refuse_if_any_attachment_flagged(&raw);
            (raw, verdict)
        },
        limit_for(len),
        None,
    )
    .map_err(|e| {
        Refusal::NotChecked(format!(
            "The forwarded attachments could not be checked for viruses ({e}). Press Send to try again."
        ))
    })?;
    verdict.map_err(|f| {
        Refusal::Flagged(format!("{} says \"{}\" is dangerous. Rustle will not send it along.", f.by, f.name))
    })
}

/// Run blocking work (a save with its virus check) on a thread of its own, so a
/// slow scanner never holds one of the app's shared background threads. Tests
/// run it in place.
pub fn on_own_thread<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Option<T>> {
    let (tx, rx) = async_channel::bounded(1);
    if cfg!(test) {
        let _ = tx.try_send(job());
    } else {
        let span = tracing::Span::current();
        let _ = std::thread::Builder::new().name("attachment".into()).spawn(move || {
            let _span = span.entered();
            let _ = tx.try_send(job());
        });
    }
    async move { rx.recv().await.ok() }
}

/// Longest a virus check may take before Rustle gives up on the file.
pub const TIME_LIMIT: Duration = Duration::from_secs(60);

/// Time for checking `len` bytes, which may hold many parts each checked on
/// their own: [`TIME_LIMIT`] plus 2 seconds a megabyte, at most 10 minutes.
pub fn limit_for(len: usize) -> Duration {
    let extra = Duration::from_secs(2 * (len / 1_048_576) as u64);
    (TIME_LIMIT + extra).min(Duration::from_secs(600))
}

/// Check `bytes` on a thread of its own, within `limit`; gives them back with the
/// answer. It is not given up when the mail closes: the preview pool waits for
/// it, so no more than the pool's few checks (and copies of PDFs) run at once.
#[cfg(test)]
pub fn scan_in_time(bytes: Vec<u8>, name: String, limit: Duration) -> Result<(Vec<u8>, Verdict), &'static str> {
    scan_in_time_cancelable(bytes, name, limit, None)
}

/// Check `bytes` on a thread of its own, within `limit`, stopping early if `cancel` is raised.
pub fn scan_in_time_cancelable(
    bytes: Vec<u8>,
    name: String,
    limit: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, Verdict), &'static str> {
    in_time(
        move || {
            let verdict = scan(&bytes, &name);
            (bytes, verdict)
        },
        limit,
        cancel,
    )
}

/// Checks still running, some perhaps stuck in a scanner that hangs.
static RUNNING: AtomicUsize = AtomicUsize::new(0);
/// Past this many unanswered checks the scanner is taken to be stuck, and no new
/// thread is started for it.
const MAX_RUNNING: usize = 8;

/// Run a check on a thread of its own and wait at most `limit` (or until `cancel`
/// is set), so a scanner that hangs cannot hold up Rustle.
pub fn in_time<T: Send + 'static>(
    job: impl FnOnce() -> T + Send + 'static,
    limit: Duration,
    cancel: Option<&AtomicBool>,
) -> Result<T, &'static str> {
    if RUNNING.fetch_add(1, Ordering::SeqCst) >= MAX_RUNNING {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        warn!("the virus scanner is not answering");
        return Err("the virus scanner is not answering (restart Rustle if this stays)");
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let span = tracing::Span::current();
    /// Counts the check as done however it ends, a panic included.
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            RUNNING.fetch_sub(1, Ordering::SeqCst);
        }
    }
    // Made before the thread: if it cannot start, dropping the closure drops this.
    let done = Done;
    let started = std::thread::Builder::new().name("virus-check".into()).spawn(move || {
        let _done = done;
        let _span = span.entered();
        let _ = tx.send(job());
    });
    if started.is_err() {
        // The closure, and with it its `Done`, was dropped: the count is already back.
        return Err("the virus check could not start");
    }
    let deadline = Instant::now() + limit;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => return Ok(answer),
            Err(RecvTimeoutError::Disconnected) => return Err("the virus check stopped"),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("the preview was no longer needed");
        }
        if Instant::now() >= deadline {
            warn!("the virus check took too long");
            return Err("the virus check took too long");
        }
    }
}

/// Check every file part of a whole mail (attachments, inline pictures, files in
/// forwarded mails), and the mail as a whole, before the mail is written to disk.
pub fn refuse_if_any_attachment_flagged(raw: &[u8]) -> Result<bool, Flagged> {
    check_mail_parts(raw, 0, refuse_if_flagged(raw, "mail.eml"))
}

#[cfg(windows)]
fn platform_scan(bytes: &[u8], name: &str) -> Verdict {
    use windows::Win32::System::Antimalware::{
        AMSI_RESULT_BLOCKED_BY_ADMIN_END, AMSI_RESULT_BLOCKED_BY_ADMIN_START, AMSI_RESULT_DETECTED, AmsiInitialize,
        AmsiScanBuffer, AmsiUninitialize,
    };
    use windows::core::{HSTRING, w};

    if bytes.is_empty() {
        return Verdict::Clean;
    }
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

    fn b64(b: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        out
    }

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

    #[test]
    fn a_flagged_message_reports_its_flagged_file_but_stays_blocked_without_one() {
        let flagged = || Err(Flagged { name: "mail.eml".into(), by: "Test scanner" });
        let mail = |part: &[u8]| {
            let mut raw = b"Content-Type: application/octet-stream\r\n\
                Content-Disposition: attachment; filename=\"document.bin\"\r\n\r\n"
                .to_vec();
            raw.extend_from_slice(part);
            check_mail_parts(&raw, 0, flagged()).unwrap_err().name
        };
        assert_eq!(mail(b"ordinary content"), "mail.eml");
        assert_eq!(mail(&eicar()), "document.bin");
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
        assert_eq!(refuse_attachment(&inner, "attachment").unwrap_err().name, "tool.exe", "found by its parts too");
        assert!(refuse_attachment(b"%PDF-1.4 hello", "a.pdf").is_ok());
    }

    #[test]
    fn a_scan_in_time_gives_the_bytes_back() {
        let (bytes, verdict) = scan_in_time(eicar(), "x.pdf".into(), TIME_LIMIT).unwrap();
        assert_eq!(bytes, eicar());
        assert!(verdict.is_flagged());
    }

    /// Review finding: every attachment was unpacked as if it were a mail, which
    /// doubled the work for big files.
    #[test]
    fn only_mails_are_unpacked() {
        assert!(is_a_mail(b"anything", "Fwd.EML"));
        assert!(is_a_mail(b"Received: from x\r\n\tby y\r\nFrom: a@b.c\r\n\r\nhi", "attachment"));
        assert!(!is_a_mail(b"%PDF-1.4\n%\xe2\xe3\n1 0 obj", "a.pdf"));
        assert!(!is_a_mail(b"PK\x03\x04 zip data", "a.zip"));
        assert!(!is_a_mail(b"INFO: started\nWARN: slow\n\nrest", "server.log"), "no header every mail has");
        assert!(!is_a_mail(b"From: a@b.c\nno colon here\n\n", "note.txt"));
        assert!(is_a_mail(b"\xEF\xBB\xBF\r\n From: a@b.c\nSubject: x\n\nbody", "x"), "BOM and blank lines first");
        assert!(is_a_mail(b"data", "mail.eml."), "name as it is saved");
        assert!(is_a_mail(b"From a@b.c Mon Jan  1 00:00:00 2024\nFrom: a@b.c\nSubject: x\n\nbody", "archive"), "mbox");
        assert!(!not_checked_note(true).contains("Not checked"));
        assert_eq!(not_checked_note(false).is_empty(), cfg!(not(windows)));
        let path = std::path::Path::new("x.pdf");
        assert_eq!(saved_status(path, true), "Saved x.pdf");
        assert!(saved_status(path, false).starts_with("Saved x.pdf"));
    }

    /// Review finding: a mail sent as plain bytes inside a mail was not unpacked
    /// by Save as .eml, and a long header block hid a mail.
    #[test]
    fn mails_inside_mails_are_unpacked() {
        let inner = format!(
            "From: c@d.e\r\nSubject: y\r\nContent-Type: application/octet-stream; name=\"tool.exe\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            b64(&eicar())
        );
        let outer = format!(
            "From: a@b.c\r\nSubject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"o\"\r\n\r\n--o\r\nContent-Type: text/plain\r\n\r\nfwd\r\n--o\r\nContent-Type: application/octet-stream; name=\"fwd\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--o--\r\n",
            b64(inner.as_bytes())
        );
        assert!(refuse_if_any_attachment_flagged(outer.as_bytes()).is_err());

        let mut long = String::new();
        for i in 0..400 {
            long.push_str(&format!(
                "Received: from relay{i}.example.net by mx.example.net with ESMTPS id {i:0>40}\r\n"
            ));
        }
        long.push_str(&inner);
        assert!(long.len() > 16 * 1024);
        assert!(refuse_attachment(long.as_bytes(), "Re: invoice").is_err());
    }

    /// Review finding: a forwarded mail of one base64 part was not unpacked.
    #[test]
    fn a_one_part_attached_mail_is_unpacked() {
        let inner = format!(
            "From: c@d.e\r\nSubject: y\r\nMIME-Version: 1.0\r\nContent-Type: application/octet-stream; name=\"tool.exe\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            b64(&eicar())
        );
        assert!(refuse_attachment(inner.as_bytes(), "fwd.eml").is_err());
    }

    /// Review finding: a check that panicked was counted as running for ever.
    #[test]
    fn a_check_that_panics_is_counted_as_done() {
        let before = RUNNING.load(Ordering::SeqCst);
        for _ in 0..MAX_RUNNING + 2 {
            assert!(in_time(|| panic!("broken mail"), Duration::from_secs(5), None).is_err());
        }
        assert_eq!(in_time(|| 1, Duration::from_secs(5), None), Ok(1), "still checks after many panics");
        assert!(RUNNING.load(Ordering::SeqCst) <= before + 2, "other tests may run checks too");
    }

    /// Review finding: a big mail could run out of time with a fixed limit.
    #[test]
    fn big_files_get_more_time() {
        assert_eq!(limit_for(0), TIME_LIMIT);
        assert_eq!(limit_for(25 * 1_048_576), TIME_LIMIT + Duration::from_secs(50));
        assert_eq!(limit_for(usize::MAX), Duration::from_secs(600));
    }

    /// Review finding: a scanner that hangs held a background thread for ever.
    #[test]
    fn a_check_that_hangs_is_given_up() {
        let start = Instant::now();
        // Short sleeps: the stuck checks count against MAX_RUNNING for every test.
        let err = in_time(|| std::thread::sleep(Duration::from_secs(1)), Duration::from_millis(100), None).unwrap_err();
        assert_eq!(err, "the virus check took too long");
        assert!(start.elapsed() < Duration::from_millis(800));
        let cancel = AtomicBool::new(true);
        let err = in_time(|| std::thread::sleep(Duration::from_millis(400)), Duration::from_secs(5), Some(&cancel));
        assert_eq!(err.unwrap_err(), "the preview was no longer needed");
        assert_eq!(in_time(|| 7, Duration::from_secs(5), None), Ok(7));
    }

    #[test]
    fn a_clean_attachment_comes_back_after_its_check() {
        assert_eq!(attachment_in_time(b"hello".to_vec(), "a.txt".into()).unwrap().0, b"hello");
        assert!(attachment_in_time(eicar(), "a.txt".into()).unwrap_err().downcast_ref::<Flagged>().is_some());
    }

    #[test]
    fn the_refusal_names_the_file_and_who_flagged_it() {
        let e = refuse_if_flagged(&eicar(), "invoice\u{202E}fdp.exe").unwrap_err();
        let text = e.to_string();
        assert!(text.ends_with(" says \"invoicefdp.exe\" is dangerous. Rustle did not save or open it."), "{text}");
        assert!(refuse_if_flagged(b"hello", "a.txt").is_ok());
    }
}
