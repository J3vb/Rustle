//! Installing a downloaded update: re-verify its release signature on a non-symlink
//! read-only handle, stage the verified bytes into a fresh file, swap the running exe,
//! and run the restarted copy only after the full shutdown sequence finishes.

#[cfg(any(windows, test))]
pub mod previous;

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, bail};
use rustle_engine::update::{SIGNING_KEY, check_signature, sig_path_for};
use tracing::{error, info};

/// Hard ceilings for update binary and `.minisig` files before loading into memory.
const MAX_EXE_BYTES: u64 = 200 * 1024 * 1024;
const MAX_SIG_BYTES: u64 = 64 * 1024;

static PENDING_RESTART: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// Open a regular (non-symlink, non-reparse-point) file read-only, read up to `limit` bytes,
/// and return both the open read-only handle (holding `FILE_SHARE_READ` on Windows) and the bytes.
fn open_regular_capped(path: &Path, limit: u64, what: &str) -> anyhow::Result<(std::fs::File, Vec<u8>)> {
    let meta = std::fs::symlink_metadata(path).with_context(|| format!("inspecting {what}"))?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        bail!("{what} is not a regular file");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("{what} is a reparse point");
        }
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ blocks concurrent writers while letting CopyFileExW read;
        // FILE_FLAG_OPEN_REPARSE_POINT refuses symlink/reparse swaps between stat and open.
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.share_mode(1).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = opts.open(path).with_context(|| format!("opening {what}"))?;
    let fmeta = file.metadata().with_context(|| format!("reading {what} metadata"))?;
    if !fmeta.is_file() || fmeta.file_type().is_symlink() {
        bail!("{what} is not a regular file");
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if fmeta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            bail!("{what} is a reparse point");
        }
    }
    if fmeta.len() > limit {
        bail!("{what} exceeds maximum size");
    }
    let mut bytes = Vec::with_capacity(fmeta.len().min(limit) as usize);
    (&file).take(limit + 1).read_to_end(&mut bytes).with_context(|| format!("reading {what}"))?;
    if bytes.len() as u64 > limit {
        bail!("{what} exceeds maximum size");
    }
    Ok((file, bytes))
}

fn read_regular_capped(path: &Path, limit: u64, what: &str) -> anyhow::Result<Vec<u8>> {
    Ok(open_regular_capped(path, limit, what)?.1)
}

/// Read and verify `new_exe` against its sidecar `.minisig` for `version`, returning the verified bytes.
fn verify_update_bytes(new_exe: &Path, version: &str, key: &str) -> anyhow::Result<Vec<u8>> {
    let bytes = read_regular_capped(new_exe, MAX_EXE_BYTES, "update executable")?;
    let sig_path = sig_path_for(new_exe);
    let sig = read_regular_capped(&sig_path, MAX_SIG_BYTES, "update signature")?;
    check_signature(&bytes, &sig, version, key).map_err(anyhow::Error::msg)?;
    Ok(bytes)
}

/// Write verified update bytes into a brand-new `create_new` staging file next to `target_exe`,
/// then reopen it read-only with `FILE_SHARE_READ` and verify its bytes match before handing it
/// to `self_replace` (holding a write handle would cause `CopyFileExW` to fail with a sharing
/// violation on Windows).
fn write_staged(target_exe: &Path, bytes: &[u8]) -> anyhow::Result<(PathBuf, std::fs::File)> {
    let dir = target_exe.parent().context("finding install directory")?;
    let pid = std::process::id();
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    for attempt in 0u32..16 {
        let path = dir.join(format!(".rustle-update-{pid}-{nonce}-{attempt}.tmp"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Exclusive while writing the staged file.
            opts.share_mode(0);
        }
        match opts.open(&path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(e).context("writing staged update");
                }
                drop(file);
                let (held, reread) = match open_regular_capped(&path, MAX_EXE_BYTES, "staged update") {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = std::fs::remove_file(&path);
                        return Err(e);
                    }
                };
                if reread != bytes {
                    drop(held);
                    let _ = std::fs::remove_file(&path);
                    bail!("staged update changed before install");
                }
                return Ok((path, held));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("creating staged update file"),
        }
    }
    bail!("could not create staged update file")
}

