//! Wait for an older Rustle that started its replacement before shutting down.
//! 0.1.0 still holds the single-instance mutex. 0.2.0 has released it, but can
//! still be sending mail and writing the result to the outbox.

/// Windows can report the original image name or the name after self-replace
/// moved it aside. Only the direct parent of a no-argument start is considered.
fn same_program(exe: &std::path::Path, parent: &str) -> bool {
    let Some(name) = exe.file_name().and_then(|s| s.to_str()) else { return false };
    if parent.eq_ignore_ascii_case(name) {
        return true;
    }
    let Some(stem) = exe.file_stem().and_then(|s| s.to_str()) else { return false };
    let parent = parent.to_ascii_lowercase();
    let prefix = format!(".{}.", stem.to_ascii_lowercase());
    parent
        .strip_prefix(&prefix)
        .and_then(|s| s.strip_suffix(".__relocated__.exe"))
        .is_some_and(|nonce| nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_lowercase()))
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
        let Some(me) = process(&snapshot, std::process::id())? else { return Ok(None) };
        let Some(parent) = process(&snapshot, me.th32ParentProcessID)? else { return Ok(None) };
        let name = &parent.szExeFile;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let name = String::from_utf16_lossy(&name[..end]);
        Ok(super::same_program(&std::env::current_exe()?, &name).then_some(parent.th32ProcessID))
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

    /// The normal single-instance check still runs after this, even for an update.
    pub fn wait_for_previous() -> bool {
        let pid = match update_parent() {
            Ok(Some(pid)) => pid,
            Ok(None) => return true,
            Err(e) => {
                tracing::warn!(error = %e, "could not identify the launcher, using the single-instance check");
                return true;
            }
        };
        match wait(pid) {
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
    fn only_a_rustle_relaunch_waits_for_shutdown() {
        let exe = std::path::Path::new("Rustle.exe");
        assert!(same_program(exe, "rustle.exe"));
        assert!(same_program(exe, ".Rustle.abcdefghijklmnopqrstuvwxyzabcdef.__relocated__.exe"));
        assert!(!same_program(exe, "explorer.exe"));
        assert!(!same_program(exe, "rustle-helper.exe"));
        assert!(!same_program(exe, ".Rustle.abcdefghijklmnopqrstuvwxyzabcdef.__selfdelete__.exe"));
        assert!(!same_program(exe, ".other.abcdefghijklmnopqrstuvwxyzabcdef.__relocated__.exe"));
    }
}
