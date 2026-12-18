//! "Start Rustle when Windows starts": a value under the current user's `Run` key
//! in the registry. Only this user, no administrator rights, and switched off by
//! removing the value again. Windows' own Startup apps page shows it too.

use std::path::Path;

/// True where [`set`] can work.
pub const AVAILABLE: bool = cfg!(windows);

/// Rustle started by Windows gets this, so it opens without taking the screen.
pub const BACKGROUND_FLAG: &str = "--background";

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const STARTUP_APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const VALUE_NAME: &str = "Rustle";

/// What Windows runs: the program's full path in quotes (a path with spaces must not be
/// read as a different program) and the background flag.
pub fn command_line(exe: &Path) -> Result<String, String> {
    let path = exe.to_str().ok_or("the program's path is not plain text")?;
    if !exe.is_absolute()
        || path.contains('"')
        || path.starts_with(r"\\")
        || path.ends_with('\\')
        || path.chars().any(char::is_control)
    {
        return Err("the program's path can't be used to start it".into());
    }
    Ok(format!("\"{path}\" {BACKGROUND_FLAG}"))
}

/// Windows stores a binary blob under `StartupApproved\Run` whose first byte is odd
/// (`0x03`, `0x07`, …) when the user disabled the app in Task Manager / Startup Apps.
#[cfg(any(windows, test))]
fn is_startup_approved_disabled(bytes: &[u8]) -> bool {
    bytes.first().is_some_and(|b| b & 1 == 1)
}

/// Is Rustle set to start with Windows, from this program file? A value left by a copy
/// of Rustle somewhere else, or disabled in Task Manager's Startup Apps, counts as off,
/// so switching it on fixes it.
pub fn is_on(exe: &Path) -> Result<bool, String> {
    let want = command_line(exe)?;
    if is_disabled_in_task_manager(VALUE_NAME) {
        return Ok(false);
    }
    Ok(read(VALUE_NAME)?.is_some_and(|have| have == want))
}

/// Switch starting with Windows on or off for this program file.
pub fn set(exe: &Path, on: bool) -> Result<(), String> {
    if on { write(VALUE_NAME, &command_line(exe)?) } else { remove(VALUE_NAME) }
}

#[cfg(windows)]
fn is_disabled_in_task_manager(name: &str) -> bool {
    let Ok(key) = windows_registry::CURRENT_USER.open(STARTUP_APPROVED_KEY) else {
        return false;
    };
    key.get_bytes(name).ok().is_some_and(|bytes| is_startup_approved_disabled(&bytes))
}

#[cfg(not(windows))]
fn is_disabled_in_task_manager(_: &str) -> bool {
    false
}

#[cfg(windows)]
fn read(name: &str) -> Result<Option<String>, String> {
    let key = match windows_registry::CURRENT_USER.open(RUN_KEY) {
        Ok(key) => key,
        Err(_) => return Ok(None),
    };
    Ok(key.get_string(name).ok())
}

#[cfg(windows)]
fn remove_if_present(key: &windows_registry::Key, name: &str) -> Result<(), String> {
    // Win32 ERROR_FILE_NOT_FOUND (2) encoded as HRESULT (0x8007_0002).
    const HRESULT_FILE_NOT_FOUND: i32 = 0x8007_0002u32 as i32;
    match key.remove_value(name) {
        Ok(()) => Ok(()),
        Err(e) if e.code().0 == HRESULT_FILE_NOT_FOUND => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(windows)]
fn write(name: &str, command: &str) -> Result<(), String> {
    let key = windows_registry::CURRENT_USER.create(RUN_KEY).map_err(|e| e.to_string())?;
    key.set_string(name, command).map_err(|e| e.to_string())?;
    // Clear any stale Task Manager disabled override so re-enabling in Rustle takes effect.
    if let Ok(approved) = windows_registry::CURRENT_USER.options().read().write().open(STARTUP_APPROVED_KEY) {
        let _ = remove_if_present(&approved, name);
    }
    Ok(())
}

#[cfg(windows)]
fn remove(name: &str) -> Result<(), String> {
    let key = match windows_registry::CURRENT_USER.options().read().write().open(RUN_KEY) {
        Ok(key) => key,
        Err(_) => return Ok(()),
    };
    remove_if_present(&key, name)
}

#[cfg(not(windows))]
fn read(_: &str) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(windows))]
fn write(_: &str, _: &str) -> Result<(), String> {
    Err("starting with the system is only there on Windows".into())
}

#[cfg(not(windows))]
fn remove(_: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn exe(path: &str) -> PathBuf {
        if cfg!(windows) { PathBuf::from(format!("C:\\{path}")) } else { PathBuf::from(format!("/{path}")) }
    }

    #[test]
    fn the_path_is_quoted_so_spaces_cannot_start_another_program() {
        let line = command_line(&exe("Program Files/Rustle/rustle.exe")).unwrap();
        assert!(line.starts_with('"'));
        assert!(line.ends_with("rustle.exe\" --background"), "{line}");
    }

    #[test]
    fn odd_paths_are_refused() {
        assert!(command_line(Path::new("rustle.exe")).is_err(), "relative");
        assert!(command_line(&exe("a\"b/rustle.exe")).is_err(), "a quote would end the path early");
        assert!(command_line(Path::new(r"\\server\share\rustle.exe")).is_err(), "UNC network path");
        assert!(command_line(&exe("Rustle\\")).is_err(), "trailing backslash escapes closing quote");
        assert!(command_line(&exe("Rustle\n/rustle.exe")).is_err(), "control character");
        assert!(command_line(&exe("Rustle\0/rustle.exe")).is_err(), "NUL byte");
    }

    #[test]
    fn startup_approved_disabled_flag_matches_windows_format() {
        assert!(!is_startup_approved_disabled(&[]));
        assert!(!is_startup_approved_disabled(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(is_startup_approved_disabled(&[0x03, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
        assert!(is_startup_approved_disabled(&[0x07, 0, 0, 0]));
    }

    /// The real registry, under a test name so Rustle's own setting on this PC is left alone.
    #[cfg(windows)]
    #[test]
    fn the_run_value_is_written_read_and_removed() {
        let name = format!("RustleTest{}", std::process::id());
        let line = command_line(&exe("Rustle Test/rustle.exe")).unwrap();
        write(&name, &line).unwrap();
        assert_eq!(read(&name).unwrap().as_deref(), Some(line.as_str()));
        remove(&name).unwrap();
        assert_eq!(read(&name).unwrap(), None);
        remove(&name).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_it_is_off_and_cannot_be_switched_on() {
        let e = exe("rustle");
        assert!(!is_on(&e).unwrap());
        assert!(set(&e, true).is_err());
        assert!(set(&e, false).is_ok());
    }
}
