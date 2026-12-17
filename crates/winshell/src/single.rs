//! Only one Rustle at a time. Two copies would fight over the same mail database.
//!
//! The first copy holds a named mutex for this Windows session and waits on a named
//! event. A second copy finds the mutex taken, sets the event ("show yourself") and
//! stops. Nothing but that one signal goes from one copy to the other: no data, no
//! network port. The `Local\` names only reach programs of the same sign-in session.

/// What [`claim`] found.
pub enum Claim {
    /// We are the only copy. A message arrives on `asks` each time another copy was started.
    First { asks: async_channel::Receiver<()> },
    /// Another copy runs and was asked to show itself.
    Second,
}

const NAME: &str = "Rustle.Mail";

/// Become the one running copy, or else (with `wake`) ask the one that runs to show itself.
/// A start by Windows at sign-in passes `wake: false`: it must not pull a running copy forward.
pub fn claim(wake: bool) -> Claim {
    claim_named(NAME, wake)
}

fn claim_named(name: &str, wake: bool) -> Claim {
    #[cfg(windows)]
    {
        windows_impl::claim(name, wake)
    }
    #[cfg(not(windows))]
    {
        let _ = (name, wake);
        // Elsewhere there is no guard; the channel just never gets a message.
        let (tx, asks) = async_channel::unbounded();
        std::mem::forget(tx);
        Claim::First { asks }
    }
}

/// Release the held single-instance mutex before spawning a restarted copy after an update.
pub fn release() {
    #[cfg(windows)]
    windows_impl::release();
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "mutex and event calls into Win32; each block says why it is safe")]
mod windows_impl {
    use std::sync::Mutex;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0, WIN32_ERROR,
    };
    use windows::Win32::System::Threading::{CreateEventW, CreateMutexW, INFINITE, SetEvent, WaitForSingleObject};
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::HSTRING;

    use super::Claim;

    const ERROR_ACCESS_DENIED_CODE: u32 = 5;

    static HELD_MUTEXES: Mutex<Vec<usize>> = Mutex::new(Vec::new());

    /// A handle closed when dropped; safe to move across threads (only used to wait/signal/close).
    struct Handle(HANDLE);
    // SAFETY: a Win32 mutex/event handle may be used from any thread; it is only waited on or closed.
    unsafe impl Send for Handle {}

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: `self.0` is an owned Win32 handle not closed elsewhere.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub fn release() {
        let handles: Vec<usize> = HELD_MUTEXES.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for raw in handles {
            // SAFETY: each stored raw value came from an owned open mutex handle.
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut _));
            }
        }
    }

    pub fn claim(name: &str, wake: bool) -> Claim {
        let mutex_name = HSTRING::from(format!("Local\\{name}.Instance"));
        let event_name = HSTRING::from(format!("Local\\{name}.Show"));
        // The event comes first (made, or opened when it is there), so a second start that
        // comes in just after the first one can always reach it.
        // SAFETY: no security attributes, and the name is a valid HSTRING that outlives the call.
        let event = match unsafe { CreateEventW(None, false, false, &event_name) } {
            Ok(e) => Handle(e),
            Err(e) if e.code() == WIN32_ERROR(ERROR_ACCESS_DENIED_CODE).to_hresult() => {
                tracing::warn!(error = %e, "single-copy event access denied; treating as second copy");
                return Claim::Second;
            }
            Err(e) => {
                tracing::warn!(error = %e, "a second start can't bring this window back");
                return super::claim_unguarded();
            }
        };
        // SAFETY: as above: no security attributes, and a valid name.
        let mutex = unsafe { CreateMutexW(None, false, &mutex_name) };
        // SAFETY: only reads this thread's last error, right after CreateMutexW set it.
        let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let mutex = match mutex {
            Ok(m) => Handle(m),
            Err(e) if e.code() == WIN32_ERROR(ERROR_ACCESS_DENIED_CODE).to_hresult() => {
                tracing::warn!(error = %e, "single-copy mutex access denied; treating as second copy");
                return Claim::Second;
            }
            Err(e) => {
                tracing::warn!(error = %e, "no single-copy guard; going on without it");
                return super::claim_unguarded();
            }
        };
        if taken {
            if wake {
                wake_first(event.0);
            }
            return Claim::Second;
        }
        // Keep the mutex handle alive for the session; `release()` closes it before restart.
        let raw = mutex.0.0 as usize;
        std::mem::forget(mutex);
        HELD_MUTEXES.lock().unwrap_or_else(|e| e.into_inner()).push(raw);
        let (tx, asks) = async_channel::unbounded();
        let spawned = std::thread::Builder::new().name("single-copy".into()).spawn(move || {
            let event = event;
            loop {
                // SAFETY: the event handle stays open for as long as this copy runs.
                if unsafe { WaitForSingleObject(event.0, INFINITE) } != WAIT_OBJECT_0 {
                    tracing::warn!("stopped waiting for a second start");
                    return;
                }
                tracing::info!("Rustle was started again: showing this copy");
                if tx.send_blocking(()).is_err() {
                    return;
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "a second start can't bring this window back");
        }
        Claim::First { asks }
    }

    fn wake_first(event: HANDLE) {
        // The running copy may bring its window to the front: Windows only allows that
        // to a program the user just started, which is us.
        // SAFETY: plain calls with no pointers; the event handle is open (the caller closes it after).
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
            if let Err(e) = SetEvent(event) {
                tracing::warn!(error = %e, "could not wake the running Rustle");
            }
        }
    }
}

#[cfg(windows)]
fn claim_unguarded() -> Claim {
    let (tx, asks) = async_channel::unbounded();
    std::mem::forget(tx);
    Claim::First { asks }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_second_start_wakes_the_first_and_stops() {
        let name = format!("RustleTest.{}", std::process::id());
        let Claim::First { asks } = claim_named(&name, true) else { panic!("the first copy must be first") };
        assert!(matches!(claim_named(&name, false), Claim::Second));
        assert!(asks.try_recv().is_err(), "a start by Windows does not wake the first copy");
        assert!(matches!(claim_named(&name, true), Claim::Second));
        let woke = std::thread::spawn(move || asks.recv_blocking());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !woke.is_finished() {
            assert!(std::time::Instant::now() < deadline, "the first copy was not woken");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(woke.join().unwrap().is_ok());
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_every_start_is_the_first() {
        assert!(matches!(claim(true), Claim::First { .. }));
        assert!(matches!(claim(true), Claim::First { .. }));
    }
}
