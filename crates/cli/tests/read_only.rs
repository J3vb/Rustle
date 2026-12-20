//! CLI commands that must leave the user's profile untouched.

use std::process::Command;

fn check_read_only(command: &str, expected: &str) {
    let home = tempfile::tempdir().expect("create a temporary Rustle profile");
    let output = Command::new(env!("CARGO_BIN_EXE_rustle-cli"))
        .arg(command)
        .env("RUSTLE_HOME", home.path())
        .output()
        .expect("run rustle-cli");
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains(expected), "{output:?}");
    let mut files = home.path().read_dir().expect("read the temporary Rustle profile");
    assert!(files.next().is_none(), "{command} wrote to RUSTLE_HOME");
}

#[test]
fn paths_does_not_create_logs() {
    check_read_only("paths", "rustle.db");
}

#[test]
fn demo_does_not_create_logs() {
    check_read_only("demo", "in-memory demo synced");
}
