//! What Windows asks Rustle to open: a `mailto:` link or an `.eml` file on the command line.
//!
//! A second start cannot hand anything to the running copy but a signal, so the request
//! is put in a small file in Rustle's own folder first. The copy that runs reads it when
//! its window is there, so it also waits while Rustle is locked.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tracing::{info, warn};

/// Longer than any real link or path.
const MAX_BYTES: u64 = 32 * 1024;
/// A request nobody picked up in this time is forgotten.
const MAX_AGE: Duration = Duration::from_secs(10 * 60);
const EXTENSION: &str = "open";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRequest {
    /// The whole `mailto:` link.
    Link(String),
    File(PathBuf),
}

impl OpenRequest {
    pub fn from_text(text: &str) -> Option<Self> {
        if text.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("mailto:")) {
            return Some(Self::Link(text.to_string()));
        }
        if text.starts_with('-') {
            return None;
        }
        // Linux file managers may pass `file:///home/me/a%20b.eml` instead of a path.
        let path = if text.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")) {
            url::Url::parse(text).ok()?.to_file_path().ok()?
        } else {
            PathBuf::from(text)
        };
        let eml = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("eml"));
        eml.then_some(Self::File(path))
    }

    fn text(&self) -> Option<&str> {
        match self {
            Self::Link(link) => Some(link),
            Self::File(path) => path.to_str(),
        }
    }
}

/// The request on the command line, if any. A file is made absolute, because the running
/// copy has another current folder.
pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Option<OpenRequest> {
    let text = args.into_iter().nth(1)?.into_string().ok()?;
    match OpenRequest::from_text(&text)? {
        OpenRequest::File(path) => std::path::absolute(path).ok().map(OpenRequest::File),
        link => Some(link),
    }
}

/// Put the request where the running copy looks.
pub fn leave(dir: &Path, request: &OpenRequest) -> std::io::Result<()> {
    let text = request.text().ok_or_else(|| std::io::Error::other("the path is not plain text"))?;
    if text.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::other("the request is too long"));
    }
    std::fs::create_dir_all(dir)?;
    let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let name = format!("{at:032}-{}", std::process::id());
    let part = dir.join(format!("{name}.part"));
    std::fs::write(&part, text)?;
    // Renamed when whole, so the other copy never reads half a request.
    std::fs::rename(part, dir.join(format!("{name}.{EXTENSION}")))
}

/// Read and remove the waiting requests, oldest first.
pub fn take(dir: &Path) -> Vec<OpenRequest> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
        .collect();
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let fresh = std::fs::metadata(&file)
            .and_then(|m| m.modified())
            .is_ok_and(|at| at.elapsed().unwrap_or_default() < MAX_AGE);
        let mut text = String::new();
        let read = std::fs::File::open(&file).and_then(|f| f.take(MAX_BYTES).read_to_string(&mut text));
        if let Err(e) = std::fs::remove_file(&file) {
            warn!(kind = ?e.kind(), "could not remove an open request");
            continue;
        }
        if fresh && read.is_ok() {
            out.extend(OpenRequest::from_text(&text));
        }
    }
    if !out.is_empty() {
        info!(count = out.len(), "asked to open a mail link or file");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(second: &str) -> Vec<OsString> {
        vec!["rustle".into(), second.into()]
    }

    #[test]
    fn links_and_mail_files_are_requests_and_flags_are_not() {
        assert_eq!(
            from_args(args("MAILTO:a@b.example?subject=Hi")),
            Some(OpenRequest::Link("MAILTO:a@b.example?subject=Hi".into()))
        );
        assert!(matches!(from_args(args("saved.EML")), Some(OpenRequest::File(p)) if p.is_absolute()));
        for other in ["--demo", "--background", "notes.txt", "https://example.org/x"] {
            assert_eq!(from_args(args(other)), None, "{other}");
        }
    }

    #[cfg(not(windows))]
    #[test]
    fn a_file_address_from_a_file_manager_is_the_file() {
        assert_eq!(
            from_args(args("file:///home/me/a%20b%C3%A9.eml")),
            Some(OpenRequest::File("/home/me/a bé.eml".into()))
        );
        assert_eq!(from_args(args("file:///home/me/notes.txt")), None);
    }

    #[test]
    fn a_left_request_is_taken_once() {
        let dir = tempfile::tempdir().unwrap();
        let link = OpenRequest::Link("mailto:a@b.example".into());
        leave(dir.path(), &link).unwrap();
        assert_eq!(take(dir.path()), vec![link]);
        assert!(take(dir.path()).is_empty());
    }
}
