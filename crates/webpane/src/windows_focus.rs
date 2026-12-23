//! Gives the keyboard back to the app's window (Windows).
//!
//! The web view is a child window: a click in it gives it the keyboard, and nothing
//! takes it back (GPUI does not move Windows' focus on a click). Rustle's keys and
//! typing then went into the mail until the user switched to another program and back.

#![expect(unsafe_code, reason = "Win32 focus, subclass and WebView2 calls; each block says why it is safe")]

use std::cell::Cell;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, GetKeyState, SetFocus, VK_CONTROL, VK_MENU};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    IsChild, PostMessageW, RegisterWindowMessageW, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCDESTROY,
    WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_XBUTTONDOWN,
};
use windows::core::w;
use wry::{WebView, WebViewExtWindows};

use crate::key_stays_in_page;

/// The message that asks the app's window to take the keyboard back. It is posted, not
/// done at once, from inside the web view's events: there Windows refuses the calls to
/// the web view's process that a change of focus needs.
fn take_back_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: registers a static wide string; the same name always gives the same number.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("RustleWebPaneKeyboardBack")) })
}

/// Watches the app's window for one web view, until dropped.
pub(crate) struct Keyboard {
    window: HWND,
    id: usize,
}

impl Keyboard {
    /// A click anywhere on `window` that is not in the web view brings the keyboard back.
    pub(crate) fn watch(window: HWND) -> Self {
        // One window can hold more than one web view over time; each needs its own id.
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        // SAFETY: `window` is a live window of this thread; the procedure is ours, lives for
        // the whole program and keeps no data.
        if !unsafe { SetWindowSubclass(window, Some(window_proc), id, 0) }.as_bool() {
            tracing::warn!("clicks will not bring the keyboard back from the web view");
        }
        Self { window, id }
    }

    /// Take the keyboard back if it is in the web view's window `view`. Elsewhere it is
    /// left alone, so nothing is activated behind the user's back.
    pub(crate) fn take_back_from(&self, view: HWND) {
        // SAFETY: both calls only look at window handles; `SetFocus` gets our own window.
        unsafe {
            let focus = GetFocus();
            if focus == view || IsChild(view, focus).as_bool() {
                let _ = SetFocus(Some(self.window));
            }
        }
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        // SAFETY: removes what `watch` added; harmless when the window is gone already.
        unsafe {
            let _ = RemoveWindowSubclass(self.window, Some(window_proc), self.id);
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    // A click in the web view never arrives here: it is a window of its own.
    let click = matches!(
        msg,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
    );
    if click || msg == take_back_message() {
        // SAFETY: our own live window; Windows does nothing if it has the keyboard already.
        unsafe {
            let _ = SetFocus(Some(window));
        }
    }
    if msg == WM_NCDESTROY {
        // SAFETY: a window's last message; Windows wants the procedure gone by now.
        unsafe {
            let _ = RemoveWindowSubclass(window, Some(window_proc), id);
        }
    }
    // SAFETY: hands the message on, unchanged, to the window's own procedure.
    unsafe { DefSubclassProc(window, msg, wparam, lparam) }
}

/// Ask `window` to take the keyboard back, as soon as its messages go on.
pub(crate) fn ask_back(window: HWND) {
    // SAFETY: posts a number to our own window.
    if let Err(e) = unsafe { PostMessageW(Some(window), take_back_message(), WPARAM(0), LPARAM(0)) } {
        tracing::warn!(error = %e, "could not take the keyboard back from the web view");
    }
}

/// Hand a key press that the web view got to the app's window, keyboard and all.
pub(crate) fn pass_key(window: HWND, message: u32, key: u32, lparam: i32) {
    // Posted messages keep their order: the keyboard is back before the key arrives.
    ask_back(window);
    // SAFETY: posts the key's own numbers to our own window.
    if let Err(e) = unsafe { PostMessageW(Some(window), message, WPARAM(key as usize), LPARAM(lparam as isize)) } {
        tracing::warn!(error = %e, "could not hand a key from the web view to the app");
    }
}

/// Keys pressed while the keyboard is in the mail go to the app, but for those that read
/// the mail (see [`key_stays_in_page`]). WebView2 only tells about keys that are no plain
/// letter or sign, so those single keys stay until the user clicks outside the mail.
/// Once `printing` is set, every key stays: the web view then shows the print dialog.
/// Returns the token to remove the handler with.
pub(crate) fn watch_keys(view: &WebView, window: HWND, printing: Rc<Cell<bool>>) -> Option<i64> {
    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
        let (mut key, mut lparam) = (0u32, 0i32);
        // SAFETY: `args` lives for the callback and fills our own numbers.
        unsafe {
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut key)?;
            args.KeyEventLParam(&mut lparam)?;
        }
        let message = match kind {
            COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN => WM_KEYDOWN,
            COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN => WM_SYSKEYDOWN,
            _ => return Ok(()),
        };
        // SAFETY: reads the keyboard state of this thread.
        let (ctrl, alt) = unsafe { (GetKeyState(i32::from(VK_CONTROL.0)) < 0, GetKeyState(i32::from(VK_MENU.0)) < 0) };
        if printing.get() || key_stays_in_page(key, ctrl, alt) {
            return Ok(());
        }
        // SAFETY: tells the web view, on its live event args, to leave this key alone.
        unsafe { args.SetHandled(true)? };
        pass_key(window, message, key, lparam);
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `handler` is a COM object WebView2 keeps a reference to; `token` lives for the call.
    if let Err(e) = unsafe { view.controller().add_AcceleratorKeyPressed(&handler, &mut token) } {
        tracing::warn!(error = %e, "keys pressed in the mail will not reach the app");
        return None;
    }
    Some(token)
}
