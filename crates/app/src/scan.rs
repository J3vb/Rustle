//! Virus check for attachments before Rustle previews, saves or opens them. On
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

/// Check `bytes` (the attachment called `name`) for viruses.
pub fn scan(bytes: &[u8], name: &str) -> Verdict {
    let eicar = eicar_bytes();
    let verdict = match platform_scan(bytes, name) {
        Verdict::Flagged { by } => Verdict::Flagged { by },
        other if bytes.windows(eicar.len()).any(|w| w == eicar.as_slice()) => {
            info!(scanner = ?other, "EICAR test file found by Rustle itself");
            Verdict::Flagged { by: "The virus check" }
        }
        other => other,
    };
    match &verdict {
        Verdict::Flagged { by } => warn!(by, bytes = bytes.len(), "attachment flagged as dangerous"),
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

#[cfg(windows)]
fn platform_scan(bytes: &[u8], name: &str) -> Verdict {
    use windows::Win32::System::Antimalware::{
        AMSI_RESULT_BLOCKED_BY_ADMIN_END, AMSI_RESULT_BLOCKED_BY_ADMIN_START, AMSI_RESULT_DETECTED, AmsiInitialize,
        AmsiScanBuffer, AmsiUninitialize,
    };
    use windows::core::{HSTRING, w};

    let Ok(len) = u32::try_from(bytes.len()) else { return Verdict::NotScanned("too big for the scanner".into()) };
    let content_name = HSTRING::from(crate::attachments::safe_file_name(name));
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
        let mut inside = b"%PDF-1.4\n".to_vec();
        inside.extend_from_slice(&eicar());
        assert!(scan(&inside, "invoice.pdf").is_flagged(), "also inside a bigger file");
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
    fn the_refusal_names_the_file_and_who_flagged_it() {
        let e = refuse_if_flagged(&eicar(), "invoice\u{202E}fdp.exe").unwrap_err();
        let text = e.to_string();
        assert!(text.ends_with(" says \"invoicefdp.exe\" is dangerous. Rustle did not save or open it."), "{text}");
        assert!(refuse_if_flagged(b"hello", "a.txt").is_ok());
    }
}