/// Distinguish a missing or invalid download from a problem writing to the
/// install directory. Only the former needs a new download.
#[derive(Debug)]
pub struct InvalidDownload;

impl std::fmt::Display for InvalidDownload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The update files are missing or invalid. Download the update again.")
    }
}

pub fn verified_download(new_exe: &Path, version: &str) -> anyhow::Result<Vec<u8>> {
    verify_update_bytes(new_exe, version, SIGNING_KEY).context(InvalidDownload)
}

/// Re-verify the downloaded update, stage the verified bytes next to the running binary, and
/// swap the executable on disk. Runs while the engine is still alive so any failure (e.g.
/// non-writable install directory) leaves the app completely unaffected.
pub fn replace_binary(new_exe: &Path, version: &str) -> anyhow::Result<PathBuf> {
    let sig_path = sig_path_for(new_exe);
    let exe = std::env::current_exe().context("finding rustle.exe")?;
    let bytes = verified_download(new_exe, version)?;
    let (staged, held) = write_staged(&exe, &bytes)?;
    let replaced = self_replace::self_replace(&staged).context("replacing rustle.exe");
    drop(held);
    let _ = std::fs::remove_file(&staged);
    replaced?;
    let _ = std::fs::remove_file(new_exe);
    let _ = std::fs::remove_file(&sig_path);
    Ok(exe)
}

/// Schedule a restart to execute in `main()` right after the tray, taskbar, spellchecker,
/// voice, and engine have all cleanly shut down and released `rustle.db`.
pub fn schedule_restart(exe: PathBuf, version: String) {
    *PENDING_RESTART.lock().unwrap_or_else(|e| e.into_inner()) = Some((exe, version));
}

/// The quit for the restart was called off (or cannot happen): a later quit must not start
/// Rustle again.
pub fn cancel_restart() {
    if PENDING_RESTART.lock().unwrap_or_else(|e| e.into_inner()).take().is_some() {
        info!("restart for the update called off, it starts with the next launch");
    }
}

#[cfg(test)]
pub fn restart_is_pending() -> bool {
    PENDING_RESTART.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Release the single-instance lock and spawn the updated executable if a restart was scheduled.
pub fn run_pending_restart() {
    let Some((exe, version)) = PENDING_RESTART.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let _starting = crate::spawn::lock();
    rustle_winshell::single::release();
    match std::process::Command::new(&exe).spawn() {
        Ok(_) => info!(%version, "update installed, restarting"),
        Err(e) => error!(error = %e, %version, "update installed, but could not start the new version"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_corrupt_oversized_or_symlinked_update_files() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("rustle-0.2.0.exe");
        assert!(verified_download(&exe, "0.2.0").unwrap_err().is::<InvalidDownload>());
        std::fs::write(&exe, b"not-valid-exe").unwrap();
        assert!(verified_download(&exe, "0.2.0").unwrap_err().is::<InvalidDownload>());
        assert!(verify_update_bytes(&exe, "0.2.0", SIGNING_KEY).is_err(), "missing .minisig");

        std::fs::write(sig_path_for(&exe), b"forged").unwrap();
        assert!(verify_update_bytes(&exe, "0.2.0", SIGNING_KEY).is_err(), "bad .minisig");

        std::fs::write(sig_path_for(&exe), vec![b'a'; (MAX_SIG_BYTES + 10) as usize]).unwrap();
        assert!(read_regular_capped(&sig_path_for(&exe), MAX_SIG_BYTES, "sig").is_err(), "oversized sig");

        #[cfg(unix)]
        {
            let link = dir.path().join("link.exe");
            std::os::unix::fs::symlink(&exe, &link).unwrap();
            assert!(read_regular_capped(&link, MAX_EXE_BYTES, "exe").is_err(), "symlink refused");
        }
    }

    #[test]
    fn staged_update_can_be_copied_while_read_handle_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("rustle.exe");
        let payload = b"verified-rustle-binary-bytes";
        let (staged, held) = write_staged(&target, payload).unwrap();
        let copied = dir.path().join("copied.exe");
        std::fs::copy(&staged, &copied).unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), payload);
        drop(held);
        let _ = std::fs::remove_file(&staged);
    }
}
