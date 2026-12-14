//! Lock when away: with an unlock password, Rustle locks itself after a while without
//! keyboard or mouse, and when Windows locks or the PC sleeps. Locking closes the mail
//! window and stops the engine, so the database key and the mail leave memory; the
//! unlock screen then asks for the password again.
//!
//! This file decides *when* to lock. `view/away.rs` does the locking.

use std::time::{Duration, Instant, SystemTime};

use crate::settings::Settings;

/// How often the main window looks whether the user is away.
pub const CHECK_EVERY: Duration = Duration::from_secs(2);

/// Two looks this far apart (by the wall clock) mean the PC was asleep: timers do not run then.
pub const SLEEP_GAP: Duration = Duration::from_secs(30);

/// Why Rustle locked itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// No keyboard or mouse for the time set in Settings.
    Idle,
    /// Windows was locked (Win+L, or the screen saver asked for the Windows password).
    WindowsLocked,
    /// The PC was asleep or hibernated.
    Slept,
    /// The user clicked "Lock now".
    Asked,
}

/// What one look at the computer saw.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    pub now: SystemTime,
    /// Time since the last key press or mouse move.
    pub idle: Duration,
    pub windows_locked: bool,
}

/// The main window's watch.
#[derive(Debug)]
pub struct Away {
    /// An unlock password is set. Without one there is nothing to lock with.
    pub password_set: bool,
    /// Locking has started; no second lock.
    pub locking: bool,
    last_look: Option<SystemTime>,
    /// Where `system_idle` is not known: the last key press in a Rustle window.
    pub last_key: Instant,
}

impl Default for Away {
    fn default() -> Self {
        Self { password_set: false, locking: false, last_look: None, last_key: Instant::now() }
    }
}

impl Away {
    /// Should Rustle lock now?
    pub fn check(&mut self, seen: Seen, settings: &Settings) -> Option<Why> {
        let gap = self.last_look.and_then(|last| seen.now.duration_since(last).ok());
        self.last_look = Some(seen.now);
        if !self.password_set || self.locking {
            return None;
        }
        if settings.lock_with_windows {
            if seen.windows_locked {
                return Some(Why::WindowsLocked);
            }
            if gap.is_some_and(|g| g >= SLEEP_GAP) {
                return Some(Why::Slept);
            }
        }
        settings.lock_after().filter(|after| seen.idle >= *after).map(|_| Why::Idle)
    }

    /// Look at the computer now.
    pub fn look(&self) -> Seen {
        Seen {
            now: SystemTime::now(),
            idle: system_idle().unwrap_or_else(|| self.last_key.elapsed()),
            windows_locked: windows_locked(),
        }
    }
}

/// Time since the last key press or mouse move anywhere on this PC (Windows), or `None`
/// where that cannot be asked.
#[cfg(windows)]
pub fn system_idle() -> Option<Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut info = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    // SAFETY: `info` is a valid LASTINPUTINFO with cbSize set, as the call asks.
    if unsafe { GetLastInputInfo(&mut info) } == 0 {
        return None;
    }
    // SAFETY: no arguments. Both counts wrap after 49 days; wrapping_sub keeps the difference right.
    let now = unsafe { GetTickCount() };
    Some(Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime))))
}

#[cfg(not(windows))]
pub fn system_idle() -> Option<Duration> {
    None
}

/// Is this Windows session locked (the lock screen is up)?
#[cfg(windows)]
pub fn windows_locked() -> bool {
    use windows_sys::Win32::System::RemoteDesktop::{
        WTS_CURRENT_SERVER_HANDLE, WTS_CURRENT_SESSION, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSINFOEXW,
        WTSQuerySessionInformationW, WTSSessionInfoEx,
    };
    let mut buffer: windows_sys::core::PWSTR = std::ptr::null_mut();
    let mut bytes = 0u32;
    // SAFETY: out-pointers to locals; on success Windows allocates the buffer and we free it below.
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        )
    };
    if ok == 0 || buffer.is_null() {
        return false;
    }
    let locked = if bytes as usize >= std::mem::size_of::<WTSINFOEXW>() {
        // SAFETY: Windows returned at least a whole WTSINFOEXW; level 1 is the only level there is.
        let info = unsafe { &*(buffer as *const WTSINFOEXW) };
        info.Level == 1 && unsafe { info.Data.WTSInfoExLevel1.SessionFlags } == WTS_SESSIONSTATE_LOCK as i32
    } else {
        false
    };
    // SAFETY: the buffer came from WTSQuerySessionInformationW.
    unsafe { WTSFreeMemory(buffer.cast()) };
    locked
}

#[cfg(not(windows))]
pub fn windows_locked() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 + secs)
    }

    fn seen(secs: u64, idle_secs: u64, windows_locked: bool) -> Seen {
        Seen { now: at(secs), idle: Duration::from_secs(idle_secs), windows_locked }
    }

    fn with_password() -> Away {
        Away { password_set: true, ..Default::default() }
    }

    #[test]
    fn locks_after_the_idle_time_from_settings() {
        let settings = Settings { lock_after_minutes: 5, ..Default::default() };
        let mut away = with_password();
        assert_eq!(away.check(seen(0, 299, false), &settings), None);
        assert_eq!(away.check(seen(2, 300, false), &settings), Some(Why::Idle));
    }

    #[test]
    fn never_means_no_idle_lock() {
        let settings = Settings { lock_after_minutes: 0, ..Default::default() };
        let mut away = with_password();
        assert_eq!(away.check(seen(0, 10 * 3600, false), &settings), None);
    }

    #[test]
    fn locks_when_windows_locks_or_the_pc_slept() {
        let settings = Settings::default();
        let mut away = with_password();
        assert_eq!(away.check(seen(0, 0, true), &settings), Some(Why::WindowsLocked));

        let mut away = with_password();
        assert_eq!(away.check(seen(0, 0, false), &settings), None);
        assert_eq!(away.check(seen(2, 0, false), &settings), None, "a normal look");
        assert_eq!(away.check(seen(2 + 31, 0, false), &settings), Some(Why::Slept));
    }

    #[test]
    fn windows_lock_and_sleep_are_ignored_when_turned_off() {
        let settings = Settings { lock_with_windows: false, lock_after_minutes: 0, ..Default::default() };
        let mut away = with_password();
        assert_eq!(away.check(seen(0, 0, true), &settings), None);
        assert_eq!(away.check(seen(3600, 0, true), &settings), None);
    }

    /// Without an unlock password the key opens by itself, so a lock would protect nothing.
    #[test]
    fn nothing_locks_without_a_password_or_twice() {
        let settings = Settings { lock_after_minutes: 5, ..Default::default() };
        let mut away = Away::default();
        assert_eq!(away.check(seen(0, 3600, true), &settings), None);

        let mut away = Away { locking: true, ..with_password() };
        assert_eq!(away.check(seen(0, 3600, true), &settings), None);
    }

    /// A clock set back must not look like sleep (or panic).
    #[test]
    fn a_clock_set_back_is_not_sleep() {
        let settings = Settings::default();
        let mut away = with_password();
        away.check(seen(100, 0, false), &settings);
        assert_eq!(away.check(seen(0, 0, false), &settings), None);
    }
}
