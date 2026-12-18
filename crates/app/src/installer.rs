//! Installing a downloaded update: re-verify its release signature on an open read-only
//! handle, swap the running exe for the new one, release the single-instance lock, and
//! start the new copy. The caller quits right after.

use std::io::Read;
use std::path::Path;

use anyhow::Context;
use rustle_engine::update::{SIGNING_KEY, check_signature, sig_path_for};
use tracing::info;

/// Open `new_exe` (blocking writers on Windows while held), read and verify it against its
/// sidecar `.minisig` for `version`, and keep the handle open while replacing the binary.
fn verify_update_files(new_exe: &Path, version: &str, key: &str) -> anyhow::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ: prevents tampering between verification and self_replace.
        opts.share_mode(1);
    }
    let mut file = opts.open(new_exe).context("opening update executable")?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).context("reading update executable")?;
    let sig_path = sig_path_for(new_exe);
    let sig = std::fs::read(&sig_path).context("reading update signature")?;
    check_signature(&bytes, &sig, version, key).map_err(anyhow::Error::msg)?;
    Ok(file)
}

/// Re-verify the downloaded update on a share-locked handle and swap the running binary on disk.
/// Runs while the engine is still alive so any failure (e.g. non-writable install directory)
/// leaves the app completely unaffected. Returns the path to launch after shutdown.
pub fn replace_binary(new_exe: &Path, version: &str) -> anyhow::Result<std::path::PathBuf> {
    let sig_path = sig_path_for(new_exe);
    let exe = std::env::current_exe().context("finding rustle.exe")?;
    let held = verify_update_files(new_exe, version, SIGNING_KEY)?;
    self_replace::self_replace(new_exe).context("replacing rustle.exe")?;
    drop(held);
    let _ = std::fs::remove_file(new_exe);
    let _ = std::fs::remove_file(&sig_path);
    Ok(exe)
}

/// Release the single-instance lock and launch the newly installed executable.
pub fn launch_restarted(exe: &Path, version: &str) -> anyhow::Result<()> {
    let _starting = crate::spawn::lock();
    rustle_winshell::single::release();
    std::process::Command::new(exe).spawn().context("starting the new version")?;
    info!(%version, "update installed, restarting");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_or_corrupt_signature_before_install() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("rustle-0.2.0.exe");
        std::fs::write(&exe, b"not-valid-exe").unwrap();
        assert!(verify_update_files(&exe, "0.2.0", SIGNING_KEY).is_err(), "missing .minisig");

        std::fs::write(sig_path_for(&exe), b"forged").unwrap();
        assert!(verify_update_files(&exe, "0.2.0", SIGNING_KEY).is_err(), "bad .minisig");
    }
}
