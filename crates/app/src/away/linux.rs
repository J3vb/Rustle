//! Lock when away on Linux: how long the PC slept (from the kernel), and whether the screen
//! is locked (logind's `LockedHint`, which GNOME and KDE set).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tracing::warn;

/// How often the screen lock is asked for.
const ASK_EVERY: Duration = Duration::from_secs(1);

/// Seconds since boot, sleep included.
fn up() -> Option<Duration> {
    let text = std::fs::read_to_string("/proc/uptime").ok()?;
    Duration::try_from_secs_f64(text.split_whitespace().next()?.parse().ok()?).ok()
}

/// Time asleep since the first call: the time since boot runs on during sleep, `Instant`
/// does not.
pub fn time_asleep() -> Option<Duration> {
    static FIRST: OnceLock<Option<(Duration, Instant)>> = OnceLock::new();
    let (up_then, then) = (*FIRST.get_or_init(|| Some((up()?, Instant::now()))))?;
    Some(up()?.saturating_sub(up_then).saturating_sub(then.elapsed()))
}

/// Is the screen locked? Asked on a thread of its own, so the window never waits for the
/// system bus; the first call starts it.
pub fn screen_locked() -> bool {
    static LOCKED: AtomicBool = AtomicBool::new(false);
    static WATCH: OnceLock<()> = OnceLock::new();
    WATCH.get_or_init(|| {
        let started = std::thread::Builder::new().name("screen-lock".into()).spawn(|| watch(&LOCKED));
        if let Err(e) = started {
            warn!(error = %e, "cannot watch the screen lock");
        }
    });
    LOCKED.load(Ordering::Relaxed)
}

fn watch(locked: &AtomicBool) {
    let bus = match zbus::blocking::Connection::system() {
        Ok(bus) => bus,
        Err(e) => return warn!(error = %e, "no system bus; Rustle cannot lock with the screen"),
    };
    let mut told = false;
    loop {
        match locked_hint(&bus) {
            Ok(now) => locked.store(now, Ordering::Relaxed),
            Err(e) => {
                locked.store(false, Ordering::Relaxed);
                if !std::mem::replace(&mut told, true) {
                    warn!(error = %e, "logind did not say whether the screen is locked");
                }
            }
        }
        std::thread::sleep(ASK_EVERY);
    }
}

/// `auto` is the session Rustle is in, or the user's desktop session when it was started
/// outside one.
fn locked_hint(bus: &zbus::blocking::Connection) -> zbus::Result<bool> {
    let reply = bus.call_method(
        Some("org.freedesktop.login1"),
        "/org/freedesktop/login1/session/auto",
        Some("org.freedesktop.DBus.Properties"),
        "Get",
        &("org.freedesktop.login1.Session", "LockedHint"),
    )?;
    let value: zbus::zvariant::OwnedValue = reply.body().deserialize()?;
    Ok(bool::try_from(value)?)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use zbus::blocking::connection::Builder;

    use super::*;

    struct Session(bool);

    #[zbus::interface(name = "org.freedesktop.login1.Session")]
    impl Session {
        #[zbus(property)]
        fn locked_hint(&self) -> bool {
            self.0
        }
    }

    #[test]
    fn the_screen_lock_is_read_from_logind() {
        for locked in [true, false] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let guid = zbus::Guid::generate();
            let logind = std::thread::spawn(move || {
                Builder::async_io_unix_stream(theirs)
                    .server(guid)
                    .unwrap()
                    .p2p()
                    .serve_at("/org/freedesktop/login1/session/auto", Session(locked))
                    .unwrap()
                    .build()
                    .unwrap()
            });
            let bus = Builder::async_io_unix_stream(ours).p2p().build().unwrap();
            let _logind = logind.join().unwrap();
            assert_eq!(locked_hint(&bus).unwrap(), locked);
        }
    }
}
