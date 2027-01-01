//! Lock when away: with an unlock password, Rustle locks itself after a while without
//! keyboard or mouse, and when the screen is locked or the PC sleeps. Locking closes the mail
//! window and stops the engine, so the database key and the mail leave memory; the
//! unlock screen then asks for the password again.
//!
//! This file decides *when* to lock. `view/away.rs` does the locking.

#![cfg_attr(
    windows,
    expect(unsafe_code, reason = "Win32 calls for idle time and the lock state; each block says why it is safe")
)]

use std::time::{Duration, Instant};

use crate::settings::Settings;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{screen_locked as windows_locked, time_asleep};

/// How often the main window looks whether the user is away.
pub const CHECK_EVERY: Duration = Duration::from_secs(2);

/// More time asleep than this between two looks means the PC slept. Small, because the
/// sleep counter only grows while the PC really sleeps (two clocks may differ by a few ms).
pub const SLEEP_GAP: Duration = Duration::from_secs(5);

/// Why Rustle locked itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// No keyboard or mouse for the time set in Settings.
    Idle,
    /// The screen was locked (on Windows: Win+L, or the screen saver asked for the password).
    WindowsLocked,
    /// The PC was asleep or hibernated.
    Slept,
    /// The user clicked "Lock now".
    Asked,
}

/// What one look at the computer saw.
#[derive(Debug, Clone, Copy)]
pub struct Seen {
    /// Time since the last key press or mouse move.
    pub idle: Duration,
    pub windows_locked: bool,
    /// Total time this PC has been asleep since it started, where that is known.
    pub slept: Option<Duration>,
    /// True if Windows sent a suspend or resume power broadcast since the last look.
    pub suspended: bool,
}

/// Where a look gets its answers. Tests put in their own.
#[derive(Debug, Clone, Copy)]
pub struct Probes {
    pub idle: fn() -> Option<Duration>,
    pub windows_locked: fn() -> bool,
    pub slept: fn() -> Option<Duration>,
    pub suspended: fn() -> bool,
    /// Time asleep that `Instant` does not count, so key presses alone would miss it.
    pub uncounted_sleep: fn() -> Option<Duration>,
}

impl Probes {
    pub const SYSTEM: Probes = Probes {
        idle: system_idle,
        windows_locked,
        slept: time_asleep,
        suspended: rustle_winshell::tray::take_suspended,
        uncounted_sleep,
    };
    /// Nothing from the computer: idle time comes from key presses in Rustle only.
    #[cfg(test)]
    pub const NONE: Probes = Probes {
        idle: || None,
        windows_locked: || false,
        slept: || None,
        suspended: || false,
        uncounted_sleep: || None,
    };
}

/// The main window's watch.
#[derive(Debug)]
pub struct Away {
    /// An unlock password is set. Without one there is nothing to lock with.
    pub password_set: bool,
    /// Locking has started; no second lock.
    pub locking: bool,
    last_slept: Option<Duration>,
    /// Where `system_idle` is not known: the last key press in a Rustle window.
    pub last_key: Instant,
    /// `uncounted_sleep` at that moment.
    key_sleep: Option<Duration>,
    pub probes: Probes,
}

impl Default for Away {
    fn default() -> Self {
        Self {
            password_set: false,
            locking: false,
            last_slept: None,
            last_key: Instant::now(),
            key_sleep: None,
            probes: Probes::SYSTEM,
        }
    }
}

impl Away {
    /// Should Rustle lock now?
    pub fn check(&mut self, seen: Seen, settings: &Settings) -> Option<Why> {
        let slept_since = match (self.last_slept, seen.slept) {
            (Some(before), Some(now)) => now.checked_sub(before),
            _ => None,
        };
        if seen.slept.is_some() {
            self.last_slept = seen.slept;
        }
        if !self.password_set || self.locking {
            return None;
        }
        if settings.lock_with_windows {
            if seen.windows_locked {
                return Some(Why::WindowsLocked);
            }
            if seen.suspended || slept_since.is_some_and(|s| s >= SLEEP_GAP) {
                return Some(Why::Slept);
            }
        }
        settings.lock_after().filter(|after| seen.idle >= *after).map(|_| Why::Idle)
    }

    /// A key press or mouse move in Rustle: the user is here.
    pub fn here(&mut self) {
        let asleep = (self.probes.uncounted_sleep)();
        // After a sleep that no check has seen yet, this may be the first touch on waking:
        // the clock stays, so that check can still lock.
        if let (Some(now), Some(seen)) = (asleep, self.last_slept)
            && now.saturating_sub(seen) >= SLEEP_GAP
        {
            return;
        }
        self.last_key = Instant::now();
        self.key_sleep = asleep;
    }

