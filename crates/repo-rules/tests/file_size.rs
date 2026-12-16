//! Rules for the repository itself that `cargo test` checks: no `.rs` file grows past the limit.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::fs;
use std::path::{Path, PathBuf};

const LIMIT: usize = 1000;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `crates/app/src/view.rs`, with `/` on every system.
fn name(root: &Path, path: &Path) -> String {
    let parts: Vec<String> =
        path.strip_prefix(root).unwrap().components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    parts.join("/")
}

fn allowed() -> Vec<(String, usize)> {
    include_str!("../oversized.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let (n, path) = l.split_once(' ').expect("a line looks like `9000 crates/app/src/view.rs`");
            (path.trim().to_string(), n.parse().expect("the line starts with a number"))
        })
        .collect()
}

#[test]
fn rust_files_stay_under_the_size_limit() {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    let names: Vec<String> = files.iter().map(|f| name(&root, f)).collect();
    let allowed = allowed();
    let mut problems = Vec::new();
    for (file, name) in files.iter().zip(&names) {
        let lines = fs::read_to_string(file).unwrap().lines().count();
        match allowed.iter().find(|(p, _)| p == name) {
            None if lines > LIMIT => problems.push(format!(
                "{name}: {lines} lines; the limit is {LIMIT}. Split it: see the File size part of docs/development.md."
            )),
            Some((_, max)) if lines > *max => {
                problems.push(format!("{name}: {lines} lines; it may not grow past {max}. Move code out instead."))
            }
            Some(_) if lines <= LIMIT => problems
                .push(format!("{name}: {lines} lines, under the limit now. Remove its line from oversized.txt.")),
            _ => {}
        }
    }
    for (path, _) in &allowed {
        if !names.contains(path) {
            problems.push(format!("{path} is in oversized.txt but does not exist. Remove its line."));
        }
    }
    assert!(problems.is_empty(), "\n{}\n", problems.join("\n"));
}

/// Every Rust file starts by saying what it is for, so a reader knows where to look.
#[test]
fn every_rust_file_says_what_it_is_for() {
    let root = root();
    let mut files = Vec::new();
    rust_files(&root.join("crates"), &mut files);
    let missing: Vec<String> = files
        .iter()
        .filter(|f| !fs::read_to_string(f).unwrap().trim_start().starts_with("//!"))
        .map(|f| name(&root, f))
        .collect();
    assert!(
        missing.is_empty(),
        "these files do not start with a `//!` line saying what they are for:\n{}",
        missing.join("\n")
    );
}
