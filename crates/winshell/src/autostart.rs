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
const VALUE_NAME: &str = "Rustle";

/// What Windows runs: the program's full path in quotes (a path with spaces must not be
/// read as a different program) and the background flag.
pub fn command_line(exe: &Path) -> Result<String, String> {
    let path = exe.to_str().ok_or("the program's path is not plain text")?;
    if path.contains('"') || !exe.is_absolute() {
        return Err("the program's path can't be used to start it".into());
    }
    Ok(format!("\"{path}\" {BACKGROUND_FLAG}"))
}

/// Is Rustle set to start with Windows, from this program file? A value left by a copy
/// of Rustle somewhere else counts as off, so switching it on fixes it.
pub fn is_on(exe: &Path) -> Result<bool, String> {
    let want = command_line(exe)?;
    Ok(read(VALUE_NAME)?.is_some_and(|have| have == want))
}

/// Switch starting with Windows on or off for this program file.
pub fn set(exe: &Path, on: bool) -> Result<(), String> {
    if on { write(VALUE_NAME, &command_line(exe)?) } else { remove(VALUE_NAME) }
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
fn write(name: &str, command: &str) -> Result<(), String> {
    let key = windows_registry::CURRENT_USER.create(RUN_KEY).map_err(|e| e.to_string())?;
    key.set_string(name, command).map_err(|e| e.to_string())
}

#[cfg(windows)]
fn remove(name: &str) -> Result<(), String> {
    let key = match windows_registry::CURRENT_USER.options().read().write().open(RUN_KEY) {
        Ok(key) => key,
        Err(_) => return Ok(()),
    };
    if key.get_string(name).is_err() {
        return Ok(());
    }
    key.remove_value(name).map_err(|e| e.to_string())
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
