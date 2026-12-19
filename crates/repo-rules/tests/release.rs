//! Exercise the documented version bump and check the files passed on to GitHub Releases.

use std::fs;
use std::path::Path;
use std::process::Command;

const GUIDE: &str = include_str!("../../../docs/releasing.md");
const RELEASE: &str = include_str!("../../../.github/workflows/release.yml");
const CI: &str = include_str!("../../../.github/workflows/ci.yml");
const LICENSES: [&str; 3] = ["Rustle-LICENSE.txt", "AtkinsonHyperlegible-LICENSE.txt", "OpenDyslexic-LICENSE.txt"];

fn cargo(dir: &Path, args: &str, success: bool) {
    let output = Command::new(env!("CARGO"))
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env("CARGO_NET_OFFLINE", "true")
        .args(args.split_ascii_whitespace())
        .output()
        .expect("run Cargo in a temporary project");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.success(), success, "cargo {args}: {stderr}");
    if !success {
        assert!(stderr.contains("--locked"), "{stderr}");
    }
}

#[test]
fn the_release_guide_repairs_a_stale_lock_before_the_locked_build() {
    let guide = GUIDE.split("## The release key").next().unwrap();
    let update = "update --workspace";
    let test = "test --locked --workspace";
    let refresh = guide.find(&format!("cargo {update}")).unwrap();
    let check = guide.find(&format!("cargo {test}")).unwrap();
    assert!(refresh < check && guide[refresh..check].contains("Cargo.lock"));
    let commit = guide[check..].lines().find(|line| line.contains("Commit")).unwrap();
    assert!(commit.contains("Cargo.toml") && commit.contains("Cargo.lock"));
    assert!(guide[check..].contains("cargo build --locked --release -p rustle-app"));

    // Rehearse the instructions in an isolated workspace with no registry dependencies.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let app = root.join("app");
    fs::create_dir(&app).unwrap();
    fs::write(app.join("lib.rs"), "").unwrap();
    fs::write(
        app.join("Cargo.toml"),
        r#"[package]
name = "rustle-app"
version.workspace = true
edition = "2024"
[lib]
path = "lib.rs"
doctest = false
"#,
    )
    .unwrap();
    let version = |v: &str| {
        let manifest =
            format!("[workspace]\nmembers = ['app']\nresolver = '3'\n[workspace.package]\nversion = '{v}'\n");
        fs::write(root.join("Cargo.toml"), manifest).unwrap();
    };
    version("0.2.0");
    cargo(root, "generate-lockfile", true);
    version("0.3.0");
    cargo(root, test, false);
    cargo(root, update, true);
    let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap();
    assert!(lock.contains("version = \"0.3.0\""));
    cargo(root, test, true);
    cargo(root, "build --locked --release -p rustle-app", true);
    assert_eq!(fs::read_to_string(root.join("Cargo.lock")).unwrap(), lock);
}

/// Read an indented workflow block, stopping before the next sibling.
fn block<'a>(yaml: &'a str, marker: &str) -> Vec<&'a str> {
    let mut lines = yaml.lines();
    let line = lines.find(|line| line.trim() == marker).unwrap_or_else(|| panic!("missing {marker}"));
    let indent = line.len() - line.trim_start().len();
    lines.take_while(|line| line.len() - line.trim_start().len() > indent).map(str::trim).collect()
}

#[test]
fn all_three_licenses_reach_the_test_archive_and_the_release_command() {
    let archive = block(CI, "path: |");
    let upload = block(RELEASE, "path: |");
    let publish = block(RELEASE, "- name: Publish");
    let args = publish.join(" ").replace("\\ ", "");
    let (_, command) = args.split_once("gh release create ").unwrap();
    for file in LICENSES {
        let test_file = format!("target/release/{file}");
        assert!(archive.contains(&test_file.as_str()), "Windows archive lacks {file}");
        assert!(upload.contains(&file), "release artifact lacks {file}");
        assert!(command.split_ascii_whitespace().any(|arg| arg == file), "release command lacks {file}");
        assert!(GUIDE.contains(file), "undocumented download {file}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_release_packaging_step_copies_complete_license_texts_and_rejects_empty_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::create_dir_all(root.join("target/release")).unwrap();
    fs::create_dir_all(root.join("assets/fonts")).unwrap();
    fs::write(root.join("target/release/rustle.exe"), b"fixture").unwrap();
    let sources = ["LICENSE", "assets/fonts/AtkinsonHyperlegible-LICENSE.txt", "assets/fonts/OpenDyslexic-LICENSE.txt"];
    for source in sources {
        fs::copy(repo.join(source), root.join(source)).unwrap();
    }
    // Only the build job's staging commands run. The signer and publisher are separate jobs.
    let step = block(RELEASE, "- name: Checksum");
    let start = step.iter().position(|line| *line == "run: |").unwrap() + 1;
    let script = step[start..].join("\n");
    let package = || {
        Command::new("bash")
            .current_dir(root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["-e", "-c", &script])
            .output()
            .unwrap()
    };
    let output = package();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    for (source, dest) in sources.into_iter().zip(LICENSES) {
        let bytes = fs::read(root.join(dest)).unwrap();
        assert!(!bytes.is_empty());
        assert_eq!(bytes, fs::read(repo.join(source)).unwrap());
    }
    fs::write(root.join(sources[1]), "").unwrap();
    assert!(!package().status.success());
}
