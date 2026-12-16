//! Test report: log lines had two "message" keys because a field was named `message`,
//! which clashes with the log text itself. Use `message_id` instead.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::path::Path;

fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                rust_files(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_log_field_is_named_message() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    rust_files(&crates, &mut files);
    assert!(files.len() > 20, "found the source files");
    let macros = ["info!(", "debug!(", "warn!(", "error!(", "trace!(", "info_span!(", "debug_span!("];
    let mut bad = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        for (n, line) in text.lines().enumerate() {
            if macros.iter().any(|m| line.contains(m))
                && (line.contains("(message = ") || line.contains(", message = ") || line.contains(" message = %"))
            {
                bad.push(format!("{}:{}", file.display(), n + 1));
            }
        }
    }
    assert!(bad.is_empty(), "rename these fields to message_id: {bad:?}");
}