    /// Time since the last key press in Rustle, sleep included.
    fn since_last_key(&self) -> Duration {
        let slept = match ((self.probes.uncounted_sleep)(), self.key_sleep) {
            (Some(now), Some(then)) => now.saturating_sub(then),
            _ => Duration::ZERO,
        };
        self.last_key.elapsed() + slept
    }

    /// Look at the computer now.
    pub fn look(&self) -> Seen {
        Seen {
            idle: (self.probes.idle)().unwrap_or_else(|| self.since_last_key()),
            windows_locked: (self.probes.windows_locked)(),
            slept: (self.probes.slept)(),
            suspended: (self.probes.suspended)(),
        }
    }
}

#[cfg(windows)]
static IDLE_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(windows)]
static LOCK_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(windows)]
static SLEEP_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// These checks run every 2 seconds: say once when one fails, not every time.
#[cfg(windows)]
fn warn_once(flag: &std::sync::atomic::AtomicBool, what: &str, os_error: bool) {
    if !flag.swap(true, std::sync::atomic::Ordering::Relaxed) {
        if os_error {
            tracing::warn!(error = %std::io::Error::last_os_error(), "{what}");
        } else {
            tracing::warn!("{what}");
        }
    }
}

/// Total time asleep since Windows started: the tick count runs on during sleep, the
/// "unbiased" interrupt time does not. A clock change or a busy window changes neither.
#[cfg(windows)]
pub fn time_asleep() -> Option<Duration> {
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime;
    let mut awake_100ns = 0u64;
    // SAFETY: an out-pointer to a local u64.
    if unsafe { QueryUnbiasedInterruptTime(&mut awake_100ns) } == 0 {
        warn_once(&SLEEP_FAILED, "Windows did not say how long it slept; Rustle cannot lock on sleep", false);
        return None;
    }
    // SAFETY: no arguments.
    let total_ms = unsafe { GetTickCount64() };
    Some(Duration::from_millis(total_ms.saturating_sub(awake_100ns / 10_000)))
}

