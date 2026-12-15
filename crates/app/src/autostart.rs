//! "Start with Windows", for the program file that runs now.

use rustle_winshell::autostart;

/// `None` where Rustle can't start with the system (not Windows, or the demo).
pub fn current() -> Option<bool> {
    if !autostart::AVAILABLE {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    match autostart::is_on(&exe) {
        Ok(on) => Some(on),
        Err(e) => {
            tracing::warn!(error = %e, "can't tell whether Rustle starts with Windows");
            None
        }
    }
}

/// Switch it, and say how it is afterwards.
pub fn switch(on: bool) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    autostart::set(&exe, on)?;
    tracing::info!(on, "start with Windows switched");
    autostart::is_on(&exe)
}

/// Started by Windows at sign-in: open without taking the screen.
pub fn started_in_background() -> bool {
    std::env::args().any(|a| a == autostart::BACKGROUND_FLAG)
}
