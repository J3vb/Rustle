//! Exercise the documented version bump and check the files passed on to GitHub Releases.

use std::fs;
use std::path::Path;
use std::process::Command;

const GUIDE: &str = include_str!("../../../docs/releasing.md");
const RELEASE: &str = include_str!("../../../.github/workflows/release.yml");
#[cfg(target_os = "linux")]
const ANDROID: &str = include_str!("../../../.github/workflows/android.yml");
#[cfg(target_os = "linux")]
const REHEARSAL: &str = include_str!("../../../scripts/android-sign-rehearsal.sh");
const RELEASE_CHECK: &str = include_str!("../../../scripts/android-release-check.sh");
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

/// A second emulator that adb still saw once stopped the check halfway.
#[test]
fn the_release_check_talks_to_its_own_emulator() {
    assert!(RELEASE_CHECK.contains("export ANDROID_SERIAL=\"emulator-$port\""));
    assert!(RELEASE_CHECK.contains("-port \"$port\""));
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

/// The lines of one job of the release workflow.
#[cfg(target_os = "linux")]
fn job<'a>(name: &str) -> Vec<&'a str> {
    block(RELEASE, &format!("{name}:"))
}

/// The shell script of the step called `name`.
#[cfg(target_os = "linux")]
fn script(job: &[&str], name: &str) -> String {
    let start = job.iter().position(|line| *line == format!("- name: {name}")).unwrap_or_else(|| panic!("{name}"));
    let step: Vec<&str> = job[start + 1..].iter().copied().take_while(|line| !line.starts_with("- ")).collect();
    let run = step.iter().position(|line| *line == "run: |").unwrap_or_else(|| panic!("{name} has no script"));
    step[run + 1..].join("\n")
}

#[cfg(target_os = "linux")]
fn bash(dir: &Path, script: &str, env: &[(&str, &str)]) -> bool {
    Command::new("bash")
        .current_dir(dir)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .envs(env.iter().copied())
        .args(["-e", "-c", script])
        .output()
        .expect("run bash")
        .status
        .success()
}

/// Review finding B10: a job of the same run could swap the signer that runs next to the
/// release key, or the exe that gets signed. Their hashes travel as job outputs instead.
#[cfg(target_os = "linux")]
#[test]
fn the_sign_job_checks_what_it_runs_and_signs_before_the_key_is_there() {
    for maker in ["build", "signer"] {
        let lines = job(maker);
        assert!(lines.contains(&"sha256: ${{ steps.checksum.outputs.sha256 }}"), "{maker} passes no hash on");
        assert!(lines.contains(&"id: checksum"), "{maker}");
    }
    let sign = job("sign");
    let check = sign.iter().position(|l| l.contains("are the files their jobs built")).expect("the check");
    let key = sign.iter().position(|l| l.contains("secrets.RUSTLE_UPDATE_KEY")).expect("the key");
    assert!(check < key, "the files are checked before the step that gets the key");
    assert!(sign.contains(&"SIGNER_SHA256: ${{ needs.signer.outputs.sha256 }}"));
    assert!(sign.contains(&"EXE_SHA256: ${{ needs.build.outputs.sha256 }}"));
    assert!(job("publish").contains(&"EXE_SHA256: ${{ needs.build.outputs.sha256 }}"));

    // Rehearse the check itself.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("rustle-release-sign"), b"signer").unwrap();
    fs::write(root.join("rustle.exe"), b"exe").unwrap();
    let hash = |file: &str| {
        let out = Command::new("sha256sum").current_dir(root).arg(file).output().unwrap();
        String::from_utf8(out.stdout).unwrap().split(' ').next().unwrap().to_string()
    };
    let (signer, exe) = (hash("rustle-release-sign"), hash("rustle.exe"));
    let check = script(&sign, "The signer and rustle.exe are the files their jobs built");
    assert!(bash(root, &check, &[("SIGNER_SHA256", &signer), ("EXE_SHA256", &exe)]));
    assert!(!bash(root, &check, &[("SIGNER_SHA256", ""), ("EXE_SHA256", &exe)]), "a missing hash stops it");
    fs::write(root.join("rustle-release-sign"), b"another program").unwrap();
    assert!(!bash(root, &check, &[("SIGNER_SHA256", &signer), ("EXE_SHA256", &exe)]), "a swapped signer");
    fs::write(root.join("rustle-release-sign"), b"signer").unwrap();
    fs::write(root.join("rustle.exe"), b"another exe").unwrap();
    assert!(!bash(root, &check, &[("SIGNER_SHA256", &signer), ("EXE_SHA256", &exe)]), "a swapped exe");
}

/// Review finding B10: a tag on a commit that never reached main was built, signed and
/// offered to every user.
#[cfg(target_os = "linux")]
#[test]
fn a_tag_on_a_commit_outside_main_is_not_released() {
    let build = job("build");
    let android = job("android");
    for (lines, tests) in [(&build, "cargo test"), (&android, "./gradlew")] {
        assert!(lines.contains(&"fetch-depth: 0"), "the check needs the history of main");
        let check = lines.iter().position(|l| l.contains("must point at a commit on main")).expect("the check");
        let compile = lines.iter().position(|l| l.contains(tests)).expect("the tests");
        assert!(check < compile, "nothing of the tagged commit runs before the check");
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let git = |args: &str| {
        let out = Command::new("git")
            .current_dir(root)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.org", "-c", "commit.gpgsign=false"])
            .args(args.split_ascii_whitespace())
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git("init -q -b main");
    git("commit -q --allow-empty -m first");
    git("commit -q --allow-empty -m second");
    let on_main = git("rev-parse HEAD~1");
    git("update-ref refs/remotes/origin/main HEAD");
    git("checkout -q -b side");
    git("commit -q --allow-empty -m elsewhere");
    let outside = git("rev-parse HEAD");

    for lines in [&build, &android] {
        let check = script(lines, "The tag must point at a commit on main");
        assert!(bash(root, &check, &[("GITHUB_SHA", &on_main), ("GITHUB_REF_NAME", "v9.9.9")]));
        assert!(!bash(root, &check, &[("GITHUB_SHA", &outside), ("GITHUB_REF_NAME", "v9.9.9")]));
    }
}

#[cfg(target_os = "linux")]
fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("the repository")
}

/// Without the fingerprint a release is Windows only. With a wrong one it must stop, not
/// quietly leave the APK out.
#[cfg(target_os = "linux")]
#[test]
fn the_apk_joins_a_release_once_its_fingerprint_is_in_the_repository() {
    let gate = script(&job("android"), "Is the phone app part of this release");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("android")).unwrap();
    let output = root.join("output");
    let run = |content: Option<&str>| {
        let _ = fs::remove_file(root.join("android/release-cert.sha256"));
        if let Some(content) = content {
            fs::write(root.join("android/release-cert.sha256"), content).unwrap();
        }
        fs::write(&output, "").unwrap();
        let ok = bash(root, &gate, &[("GITHUB_OUTPUT", output.to_str().unwrap())]);
        (ok, fs::read_to_string(&output).unwrap())
    };
    let good = "0123456789abcdef".repeat(4);
    assert_eq!(run(None), (true, String::new()));
    assert_eq!(run(Some(&format!("{good}\r\n"))), (true, format!("sha256={good}\n")));
    assert_eq!(run(Some("")), (false, String::new()));
    assert_eq!(run(Some("not a fingerprint")), (false, String::new()));
}

#[cfg(target_os = "linux")]
#[test]
fn the_apk_is_checked_before_its_key_is_there_and_nothing_else_runs_next_to_it() {
    let sign = job("sign-android");
    let check = sign.iter().position(|l| l.contains("is the file its job built")).expect("the check");
    let key = sign.iter().position(|l| l.contains("secrets.RUSTLE_ANDROID_KEY")).expect("the key");
    assert!(check < key, "the APK is checked before the step that gets the key");
    assert!(sign.contains(&"environment: release"));
    assert!(sign.iter().all(|l| !l.contains("actions/checkout") && !l.contains("gradlew") && !l.contains("cache")));
    assert!(sign.contains(&"APK_SHA256: ${{ needs.android.outputs.sha256 }}"));
    assert!(job("publish").contains(&"APK_SHA256: ${{ needs.sign-android.outputs.sha256 }}"));
    // The key is in no other job, and CI signs with a key of its own.
    assert_eq!(RELEASE.matches("secrets.RUSTLE_ANDROID_KEY }}").count(), 1);
    assert!(!ANDROID.contains("secrets."));
    assert!(ANDROID.contains("android-sign-rehearsal.sh"));
    assert!(REHEARSAL.contains("select(.name == \"Sign the APK\")"));
}

/// A new key would lock everyone out of updates, so the script never replaces one.
#[cfg(target_os = "linux")]
#[test]
fn the_key_script_makes_a_key_that_opens_and_never_a_second_one() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key");
    let script = repo_root().join("scripts/android-key.sh");
    let run = || {
        Command::new("bash").arg(&script).arg(&key).env("RUSTLE_KEY_ONLY", "1").output().expect("run the key script")
    };
    let first = run();
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let read = |name: &str| fs::read_to_string(key.join(name)).unwrap().trim().to_string();
    let (password, fingerprint) = (read("password.txt"), read("fingerprint.txt"));
    let shown = String::from_utf8(first.stdout).unwrap();
    assert!(shown.trim_end().ends_with(&fingerprint));
    assert!(!shown.contains(&password), "the password is not printed");
    let opens = Command::new("bash")
        .args([
            "-c",
            "openssl pkcs12 -in \"$1\" -passin env:PW -nokeys -clcerts | openssl x509 -outform DER | sha256sum",
        ])
        .arg("bash")
        .arg(key.join("rustle-android.p12"))
        .env("PW", &password)
        .output()
        .unwrap();
    assert!(String::from_utf8(opens.stdout).unwrap().starts_with(&fingerprint));

    assert!(!run().status.success());
    assert_eq!(read("password.txt"), password, "the first key is untouched");
}

