//! Rustle's icon in the notification area (the tray): a click shows the window, the
//! right-click menu has Open and Quit. With it, closing the window can keep Rustle
//! running, so new mail and reminders still come in.

use raw_window_handle::RawWindowHandle;

/// What the user did with the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    Quit,
    /// Explorer did not accept the icon on startup or after a taskbar restart.
    Lost,
}

/// The tray icon. It goes away when this is dropped.
pub struct Tray {
    #[cfg(windows)]
    inner: windows_impl::Icon,
}

impl Tray {
    /// `None` where there is no tray.
    pub fn new(tooltip: &str) -> Option<(Self, async_channel::Receiver<TrayEvent>)> {
        #[cfg(windows)]
        {
            let (inner, events) = windows_impl::Icon::new(tooltip)?;
            Some((Self { inner }, events))
        }
        #[cfg(not(windows))]
        {
            let _ = tooltip;
            None
        }
    }

    /// A live message window alone does not mean Explorer accepted the icon.
    pub fn is_registered(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.is_registered()
        }
        #[cfg(not(windows))]
        false
    }

    /// Try the lost icon again. True when no more attempts are needed.
    pub fn retry_registration(&self) -> bool {
        #[cfg(windows)]
        {
            self.inner.retry_registration()
        }
        #[cfg(not(windows))]
        true
    }

    /// The text shown when the mouse rests on the icon.
    pub fn set_tooltip(&self, text: &str) {
        #[cfg(windows)]
        self.inner.set_tooltip(text);
        #[cfg(not(windows))]
        let _ = text;
    }
}

/// Explorer (maybe) discarded its icons: it restarted, or the main screen's scaling
/// changed. If it refuses the replacement, rescue any hidden window and disable
/// close-to-tray immediately, before the next GPUI event.
#[cfg(any(windows, test))]
fn restore_icon(registered: &std::cell::Cell<bool>, add: impl FnOnce() -> bool, send: impl FnOnce(TrayEvent)) {
    registered.set(false);
    if add() {
        registered.set(true);
        tracing::info!("taskbar announced itself: tray icon added again");
    } else {
        tracing::warn!("the taskbar did not take the tray icon back");
        send(TrayEvent::Lost);
    }
}

/// One request to Windows about the icon.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconCall {
    Delete,
    Add,
    SetVersion,
}

/// Put the icon in the tray. `None`: Windows refused it. Else: whether it took version 4.
#[cfg(any(windows, test))]
fn add_icon(mut call: impl FnMut(IconCall) -> bool) -> Option<bool> {
    // Windows refuses to add an icon that is there already, and it can be: TaskbarCreated
    // also comes when the main screen's scaling changes. So take it away first (this
    // fails harmlessly when there is none).
    let _ = call(IconCall::Delete);
    if !call(IconCall::Add) {
        return None;
    }
    Some(call(IconCall::SetVersion))
}

/// The tooltip: the app's name and the unread mail.
pub fn tooltip(unread: u32) -> String {
    match unread {
        0 => "Rustle".into(),
        1 => "Rustle: 1 unread mail".into(),
        n => format!("Rustle: {n} unread mails"),
    }
}

/// Hide a window completely (also from the taskbar). False where that can't be done.
pub fn hide_window(window: RawWindowHandle) -> bool {
    #[cfg(windows)]
    {
        windows_impl::show(window, false).is_some()
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        false
    }
}

static SUSPENDED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True once if Windows told the hidden tray window it suspended or resumed since the last check.
/// Catches Modern Standby sleep transitions that interrupt-time deltas can miss.
pub fn take_suspended() -> bool {
    SUSPENDED.swap(false, std::sync::atomic::Ordering::SeqCst)
}

/// Encode `text` into a null-terminated UTF-16 slice without splitting a surrogate pair.
#[cfg(any(windows, test))]
fn copy_tooltip(text: &str, buf: &mut [u16]) {
    buf.fill(0);
    let max = buf.len().saturating_sub(1);
    if max == 0 {
        return;
    }
    let mut len = 0;
    for unit in text.encode_utf16().take(max) {
        buf[len] = unit;
        len += 1;
    }
    if len == max && (0xD800..=0xDBFF).contains(&buf[len - 1]) {
        buf[len - 1] = 0;
    }
}

/// Windows can stop drawing a minimized window before its last move is reported.
#[cfg(windows)]
pub fn is_minimized(window: RawWindowHandle) -> bool {
    windows_impl::is_minimized(window)
}

