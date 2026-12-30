//! Every dependency version lives in the root `Cargo.toml` (`[workspace.dependencies]`), so one
//! version of each is used everywhere and a bump is one line.

#![expect(clippy::unwrap_used, reason = "test helpers: a panic is the failure message")]

use std::fs;
use std::path::{Path, PathBuf};

use toml::{Table, Value};

const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn crate_manifests() -> Vec<(String, Table)> {
    let mut out = Vec::new();
    for entry in fs::read_dir(root().join("crates")).unwrap() {
        let path = entry.unwrap().path().join("Cargo.toml");
        if path.is_file() {
            let name = path.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
            out.push((name, fs::read_to_string(&path).unwrap().parse().unwrap()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The dependency tables of one manifest: the plain ones and the ones under `[target.'cfg(..)']`.
fn tables(manifest: &Table) -> Vec<(String, &Table)> {
    let mut out = Vec::new();
    add_tables("", manifest, &mut out);
    if let Some(Value::Table(targets)) = manifest.get("target") {
        for (cfg, t) in targets {
            if let Value::Table(t) = t {
                add_tables(&format!("target.{cfg}."), t, &mut out);
            }
        }
    }
    out
}

fn add_tables<'a>(prefix: &str, t: &'a Table, out: &mut Vec<(String, &'a Table)>) {
    for kind in KINDS {
        if let Some(Value::Table(deps)) = t.get(kind) {
            out.push((format!("{prefix}{kind}"), deps));
        }
    }
}

fn uses_workspace(spec: &Value) -> bool {
    matches!(spec, Value::Table(t) if t.get("workspace") == Some(&Value::Boolean(true)))
}

fn misplaced(manifests: &[(String, Table)]) -> Vec<String> {
    let mut bad = Vec::new();
    for (name, manifest) in manifests {
        for (table, deps) in tables(manifest) {
            for (dep, spec) in deps {
                if !uses_workspace(spec) {
                    bad.push(format!("crates/{name}/Cargo.toml [{table}] {dep}"));
                }
            }
        }
    }
    bad
}

#[test]
fn every_crate_takes_its_dependency_versions_from_the_workspace() {
    let bad = misplaced(&crate_manifests());
    assert!(
        bad.is_empty(),
        "give these a line in [workspace.dependencies] of the root Cargo.toml and write \
         `name.workspace = true` (features may stay in the crate):\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_check_sees_versions_in_every_kind_of_table() {
    let manifest: Table = r#"
        [dependencies]
        good.workspace = true
        plain = "1"
        [dev-dependencies]
        inline = { version = "2", features = ["x"] }
        [target.'cfg(windows)'.build-dependencies]
        windows_only = "3"
        also_good = { workspace = true, features = ["y"] }
    "#
    .parse()
    .unwrap();
    assert_eq!(
        misplaced(&[("demo".into(), manifest)]),
        [
            "crates/demo/Cargo.toml [dependencies] plain",
            "crates/demo/Cargo.toml [dev-dependencies] inline",
            "crates/demo/Cargo.toml [target.cfg(windows).build-dependencies] windows_only",
        ]
    );
}

#[test]
fn every_crate_uses_workspace_lints() {
    let missing: Vec<String> = crate_manifests()
        .into_iter()
        .filter(|(_, manifest)| !matches!(manifest.get("lints"), Some(spec) if uses_workspace(spec)))
        .map(|(name, _)| format!("crates/{name}/Cargo.toml"))
        .collect();
    assert!(missing.is_empty(), "add `[lints]\\nworkspace = true` to:\n{}", missing.join("\n"));
}

/// Without these features GPUI builds on Linux but runs headless: no window at all.
#[test]
fn the_linux_app_can_open_a_window() {
    let manifest: Table = fs::read_to_string(root().join("Cargo.toml")).unwrap().parse().unwrap();
    let features = manifest["workspace"]["dependencies"]["gpui_platform"].get("features").and_then(Value::as_array);
    let has = |name: &str| features.is_some_and(|f| f.iter().any(|v| v.as_str() == Some(name)));
    assert!(has("x11") && has("wayland"), "gpui_platform needs the x11 and wayland features");
}