/// `Instant` on Windows counts the time asleep; on Linux it stops.
fn uncounted_sleep() -> Option<Duration> {
    if cfg!(windows) { None } else { time_asleep() }
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn time_asleep() -> Option<Duration> {
    None
}

/// Milliseconds elapsed between `last_input` and `now` on Windows' 32-bit tick counter.
/// A tiny negative skew (e.g. `dwTime` 1 ms ahead of `GetTickCount`) clamps to `0` instead
/// of wrapping around to 49.7 days and locking immediately.
#[cfg(any(windows, test))]
fn tick_diff_ms(now: u32, last_input: u32) -> u64 {
    i64::from(now.wrapping_sub(last_input) as i32).max(0) as u64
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
        warn_once(&IDLE_FAILED, "Windows did not say how long the user was away; key presses in Rustle count", false);
        return None;
    }
    // SAFETY: no arguments.
    let now = unsafe { GetTickCount() };
    Some(Duration::from_millis(tick_diff_ms(now, info.dwTime)))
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
        warn_once(&LOCK_FAILED, "Windows did not say whether it is locked; Rustle cannot lock with it", true);
        return false;
    }
    let locked = if bytes as usize >= std::mem::size_of::<WTSINFOEXW>() {
        // SAFETY: Windows returned at least a whole WTSINFOEXW; level 1 is the only level there is.
        let info = unsafe { &*(buffer as *const WTSINFOEXW) };
        // SAFETY: `Level` is 1, so the union holds `WTSInfoExLevel1`.
        info.Level == 1 && unsafe { info.Data.WTSInfoExLevel1.SessionFlags } == WTS_SESSIONSTATE_LOCK as i32
    } else {
        false
    };
    // SAFETY: the buffer came from WTSQuerySessionInformationW.
    unsafe { WTSFreeMemory(buffer.cast()) };
    locked
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn windows_locked() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(idle_secs: u64, windows_locked: bool, slept_secs: u64) -> Seen {
        Seen {
            idle: Duration::from_secs(idle_secs),
            windows_locked,
            slept: Some(Duration::from_secs(slept_secs)),
            suspended: false,
        }
    }

    fn with_password() -> Away {
        Away { password_set: true, ..Default::default() }
    }

    #[test]
    fn locks_after_the_idle_time_from_settings() {
        let settings = Settings { lock_after_minutes: 5, ..Default::default() };
        let mut away = with_password();
        assert_eq!(away.check(seen(299, false, 0), &settings), None);
        assert_eq!(away.check(seen(300, false, 0), &settings), Some(Why::Idle));
    }

    #[test]
    fn never_means_no_idle_lock() {
        let settings = Settings { lock_after_minutes: 0, ..Default::default() };
        let mut away = with_password();
        assert_eq!(away.check(seen(10 * 3600, false, 0), &settings), None);
    }

    #[test]
    fn locks_when_windows_locks_or_the_pc_slept() {
        let settings = Settings::default();
        let mut away = with_password();
        assert_eq!(away.check(seen(0, true, 0), &settings), Some(Why::WindowsLocked));

        let mut away = with_password();
        assert_eq!(away.check(seen(0, false, 100), &settings), None, "the first look only notes the count");
        assert_eq!(away.check(seen(0, false, 100), &settings), None);
        assert_eq!(away.check(seen(0, false, 100 + 3600), &settings), Some(Why::Slept));

        let mut away = with_password();
        let modern_standby = Seen { idle: Duration::ZERO, windows_locked: false, slept: None, suspended: true };
        assert_eq!(away.check(modern_standby, &settings), Some(Why::Slept));
    }

    /// Review finding: a clock moved forward or a busy window looked like sleep. Only the
    /// sleep counter counts now, and it does not move for those.
    #[test]
    fn time_that_passed_awake_is_not_sleep() {
        let settings = Settings { lock_after_minutes: 0, ..Default::default() };
        let mut away = with_password();
        for _ in 0..3 {
            assert_eq!(away.check(seen(0, false, 42), &settings), None);
        }
        let unknown = Seen { idle: Duration::ZERO, windows_locked: false, slept: None, suspended: false };
        assert_eq!(away.check(unknown, &settings), None, "no sleep counter: no sleep lock");
    }

    #[test]
    fn windows_lock_and_sleep_are_ignored_when_turned_off() {
        let settings = Settings { lock_with_windows: false, lock_after_minutes: 0, ..Default::default() };
        let mut away = with_password();
        assert_eq!(away.check(seen(0, true, 0), &settings), None);
        assert_eq!(away.check(seen(0, true, 3600), &settings), None);
    }

    /// Without an unlock password the key opens by itself, so a lock would protect nothing.
    #[test]
    fn nothing_locks_without_a_password_or_twice() {
        let settings = Settings { lock_after_minutes: 5, ..Default::default() };
        let mut away = Away::default();
        assert_eq!(away.check(seen(3600, true, 0), &settings), None);

        let mut away = Away { locking: true, ..with_password() };
        assert_eq!(away.check(seen(3600, true, 0), &settings), None);
    }

    #[test]
    fn looks_use_the_probes_and_fall_back_to_key_presses() {
        let away =
            Away { probes: Probes::NONE, last_key: Instant::now() - Duration::from_secs(90), ..Default::default() };
        let seen = away.look();
        assert!(seen.idle >= Duration::from_secs(90));
        assert!(!seen.windows_locked && seen.slept.is_none() && !seen.suspended);
    }

    /// Linux: `Instant` stops during sleep, so a night asleep looked like no time at all.
    #[test]
    fn idle_time_includes_sleep_even_when_the_mouse_moves_first() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static ASLEEP: AtomicU64 = AtomicU64::new(0);
        let asleep = || Some(Duration::from_secs(ASLEEP.load(Ordering::SeqCst)));
        let settings = Settings { lock_after_minutes: 15, lock_with_windows: false, ..Default::default() };
        let probes = Probes { slept: asleep, uncounted_sleep: asleep, ..Probes::NONE };
        let mut away = Away { probes, ..with_password() };
        away.here();
        assert_eq!(away.check(away.look(), &settings), None);

        ASLEEP.store(8 * 3600, Ordering::SeqCst);
        away.here();
        assert!(away.look().idle >= Duration::from_secs(8 * 3600), "the night counts");
        assert_eq!(away.check(away.look(), &settings), Some(Why::Idle));
        // Once a check has seen the sleep, a key press counts again.
        away.here();
        assert!(away.look().idle < Duration::from_secs(60));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_says_how_long_it_slept() {
        assert!((Probes::SYSTEM.slept)().is_some());
    }

    #[test]
    fn tick_skew_clamps_to_zero_and_wraps_cleanly() {
        assert_eq!(tick_diff_ms(1_000, 1_001), 0, "1ms negative skew must not wrap to 49.7 days");
        assert_eq!(tick_diff_ms(0, 1), 0, "wraparound negative skew clamps to 0");
        assert_eq!(tick_diff_ms(5_000, 1_000), 4_000);
        assert_eq!(tick_diff_ms(5, u32::MAX - 4), 10, "forward 32-bit wraparound stays accurate");
    }
}
