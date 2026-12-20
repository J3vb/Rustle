//! Wait for an older Rustle that started its replacement before shutting down.
//! 0.1.0 still holds the single-instance mutex. 0.2.0 has released it, but can
//! still be sending mail and writing the result to the outbox.

use std::io;

// The parent may have exited, but we must be present in our own snapshot.
fn current_process<T>(entry: Option<T>) -> io::Result<T> {
    entry.ok_or_else(|| io::Error::other("current process missing from the snapshot"))
}

/// Windows can report the original image name or the name after self-replace
/// moved it aside. Only the direct parent of a no-argument start is considered.
fn same_program(exe: &std::path::Path, parent: &str) -> io::Result<bool> {
    let name = exe.file_name().and_then(|s| s.to_str());
    let stem = exe.file_stem().and_then(|s| s.to_str());
    let (Some(name), Some(stem)) = (name, stem) else {
        return Err(io::Error::other("missing or invalid executable name"));
    };
    if parent.is_empty() {
        return Err(io::Error::other("missing parent executable name"));
    }
    if parent.eq_ignore_ascii_case(name) {
        return Ok(true);
    }
    let parent = parent.to_ascii_lowercase();
    let prefix = format!(".{}.", stem.to_ascii_lowercase());
    let relocated = parent
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix(".__relocated__.exe"))
        .is_some_and(|nonce| nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_lowercase()));
    Ok(relocated)
}

/// A free mutex cannot rule out a 0.2.0 update. Retry the whole lookup on a
/// fresh snapshot. Only a successful check can let startup proceed.
fn check_previous(
    mut identify: impl FnMut() -> io::Result<Option<u32>>,
    mut retry: impl FnMut() -> bool,
    wait: impl FnOnce(u32) -> io::Result<bool>,
) -> io::Result<bool> {
    loop {
        match identify() {
            Ok(Some(pid)) => return wait(pid),
            Ok(None) => return Ok(true),
            Err(e) => {
                tracing::warn!(error = %e, "could not identify the launcher");
                if !retry() {
                    return Ok(false);
                }
            }
        }
    }
}

#[cfg(test)]
#[cfg(windows)]
mod upgrade;

#[cfg(windows)]
pub use windows_impl::wait_for_previous;

#[cfg(windows)]
#[expect(unsafe_code, reason = "read the Windows process snapshot and wait on the parent's process handle")]
mod windows_impl {
    use std::io;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    use windows_sys::Win32::UI::WindowsAndMessaging::{IDRETRY, MB_ICONWARNING, MB_RETRYCANCEL, MessageBoxW};
    use windows_sys::core::w;