/// Git on Windows turned the line ends of the key script around, and Bash stopped at line 9.
#[cfg(target_os = "linux")]
#[test]
fn scripts_keep_their_line_ends_on_windows() {
    let out = Command::new("git")
        .current_dir(repo_root())
        .args(["check-attr", "eol", "scripts/android-key.sh", "scripts/android-native.sh", "android/gradlew"])
        .output()
        .unwrap();
    let attributes = String::from_utf8(out.stdout).unwrap();
    assert_eq!(attributes.lines().filter(|line| line.ends_with("eol: lf")).count(), 3, "{attributes}");
}

/// Gradle runs before anything else in the Android build, so both the small jar in the
/// repository and the Gradle it downloads are pinned.
#[cfg(target_os = "linux")]
#[test]
fn the_gradle_wrapper_is_the_official_one() {
    // From https://services.gradle.org/versions/current: wrapperChecksum of the version in use.
    const JAR: &str = "621008afc4f5d59357fcf06ffa644dd5aade5e091bdc363742710445f73cdaf8";
    let wrapper = repo_root().join("android/gradle/wrapper");
    let sum = Command::new("sha256sum").arg(wrapper.join("gradle-wrapper.jar")).output().unwrap();
    assert!(String::from_utf8(sum.stdout).unwrap().starts_with(JAR), "not the wrapper of the pinned Gradle");
    let properties = fs::read_to_string(wrapper.join("gradle-wrapper.properties")).unwrap();
    assert!(properties.contains("distributionUrl=https\\://services.gradle.org/distributions/"));
    assert!(properties.lines().any(|l| l.strip_prefix("distributionSha256Sum=").is_some_and(|sum| sum.len() == 64)));
}

/// Mail and passwords must not end up in a Google backup.
#[test]
fn the_phone_app_is_left_out_of_backups() {
    const MANIFEST: &str = include_str!("../../../android/app/src/main/AndroidManifest.xml");
    assert!(MANIFEST.contains("android:allowBackup=\"false\""));
    assert!(MANIFEST.contains("android:dataExtractionRules=\"@xml/data_extraction_rules\""));
}
