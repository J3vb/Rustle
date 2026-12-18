//! COM apartment setup for worker threads (spell checker, voice, taskbar button).
//!
//! Without its own COM set-up, a thread can still make COM objects while some other
//! thread happens to hold the shared (multi-threaded) apartment open, such as the
//! virus check's thread. When that thread ends, the objects die under us and the next
//! call crashes. Each worker thread therefore joins COM itself and balances it with
//! `CoUninitialize` via [`ComGuard`] after its COM objects have dropped.

/// Calls `CoUninitialize` on drop when `CoInitializeEx` returned `S_OK` or `S_FALSE`.
/// Bind this before creating COM objects so reverse drop order releases them first.
pub(crate) struct ComGuard {
    uninit: bool,
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            // SAFETY: balances the successful `CoInitializeEx` on this same thread, after
            // all COM objects bound later in the same scope have been dropped.
            #[expect(unsafe_code, reason = "balances CoInitializeEx on this thread")]
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// Join COM in a single-threaded apartment (STA) on this worker thread.
pub(crate) fn init_sta() -> ComGuard {
    // SAFETY: plain call with no pointers; balanced by `ComGuard::drop` if `is_ok()`.
    #[expect(unsafe_code, reason = "joins COM STA on this thread")]
    let joined = unsafe {
        windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED)
    };
    if joined.is_ok() {
        tracing::debug!(result = ?joined, "COM (STA) on this worker thread");
        ComGuard { uninit: true }
    } else if joined == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
        tracing::debug!(result = ?joined, "COM already initialized in another mode");
        ComGuard { uninit: false }
    } else {
        tracing::warn!(result = ?joined, "CoInitializeEx (STA) failed on worker thread");
        ComGuard { uninit: false }
    }
}

/// Join COM in the shared multi-threaded apartment (MTA) on this worker thread.
pub(crate) fn init_mta() -> ComGuard {
    // SAFETY: plain call with no pointers; balanced by `ComGuard::drop` if `is_ok()`.
    #[expect(unsafe_code, reason = "joins COM MTA on this thread")]
    let joined =
        unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
    if joined.is_ok() {
        tracing::debug!(result = ?joined, "COM (MTA) on this worker thread");
        ComGuard { uninit: true }
    } else if joined == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
        tracing::debug!(result = ?joined, "COM already initialized in another mode");
        ComGuard { uninit: false }
    } else {
        tracing::warn!(result = ?joined, "CoInitializeEx (MTA) failed on worker thread");
        ComGuard { uninit: false }
    }
}
