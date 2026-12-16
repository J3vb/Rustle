//! COM for the thread that makes a voice or a spell checker.
//!
//! Without its own COM set-up, a thread can still make COM objects while some other
//! thread happens to hold the shared (multi-threaded) apartment open, such as the
//! virus check's thread. When that thread ends, the objects die under us and the next
//! call crashes. So each thread that makes one first joins COM itself, and never leaves:
//! the objects are kept per thread and may be freed at its very end.

thread_local! {
    static JOINED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Make sure this thread has COM. Cheap after the first call on a thread.
pub(crate) fn ensure() {
    if JOINED.get() {
        return;
    }
    JOINED.set(true);
    // SAFETY: plain call with no pointers. It is never undone on purpose (see above).
    // A thread that already has COM in another mode answers RPC_E_CHANGED_MODE,
    // which is fine: it has COM.
    #[expect(unsafe_code, reason = "joins COM on this thread")]
    let joined = unsafe {
        windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_APARTMENTTHREADED)
    };
    tracing::debug!(result = ?joined, "COM on this thread");
}