    fn process(snapshot: &OwnedHandle, pid: u32) -> io::Result<Option<PROCESSENTRY32W>> {
        let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        // SAFETY: snapshot stays open and entry is a writable structure with its size initialized.
        let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32ProcessID == pid {
                return Ok(Some(entry));
            }
            // SAFETY: same snapshot and writable entry as above.
            found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) { Ok(None) } else { Err(error) }
    }

    fn update_parent() -> io::Result<Option<u32>> {
        // SAFETY: requests a read-only process snapshot without passing any pointers.
        let handle = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned a fresh, owned handle closed with CloseHandle.
        let snapshot = unsafe { OwnedHandle::from_raw_handle(handle) };
        let me = super::current_process(process(&snapshot, std::process::id())?)?;
        let Some(parent) = process(&snapshot, me.th32ParentProcessID)? else { return Ok(None) };
        let name = &parent.szExeFile;
        let end = name.iter().position(|&c| c == 0).ok_or_else(|| io::Error::other("invalid parent name"))?;
        let name = String::from_utf16(&name[..end]).map_err(io::Error::other)?;
        Ok(super::same_program(&std::env::current_exe()?, &name)?.then_some(parent.th32ProcessID))
    }

    fn wait(pid: u32) -> io::Result<bool> {
        // SAFETY: request only permission to wait, without handle inheritance.
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if handle.is_null() {
            let error = io::Error::last_os_error();
            // The parent can finish between the snapshot and OpenProcess.
            if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                return Ok(true);
            }
            return Err(error);
        }
        // SAFETY: this is the only owner of the valid handle from OpenProcess.
        let parent = unsafe { OwnedHandle::from_raw_handle(handle) };
        #[cfg(test)]
        super::upgrade::waiting(&parent);
        tracing::info!("waiting for the previous Rustle to finish closing");
        loop {
            // SAFETY: the owned process handle remains open until this function returns.
            match unsafe { WaitForSingleObject(parent.as_raw_handle(), 20_000) } {
                WAIT_OBJECT_0 => return Ok(true),
                WAIT_TIMEOUT => {
                    // SAFETY: no owner window yet, and both strings are static and nul-terminated.
                    let answer = unsafe {
                        MessageBoxW(
                            std::ptr::null_mut(),
                            w!("Rustle is still closing. Retry to keep waiting, or cancel and reopen Rustle later."),
                            w!("Rustle update"),
                            MB_ICONWARNING | MB_RETRYCANCEL,
                        )
                    };
                    if answer != IDRETRY {
                        return Ok(false);
                    }
                }
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    fn retry_lookup() -> bool {
        // SAFETY: no owner window yet, and both strings are static and nul-terminated.
        let answer = unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                w!("Windows could not check if Rustle is still closing. Retry, or cancel and reopen Rustle later."),
                w!("Rustle update"),
                MB_ICONWARNING | MB_RETRYCANCEL,
            )
        };
        answer == IDRETRY
    }

    /// The normal single-instance check still runs after this, even for an update.
    pub fn wait_for_previous() -> bool {
        match super::check_previous(update_parent, retry_lookup, wait) {
            Ok(finished) => finished,
            Err(e) => {
                tracing::error!(error = %e, "could not wait for the previous Rustle");
                // SAFETY: no owner window yet, and both strings are static and nul-terminated.
                unsafe {
                    MessageBoxW(
                        std::ptr::null_mut(),
                        w!("Please wait for the previous copy of Rustle to close, then open Rustle again."),
                        w!("Rustle update"),
                        MB_ICONWARNING,
                    );
                }
                false
            }
        }
    }

    #[test]
    fn a_restarted_copy_finds_the_direct_parent_even_when_the_mutex_is_free() {
        const KEY: &str = "RUSTLE_TEST_UPDATE_PARENT";
        if let Ok(pid) = std::env::var(KEY) {
            assert_eq!(update_parent().unwrap(), Some(pid.parse().unwrap()));
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("a_restarted_copy_finds_the_direct_parent_even_when_the_mutex_is_free")
            .env(KEY, std::process::id().to_string())
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_a_failed_snapshot_stops_startup() {
        let mut prompted = false;
        let result = check_previous(
            || Err(io::Error::other("snapshot failed")),
            || {
                prompted = true;
                false
            },
            |_| panic!("no known parent"),
        );
        assert!(prompted);
        assert!(!result.unwrap());
    }

    #[test]
    fn missing_current_process_requires_a_retry_then_a_wait() {
        let mut entries = [None, Some(42)].into_iter();
        let mut retries = 0;
        let mut waited = None;
        let result = check_previous(
            || current_process(entries.next().unwrap()).map(Some),
            || {
                retries += 1;
                true
            },
            |pid| {
                waited = Some(pid);
                Ok(false)
            },
        );
        assert_eq!(retries, 1);
        assert_eq!(waited, Some(42));
        assert!(!result.unwrap(), "cancelling the wait must still stop startup");
    }

    #[test]
    fn retry_can_confirm_that_the_parent_already_exited() {
        let mut snapshots = [Err(io::Error::other("snapshot failed")), Ok(None)].into_iter();
        let result = check_previous(|| snapshots.next().unwrap(), || true, |_| panic!("parent already exited"));
        assert!(result.unwrap());
        assert_eq!(snapshots.len(), 0);
    }

    #[test]
    fn a_wait_error_still_reaches_the_startup_error_handler() {
        let result = check_previous(
            || Ok(Some(42)),
            || panic!("a wait error must not trigger another snapshot"),
            |_| Err(io::Error::other("wait failed")),
        );
        assert!(result.is_err());
    }

    #[test]
    fn an_unknown_image_name_is_not_a_normal_launch() {
        assert!(same_program(std::path::Path::new(""), "Rustle.exe").is_err());
        assert!(same_program(std::path::Path::new("Rustle.exe"), "").is_err());
    }

    #[test]
    fn only_a_rustle_relaunch_waits_for_shutdown() {
        let exe = std::path::Path::new("Rustle.exe");
        assert!(same_program(exe, "rustle.exe").unwrap());
        assert!(same_program(exe, ".Rustle.abcdefghijklmnopqrstuvwxyzabcdef.__relocated__.exe").unwrap());
        assert!(!same_program(exe, "explorer.exe").unwrap());
        assert!(!same_program(exe, "rustle-helper.exe").unwrap());
        assert!(!same_program(exe, ".Rustle.abcdefghijklmnopqrstuvwxyzabcdef.__selfdelete__.exe").unwrap());
        assert!(!same_program(exe, ".other.abcdefghijklmnopqrstuvwxyzabcdef.__relocated__.exe").unwrap());
    }
}
