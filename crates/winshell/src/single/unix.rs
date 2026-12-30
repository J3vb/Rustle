//! One copy at a time on Linux: the first copy holds a lock on a file and listens on a
//! socket next to it. A second copy finds the lock taken, connects ("show yourself") and
//! stops. Nothing is sent over the socket: connecting is the whole signal.

use std::fs::{DirBuilder, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use super::Claim;

/// The locks this process holds. The system lets go of them when the process ends, also
/// after a crash.
static HELD: Mutex<Vec<File>> = Mutex::new(Vec::new());

/// A folder only this user can open. `/tmp` is shared, so it is not used.
fn runtime_dir() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    set("XDG_RUNTIME_DIR").or_else(|| set("HOME").map(|home| home.join(".cache/rustle")))
}

pub(super) fn claim(name: &str, wake: bool) -> Claim {
    let held = runtime_dir()
        .ok_or_else(|| io::Error::other("neither XDG_RUNTIME_DIR nor HOME is set"))
        .and_then(|dir| claim_in(&dir, name, wake));
    held.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "cannot tell whether Rustle already runs");
        let (tx, asks) = async_channel::unbounded();
        std::mem::forget(tx);
        Claim::First { asks }
    })
}

fn claim_in(dir: &Path, name: &str, wake: bool) -> io::Result<Claim> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join(format!("{name}.lock")))?;
    let socket = dir.join(format!("{name}.sock"));
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            if wake {
                ask_to_show(&socket);
            }
            return Ok(Claim::Second);
        }
        Err(TryLockError::Error(e)) => return Err(e),
    }
    // We hold the lock, so a socket that is still there was left by a copy that is gone.
    match std::fs::remove_file(&socket) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    let (tx, asks) = async_channel::unbounded();
    std::thread::Builder::new().name("rustle-single".into()).spawn(move || {
        for connection in listener.incoming() {
            if connection.is_err() || tx.send_blocking(()).is_err() {
                break;
            }
        }
    })?;
    HELD.lock().unwrap_or_else(|e| e.into_inner()).push(lock);
    Ok(Claim::First { asks })
}

/// The first copy takes its lock just before it listens, so try for a moment.
fn ask_to_show(socket: &Path) {
    for _ in 0..50 {
        match UnixStream::connect(socket) {
            Ok(_) => return,
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    tracing::warn!("Rustle already runs but did not answer");
}

pub(super) fn release() {
    HELD.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustle-single-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn a_second_start_wakes_the_first_and_stops() {
        let dir = folder("wake");
        let Claim::First { asks } = claim_in(&dir, "Test", true).unwrap() else {
            panic!("the first copy must be first")
        };
        assert!(matches!(claim_in(&dir, "Test", false).unwrap(), Claim::Second));
        assert!(asks.try_recv().is_err(), "a quiet second start does not wake the first copy");
        assert!(matches!(claim_in(&dir, "Test", true).unwrap(), Claim::Second));
        assert!(asks.recv_blocking().is_ok());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_socket_left_by_a_copy_that_is_gone_does_not_block_the_next_start() {
        let dir = folder("stale");
        std::fs::create_dir_all(&dir).unwrap();
        drop(UnixListener::bind(dir.join("Test.sock")).unwrap());
        assert!(matches!(claim_in(&dir, "Test", true).unwrap(), Claim::First { .. }));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
