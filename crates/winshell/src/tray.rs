//! Rustle's icon in the notification area (the tray): a click shows the window, the
//! right-click menu has Open and Quit. With it, closing the window can keep Rustle
//! running, so new mail and reminders still come in.

use raw_window_handle::RawWindowHandle;

/// What the user did with the tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    Quit,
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

    /// The text shown when the mouse rests on the icon.
    pub fn set_tooltip(&self, text: &str) {
        #[cfg(windows)]
        self.inner.set_tooltip(text);
        #[cfg(not(windows))]
        let _ = text;
    }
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
    use std::cell::RefCell;

    use raw_window_handle::RawWindowHandle;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
        NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, GetCursorPos, HICON,
        IDI_APPLICATION, IsIconic, IsWindowVisible, LoadIconW, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassW,
        RegisterWindowMessageW, SW_HIDE, SW_SHOW, SetForegroundWindow, ShowWindowAsync, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenu, WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NULL, WNDCLASSW, WS_OVERLAPPED,
    };
    use windows::core::{PCWSTR, w};

    use super::TrayEvent;

    const CALLBACK: u32 = WM_APP + 1;
    const ICON_ID: u32 = 1;
    const MENU_OPEN: usize = 1;
    const MENU_QUIT: usize = 2;
    /// Enter or space on the icon (NIN_SELECT | NINF_KEY).
    const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

    thread_local! {
        /// Where the tray window's messages go. One tray per program.
        static EVENTS: RefCell<Option<async_channel::Sender<TrayEvent>>> = const { RefCell::new(None) };
        static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
        static TIP: RefCell<String> = const { RefCell::new(String::new()) };
    }

    pub struct Icon {
        hwnd: HWND,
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
                TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
                let (tx, rx) = async_channel::unbounded();
                EVENTS.with(|e| *e.borrow_mut() = Some(tx));
                TIP.with(|t| *t.borrow_mut() = tooltip.to_string());
                let icon = Self { hwnd };
                if !add(hwnd) {
                    tracing::warn!("the tray did not take the icon");
                    let _ = DestroyWindow(hwnd);
                    EVENTS.with(|e| *e.borrow_mut() = None);
                    return None;
                }
                tracing::info!("tray icon shown");
                Some((icon, rx))
            }
        }

        pub fn set_tooltip(&self, text: &str) {
            TIP.with(|t| *t.borrow_mut() = text.to_string());
            let mut data = data(self.hwnd);
            data.uFlags = NIF_TIP;
            // SAFETY: `data` is a filled-in NOTIFYICONDATAW for our own window, alive during the call.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
            }
        }
    }

    impl Drop for Icon {
        fn drop(&mut self) {
            // SAFETY: the icon data is alive during the call; the window is ours and not used after this.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data(self.hwnd));
                let _ = DestroyWindow(self.hwnd);
            }
            EVENTS.with(|e| *e.borrow_mut() = None);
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
        TIP.with(|t| {
            let wide: Vec<u16> = t.borrow().encode_utf16().take(data.szTip.len() - 1).collect();
            data.szTip[..wide.len()].copy_from_slice(&wide);
        });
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
        let mut data = data(hwnd);
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.hIcon = app_icon();
        // SAFETY: `data` is a filled-in NOTIFYICONDATAW for our own window, alive during the calls.
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                return false;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        true
    }

    fn send(event: TrayEvent) {
        EVENTS.with(|e| {
            if let Some(tx) = e.borrow().as_ref() {
                let _ = tx.try_send(event);
            }
        });
    }

    fn menu(hwnd: HWND) {
        // SAFETY: the menu is made, shown and destroyed here; its texts are static wide strings, and
        // `at` lives on the stack for the call that fills it.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open Rustle"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit Rustle"));
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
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

    unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == CALLBACK {
            // Version 4: the low word of lparam is what happened.
            match (lparam.0 as u32) & 0xffff {
                x if x == WM_LBUTTONUP || x == NIN_SELECT || x == NIN_KEYSELECT => send(TrayEvent::Show),
                WM_CONTEXTMENU => menu(hwnd),
                _ => {}
            }
            return LRESULT(0);
        }
        if msg != 0 && msg == TASKBAR_CREATED.get() {
            // Explorer started again: the icon must be added again.
            tracing::info!("taskbar restarted: tray icon added again");
            add(hwnd);
            return LRESULT(0);
        }
        // SAFETY: hands Windows' own message back to its default handler unchanged.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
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
            let _ = ShowWindowAsync(hwnd, if visible { SW_SHOW } else { SW_HIDE });
            Some((was_visible, minimized))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_counts_unread_mail() {
        assert_eq!(tooltip(0), "Rustle");
        assert_eq!(tooltip(1), "Rustle: 1 unread mail");
        assert_eq!(tooltip(12), "Rustle: 12 unread mails");
    }
}
