//! Only one Rustle at a time. Two copies would fight over the same mail database.
//!
//! The first copy holds a named mutex for this Windows session and waits on a named
//! event. A second copy finds the mutex taken, sets the event ("show yourself") and
//! stops. Nothing but that one signal goes from one copy to the other: no data, no
//! network port. The `Local\` names only reach programs of the same sign-in session.
//! Linux does the same with a lock file and a socket (`single/unix.rs`).

#[cfg(target_os = "linux")]
mod unix;

/// What [`claim`] found.
pub enum Claim {
    /// We are the only copy. A message arrives on `asks` each time another copy was started.
    First { asks: async_channel::Receiver<()> },
    /// Another copy runs and was asked to show itself.
    Second,
}

pub const NAME: &str = "Rustle.Mail";

/// Guard the interval before the normal instance mutex can be acquired.
/// An extra start from Explorer must not enter the outbox while the
/// updater's child waits for its parent to finish a send.
#[cfg(windows)]
pub use windows_impl::reserve_start;

/// Become the one running copy, or else (with `wake`) ask the one that runs to show itself.
/// A start by Windows at sign-in passes `wake: false`: it must not pull a running copy forward.
pub fn claim(wake: bool) -> Claim {
    claim_named(NAME, wake)
}

/// Use a separate Windows mutex and event, e.g. for an isolated test instance.
pub fn claim_named(name: &str, wake: bool) -> Claim {
    #[cfg(windows)]
    {
        windows_impl::claim(name, wake)
    }
    #[cfg(target_os = "linux")]
    {
        unix::claim(name, wake)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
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
    #[cfg(target_os = "linux")]
    unix::release();
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "mutex and event calls into Win32; each block says why it is safe")]
mod windows_impl {
    use std::sync::{Arc, Mutex};

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0, WIN32_ERROR,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForMultipleObjects,
    };
    use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
    use windows::core::{HSTRING, PCWSTR};

    use super::Claim;

    const ERROR_ACCESS_DENIED_CODE: u32 = 5;
    const ERROR_INVALID_HANDLE_CODE: u32 = 6;

    /// A handle closed when dropped; safe to move/share across threads (kernel handle only waited/signaled/closed).
    struct Handle(HANDLE);
    // SAFETY: Win32 mutex/event handles are thread-safe kernel objects; Handle closes only on final Drop.
    unsafe impl Send for Handle {}
    // SAFETY: Win32 event/mutex handles may be waited on or signaled concurrently; closed only on final Drop.
    unsafe impl Sync for Handle {}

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

    struct HeldInstance {
        _mutex: Handle,
        stop_event: Option<Arc<Handle>>,
        waiter: Option<std::thread::JoinHandle<()>>,
    }

    static HELD_INSTANCES: Mutex<Vec<HeldInstance>> = Mutex::new(Vec::new());

    fn is_taken_error(err: &windows::core::Error) -> bool {
        err.code() == WIN32_ERROR(ERROR_ACCESS_DENIED_CODE).to_hresult()
            || err.code() == WIN32_ERROR(ERROR_INVALID_HANDLE_CODE).to_hresult()
    }

    pub fn release() {
        let held: Vec<HeldInstance> = HELD_INSTANCES.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        for mut instance in held {
            if let Some(stop) = instance.stop_event.as_ref() {
                // SAFETY: `stop.0` is an open Win32 manual-reset event owned by `Arc<Handle>`.
                unsafe {
                    let _ = SetEvent(stop.0);
                }
            }
            if let Some(waiter) = instance.waiter.take() {
                let _ = waiter.join();
            }
            // Dropping `instance` closes `_mutex` only after the waiter thread has stopped.
            drop(instance);
        }
    }

    pub struct StartupGuard {
        _mutex: Handle,
    }

    pub fn reserve_start(name: &str) -> windows::core::Result<Option<StartupGuard>> {
        // An Explorer start can get here just before the real updater child.
        // Give that short check time to finish, but never block another launch
        // indefinitely behind a retry dialog or a pending send.
        let since = std::time::Instant::now();
        reserve_with_retry(name, || {
            if since.elapsed() >= std::time::Duration::from_secs(2) {
                tracing::info!("another launch is still checking the previous instance");
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            true
        })
    }

    fn reserve_with_retry(name: &str, mut retry: impl FnMut() -> bool) -> windows::core::Result<Option<StartupGuard>> {
        loop {
            if let Some(guard) = try_reserve(name)? {
                return Ok(Some(guard));
            }
            if !retry() {
                return Ok(None);
            }
        }
    }

    fn try_reserve(name: &str) -> windows::core::Result<Option<StartupGuard>> {
        let start = HSTRING::from(format!("Local\\{name}.Starting"));
        // SAFETY: the name remains valid throughout the call. Only a new handle is owned.
        let guard = Handle(unsafe { CreateMutexW(None, false, &start) }?);
        // SAFETY: read the calling thread's status immediately after CreateMutexW.
        let busy = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        Ok((!busy).then_some(StartupGuard { _mutex: guard }))
    }

    fn open_wake_event(name: &HSTRING) -> windows::core::Result<Handle> {
        // Only the mutex owner may create the event. Otherwise it can mistake a wake attempt for a closing copy.
        // SAFETY: the name remains valid throughout the call. Handle owns the returned event.
        unsafe { OpenEventW(EVENT_MODIFY_STATE, false, name) }.map(Handle)
    }

    pub fn claim(name: &str, wake: bool) -> Claim {
        let mutex_name = HSTRING::from(format!("Local\\{name}.Instance"));
        let event_name = HSTRING::from(format!("Local\\{name}.Show"));
        // Acquire the mutex first so an event failure never lets two copies share the database.
        // SAFETY: no security attributes, and `mutex_name` is a valid HSTRING that outlives the call.
        let mutex = unsafe { CreateMutexW(None, false, &mutex_name) };
        // SAFETY: only reads this thread's last error, right after CreateMutexW set it.
        let taken = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let mutex = match mutex {
            Ok(m) => Handle(m),
            Err(e) if is_taken_error(&e) => {
                tracing::warn!(error = %e, "single-copy mutex unavailable; treating as second copy");
                return Claim::Second;
            }
            Err(e) => {
                tracing::warn!(error = %e, "no single-copy guard; going on without it");
                return super::claim_unguarded();
            }
        };
        if taken {
            if wake {
                match open_wake_event(&event_name) {
                    Ok(event) => wake_first(event.0),
                    Err(e) => tracing::warn!(error = %e, "could not open wake event for running Rustle"),
                }
            }
            return Claim::Second;
        }

        // We own the single-instance mutex; now set up the wake event and stoppable waiter thread.
        // SAFETY: `event_name` is a valid HSTRING; anonymous stop event uses a null name.
        let wake_event = unsafe { CreateEventW(None, false, false, &event_name) }.map(Handle);
        // SAFETY: this reads the status of CreateEventW on this thread.
        let existing_event = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        // 0.2.0 released the mutex but kept its wake thread alive during
        // shutdown. A manual launch before its child starts, or after the
        // user cancelled that child, must leave the outbox alone too.
        if wake_event.is_ok() && existing_event {
            tracing::info!("the previous instance is still closing");
            return Claim::Second;
        }
        // SAFETY: plain anonymous manual-reset event with no security attributes.
        let stop_event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map(|h| Arc::new(Handle(h)));
        let (tx, asks) = async_channel::bounded(1);

        let (stop_slot, waiter) = match (wake_event, stop_event) {
            (Ok(wake_event), Ok(stop_event)) => {
                let stop_for_thread = Arc::clone(&stop_event);
                let spawned = std::thread::Builder::new().name("single-copy".into()).spawn(move || {
                    let wake_event = wake_event;
                    let handles = [wake_event.0, stop_for_thread.0];
                    loop {
                        // SAFETY: both handles stay open for the entire lifetime of this thread.
                        let res = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                        if res == WAIT_OBJECT_0 {
                            tracing::info!("Rustle was started again: showing this copy");
                            match tx.try_send(()) {
                                Ok(()) | Err(async_channel::TrySendError::Full(())) => {}
                                Err(async_channel::TrySendError::Closed(())) => return,
                            }
                        } else {
                            return;
                        }
                    }
                });
                match spawned {
                    Ok(handle) => (Some(stop_event), Some(handle)),
                    Err(e) => {
                        tracing::warn!(error = %e, "a second start can't bring this window back");
                        (None, None)
                    }
                }
            }
            (Err(e), _) | (_, Err(e)) => {
                tracing::warn!(error = %e, "a second start can't bring this window back");
                (None, None)
            }
        };

        HELD_INSTANCES.lock().unwrap_or_else(|e| e.into_inner()).push(HeldInstance {
            _mutex: mutex,
            stop_event: stop_slot,
            waiter,
        });
        Claim::First { asks }
    }

    #[test]
    fn replacement_can_still_start_after_an_overlapping_explorer_check() {
        let name = format!("RustleStartTest.{}", std::process::id());
        let mut explorer = Some(try_reserve(&name).unwrap().unwrap());
        let child = reserve_with_retry(&name, || explorer.take().is_some()).unwrap().unwrap();
        assert!(explorer.is_none());
        assert!(reserve_with_retry(&name, || false).unwrap().is_none());
        drop(child);
        assert!(try_reserve(&name).unwrap().is_some());
    }

    #[test]
    fn a_second_start_cannot_create_the_owners_wake_event() {
        let name = format!("RustleStartingTest.{}", std::process::id());
        let mutex_name = HSTRING::from(format!("Local\\{name}.Instance"));
        let event_name = HSTRING::from(format!("Local\\{name}.Show"));
        // SAFETY: the name stays valid. The local guard owns the first copy's mutex.
        let _owner = Handle(unsafe { CreateMutexW(None, false, &mutex_name) }.unwrap());
        assert!(matches!(super::claim_named(&name, true), Claim::Second));

        // Pause another wake attempt before it drops its handle, while the owner starts.
        let _pending_wake = open_wake_event(&event_name);
        // SAFETY: the name stays valid and the local guard closes the event on return.
        let _event = Handle(unsafe { CreateEventW(None, false, false, &event_name) }.unwrap());
        // SAFETY: read the calling thread's status immediately after CreateEventW.
        let status = unsafe { GetLastError() };
        assert_ne!(status, ERROR_ALREADY_EXISTS, "the owner would exit as a second copy");
    }

    #[test]
    fn a_manual_launch_cannot_pass_the_wake_event_held_by_a_closing_copy() {
        let name = format!("RustleClosingTest.{}", std::process::id());
        let event_name = HSTRING::from(format!("Local\\{name}.Show"));
        // SAFETY: the name remains valid. The local handle is closed on return.
        let _closing = Handle(unsafe { CreateEventW(None, false, false, &event_name) }.unwrap());
        for wake in [false, true] {
            assert!(matches!(claim(&name, wake), Claim::Second));
        }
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
    let (tx, asks) = async_channel::bounded(1);
    std::mem::forget(tx);
    Claim::First { asks }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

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
        release();
        assert!(matches!(claim_named(&name, false), Claim::First { .. }), "release frees the mutex and waiter");
        release();
    }
}