/// Show a window that [`hide_window`] hid (and make it the active one). The show is
/// posted, not done at once. True when the window was hidden and not minimized: then
/// it is shown, and draws again, only after this.
pub fn show_window(window: RawWindowHandle) -> bool {
    #[cfg(windows)]
    {
        windows_impl::show(window, true) == Some((false, false))
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        false
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "tray icon and window calls into Win32; each block says why it is safe")]
mod windows_impl {
    use std::cell::{Cell, RefCell};

    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{
        HPOWERNOTIFY, RegisterSuspendResumeNotification, UnregisterSuspendResumeNotification,
    };
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
        NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DestroyMenu,
        DestroyWindow, GetCursorPos, HICON, IDI_APPLICATION, IsIconic, IsWindowVisible, LoadIconW, MF_SEPARATOR,
        MF_STRING, PostMessageW, RegisterClassW, RegisterWindowMessageW, SHOW_WINDOW_CMD, SW_HIDE, SW_SHOW,
        SetForegroundWindow, ShowWindowAsync, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_EX_STYLE, WM_APP,
        WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
    };
    use windows::core::{PCWSTR, w};

    use super::{IconCall, TrayEvent, copy_tooltip};

    const CALLBACK: u32 = WM_APP + 1;
    const ICON_ID: u32 = 1;
    const MENU_OPEN: usize = 1;
    const MENU_QUIT: usize = 2;
    /// Enter or space on the icon (NIN_SELECT | NINF_KEY).
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
    const WM_POWERBROADCAST: u32 = 0x0218;
    const PBT_APMSUSPEND: usize = 4;
    const PBT_APMRESUMESUSPEND: usize = 7;
    const PBT_APMRESUMEAUTOMATIC: usize = 18;
    const SW_RESTORE: SHOW_WINDOW_CMD = SHOW_WINDOW_CMD(9);

    thread_local! {
        /// Where the tray window's messages go, tagged with a monotonic icon id.
        static EVENTS: RefCell<Option<(u64, async_channel::Sender<TrayEvent>)>> = const { RefCell::new(None) };
        static NEXT_ID: Cell<u64> = const { Cell::new(1) };
        static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
        static REGISTERED: Cell<bool> = const { Cell::new(false) };
        static TIP: RefCell<String> = const { RefCell::new(String::new()) };
        /// True when `NIM_SETVERSION(NOTIFYICON_VERSION_4)` succeeded (uses `NIN_SELECT` and `WM_CONTEXTMENU`).
        static V4_ACTIVE: Cell<bool> = const { Cell::new(false) };
        /// Reentrancy guard while modal `TrackPopupMenu` is open.
        static MENU_OPEN_NOW: Cell<bool> = const { Cell::new(false) };
    }

    pub struct Icon {
        hwnd: HWND,
        id: u64,
        power_notify: Option<HPOWERNOTIFY>,
    }

    impl Icon {
        pub fn new(tooltip: &str) -> Option<(Self, async_channel::Receiver<TrayEvent>)> {
            // SAFETY: the class and window names are static wide strings, the window procedure is
            // ours and lives for the whole program, and every handle used is checked first.
            unsafe {
                let instance = GetModuleHandleW(None).ok()?;
                let class = w!("RustleTrayWindow");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance.into(),
                    lpszClassName: class,
                    ..Default::default()
                };
                // Fails harmlessly when the class is there already.
                RegisterClassW(&wc);
                // A window that is never shown, only there to get the tray's messages.
                let hwnd = match CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!("Rustle tray"),
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                ) {
                    Ok(hwnd) => hwnd,
                    Err(e) => {
                        tracing::warn!(error = %e, "no tray icon");
                        return None;
                    }
                };
                // Modern Standby (S0ix) laptops do not broadcast WM_POWERBROADCAST to top-level
                // windows unless explicitly registered via RegisterSuspendResumeNotification.
                let power_notify = match RegisterSuspendResumeNotification(HANDLE(hwnd.0), DEVICE_NOTIFY_WINDOW_HANDLE)
                {
                    Ok(handle) => Some(handle),
                    Err(e) => {
                        tracing::warn!(error = %e, "could not register for Modern Standby notifications");
                        None
                    }
                };
                TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
                let id = NEXT_ID.with(|next| {
                    let cur = next.get();
                    next.set(cur.wrapping_add(1));
                    cur
                });
                let (tx, rx) = async_channel::unbounded();
                EVENTS.with(|e| *e.borrow_mut() = Some((id, tx)));
                TIP.with(|t| *t.borrow_mut() = tooltip.to_string());
                let icon = Self { hwnd, id, power_notify };
                REGISTERED.set(add(hwnd));
                if REGISTERED.get() {
                    tracing::info!("tray icon shown");
                } else {
                    // Explorer can still be starting at sign-in. Keep the window for retries.
                    tracing::warn!("waiting for the tray to accept the icon");
                    send(TrayEvent::Lost);
                }
                Some((icon, rx))
            }
        }

        fn current(&self) -> bool {
            EVENTS.with_borrow(|slot| slot.as_ref().is_some_and(|(id, _)| *id == self.id))
        }

        pub fn is_registered(&self) -> bool {
            REGISTERED.get() && self.current()
        }

        pub fn retry_registration(&self) -> bool {
            // Another TaskbarCreated may already have restored it, or this window was replaced.
            if REGISTERED.get() || !self.current() {
                return true;
            }
            if !add(self.hwnd) {
                return false;
            }
            REGISTERED.set(true);
            tracing::info!("tray icon added after waiting for the taskbar");
            true
        }

        pub fn set_tooltip(&self, text: &str) {
            TIP.with(|t| *t.borrow_mut() = text.to_string());
            let mut data = data(self.hwnd);
            data.uFlags = NIF_TIP | NIF_SHOWTIP;
            // SAFETY: `data` is a filled-in NOTIFYICONDATAW for our own window, alive during the call.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }

    impl Drop for Icon {
        fn drop(&mut self) {
            // SAFETY: `power_notify`, `data(self.hwnd)`, and `self.hwnd` are owned by this icon
            // and are not used again after this.
            unsafe {
                if let Some(notify) = self.power_notify.take() {
                    let _ = UnregisterSuspendResumeNotification(notify);
                }
                let _ = Shell_NotifyIconW(NIM_DELETE, &data(self.hwnd));
                let _ = DestroyWindow(self.hwnd);
            }
            EVENTS.with(|e| {
                let mut slot = e.borrow_mut();
                if slot.as_ref().is_some_and(|(id, _)| *id == self.id) {
                    REGISTERED.set(false);
                    *slot = None;
                }
            });
        }
    }

    /// The icon's data with the current tooltip (cut to what Windows takes).
    fn data(hwnd: HWND) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uCallbackMessage: CALLBACK,
            ..Default::default()
        };
        TIP.with(|t| copy_tooltip(&t.borrow(), &mut data.szTip));
        data
    }

    fn app_icon() -> HICON {
        // SAFETY: resource 1 and IDI_APPLICATION are ids Windows knows how to look up; nothing is freed.
        unsafe {
            let instance = GetModuleHandleW(None).ok();
            // Resource 1 is Rustle's icon (crates/app/build.rs).
            instance
                .and_then(|i| LoadIconW(Some(i.into()), PCWSTR(1 as _)).ok())
                .or_else(|| LoadIconW(None, IDI_APPLICATION).ok())
                .unwrap_or_default()
        }
    }

    fn add(hwnd: HWND) -> bool {
        let mut nid = data(hwnd);
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        nid.hIcon = app_icon();
        let mut version = nid;
        version.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let added = super::add_icon(|call| {
            let (message, data) = match call {
                IconCall::Delete => (NIM_DELETE, &nid),
                IconCall::Add => (NIM_ADD, &nid),
                IconCall::SetVersion => (NIM_SETVERSION, &version),
            };
            // SAFETY: `data` is a filled-in NOTIFYICONDATAW for our own window, alive during the call.
            unsafe { Shell_NotifyIconW(message, data).as_bool() }
        });
        let Some(v4) = added else { return false };
        V4_ACTIVE.set(v4);
        if v4 {
            let mut tip = data(hwnd);
            tip.uFlags = NIF_TIP | NIF_SHOWTIP;
            // SAFETY: as above.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &tip);
            }
        }
        true
    }

    fn send(event: TrayEvent) {
        EVENTS.with(|e| {
            if let Some((_, tx)) = e.borrow().as_ref() {
                let _ = tx.try_send(event);
            }
        });
    }

    fn menu(hwnd: HWND, anchor: Option<POINT>) {
        struct MenuGuard;
        impl Drop for MenuGuard {
            fn drop(&mut self) {
                MENU_OPEN_NOW.set(false);
            }
        }
        if MENU_OPEN_NOW.replace(true) {
            return;
        }
        let _guard = MenuGuard;
        // SAFETY: the menu is made, shown and destroyed here; its texts are static wide strings, and
        // `at` lives on the stack for the call that fills it.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open Rustle"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit Rustle"));
            let at = anchor.unwrap_or_else(|| {
                let mut at = POINT::default();
                let _ = GetCursorPos(&mut at);
                at
            });
            // Without this the menu does not close when the user clicks elsewhere.
            let _ = SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            match chosen.0 as usize {
                MENU_OPEN => send(TrayEvent::Show),
                MENU_QUIT => send(TrayEvent::Quit),
                _ => {}
            }
        }
    }

    fn handle_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        if msg == CALLBACK {
            // Version 4 puts the event in the low word of lparam and anchor coordinates in wparam.
            let event = (lparam.0 as u32) & 0xffff;
            if V4_ACTIVE.get() {
                let x = i32::from(wparam.0 as u16 as i16);
                let y = i32::from((wparam.0 >> 16) as u16 as i16);
                let anchor = (x != 0 || y != 0).then_some(POINT { x, y });
                match event {
                    x if x == NIN_SELECT || x == NIN_KEYSELECT => send(TrayEvent::Show),
                    WM_CONTEXTMENU => menu(hwnd, anchor),
                    _ => {}
                }
            } else {
                match event {
                    WM_LBUTTONUP => send(TrayEvent::Show),
                    WM_RBUTTONUP | WM_CONTEXTMENU => menu(hwnd, None),
                    _ => {}
                }
            }
            return Some(LRESULT(0));
        }
        if msg == WM_POWERBROADCAST
            && matches!(wparam.0, PBT_APMSUSPEND | PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC)
        {
            super::SUSPENDED.store(true, std::sync::atomic::Ordering::SeqCst);
            return Some(LRESULT(1));
        }
        if msg != 0 && msg == TASKBAR_CREATED.get() {
            REGISTERED.with(|registered| super::restore_icon(registered, || add(hwnd), send));
            return Some(LRESULT(0));
        }
        None
    }

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let handled =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle_message(hwnd, msg, wparam, lparam)));
        match handled {
            Ok(Some(res)) => res,
            Ok(None) => {
                // SAFETY: hands Windows' own message back to its default handler unchanged.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            Err(_) => {
                tracing::error!(msg, "panic inside tray window procedure");
                LRESULT(0)
            }
        }
    }

    pub fn is_minimized(window: RawWindowHandle) -> bool {
        let RawWindowHandle::Win32(handle) = window else { return false };
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        // SAFETY: IsIconic only queries the supplied window handle and retains nothing.
        unsafe { IsIconic(hwnd).as_bool() }
    }

    /// Whether the window was visible before, and whether it is minimized; `None` when
    /// it is not a Windows window.
    pub fn show(window: RawWindowHandle, visible: bool) -> Option<(bool, bool)> {
        let RawWindowHandle::Win32(handle) = window else { return None };
        let hwnd = HWND(handle.hwnd.get() as *mut _);
        // Async: the window's own messages (shown, moved, active) come once GPUI is free for
        // them. With ShowWindow they came in the middle of this call, while GPUI was busy with
        // it, and were dropped ("RefCell already borrowed").
        // No "is it visible already?" check: a hide still on its way would make a show
        // right after it look needless. Showing a shown window (or hiding a hidden one) is
        // harmless.
        // SAFETY: GPUI gives the handle of its own live window; showing or hiding it frees nothing.
        unsafe {
            let (was_visible, minimized) = (IsWindowVisible(hwnd).as_bool(), IsIconic(hwnd).as_bool());
            let cmd = if !visible {
                SW_HIDE
            } else if minimized {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindowAsync(hwnd, cmd);
            Some((was_visible, minimized))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_re_registration_disables_hiding_and_recovers_the_window() {
        let registered = std::cell::Cell::new(true);
        let mut events = Vec::new();
        restore_icon(&registered, || false, |event| events.push(event));
        assert!(!registered.get());
        assert_eq!(events, [TrayEvent::Lost]);
        restore_icon(&registered, || true, |event| events.push(event));
        assert!(registered.get());
        assert_eq!(events, [TrayEvent::Lost]);
    }

    /// Windows also sends TaskbarCreated when the main screen's scaling changes. The
    /// icon is still there then, and Windows refuses to add the same icon twice.
    #[test]
    fn a_new_taskbar_message_for_an_icon_that_is_still_there_keeps_it() {
        let there = std::cell::Cell::new(true);
        let shell = |call| match call {
            IconCall::Delete => there.replace(false),
            IconCall::Add => !there.replace(true),
            IconCall::SetVersion => there.get(),
        };
        let registered = std::cell::Cell::new(true);
        let mut events = Vec::new();
        restore_icon(&registered, || add_icon(shell).is_some(), |event| events.push(event));
        assert!(registered.get(), "closing the window must still hide it to the tray");
        assert_eq!(events, [], "the hidden window must not pop up");
        assert!(there.get());
    }

    #[test]
    fn the_tooltip_counts_unread_mail() {
        assert_eq!(tooltip(0), "Rustle");
        assert_eq!(tooltip(1), "Rustle: 1 unread mail");
        assert_eq!(tooltip(12), "Rustle: 12 unread mails");
    }

    #[test]
    fn copy_tooltip_never_splits_a_surrogate_pair() {
        let text = format!("{}😀tail", "a".repeat(126));
        let mut buf = [0u16; 128];
        copy_tooltip(&text, &mut buf);
        assert_eq!(buf[126], 0, "high surrogate at index 126 must be dropped");
        assert_eq!(buf[127], 0, "buffer must stay null-terminated");
        assert_eq!(String::from_utf16(&buf[..126]).unwrap(), "a".repeat(126));
    }
}
