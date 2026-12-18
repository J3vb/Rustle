//! The box under the mouse that says where a link in the page goes, on Windows.
//!
//! The web view is a window that lies on top of everything GPUI draws, so GPUI cannot
//! draw this box over the mail. It is a Windows tooltip window of its own instead,
//! owned by the app's window, that never takes the keyboard or the mouse.

#![expect(unsafe_code, reason = "Win32 tooltip calls; each block says why it is safe")]

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::UI::Controls::{
    ICC_WIN95_CLASSES, INITCOMMONCONTROLSEX, InitCommonControlsEx, SetWindowTheme, TOOLTIPS_CLASSW, TTF_ABSOLUTE,
    TTF_TRACK, TTI_NONE, TTI_WARNING, TTM_ADDTOOLW, TTM_SETMAXTIPWIDTH, TTM_SETTIPBKCOLOR, TTM_SETTIPTEXTCOLOR,
    TTM_SETTITLEW, TTM_TRACKACTIVATE, TTM_TRACKPOSITION, TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOANIMATE, TTS_NOFADE,
    TTS_NOPREFIX, TTTOOLINFOW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DestroyWindow, GetCursorPos, GetMessagePos, GetWindowRect, IsWindow, SendMessageW,
    WINDOW_STYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PWSTR, w};

use crate::{Tip, clean_tip_wide, tip_parts};

/// Windows shows at most this many UTF-16 code units of a tooltip's title.
const MAX_TITLE: usize = 99;
/// How wide the box may get before its lines wrap, at 100% scale.
const MAX_WIDTH: i32 = 360;
/// How far under the mouse's point the box starts, at 100% scale: below the arrow.
const BELOW_MOUSE: i32 = 22;
/// Gap above the cursor when the box flips above the mouse, at 100% scale.
const ABOVE_GAP: i32 = 4;

pub(crate) struct LinkTipWindow {
    hwnd: HWND,
    owner: HWND,
    showing: bool,
}

/// `0xRRGGBB` as Windows writes a colour (`0x00BBGGRR`).
fn colorref(rgb: u32) -> usize {
    let (r, g, b) = ((rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff);
    (r | (g << 8) | (b << 16)) as usize
}

fn packed(x: i32, y: i32) -> isize {
    ((u32::from(y as u16) << 16) | u32::from(x as u16)) as isize
}

impl LinkTipWindow {
    /// The tooltip window for the app's window `owner`. `None` when Windows could not
    /// make one: links then show no box, everything else works.
    pub(crate) fn create(owner: HWND) -> Option<Self> {
        let init = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_WIN95_CLASSES,
        };
        // SAFETY: `init` lives for the call; registering the classes twice is harmless.
        let _ = unsafe { InitCommonControlsEx(&init) };
        // Owned popup stays above its owner without WS_EX_TOPMOST floating over other apps.
        // SAFETY: plain window creation; `owner` is the living window the web view sits in.
        let made = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
                TOOLTIPS_CLASSW,
                None,
                WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP | TTS_NOANIMATE | TTS_NOFADE),
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                Some(owner),
                None,
                None,
                None,
            )
        };
        let hwnd = match made {
            Ok(hwnd) => hwnd,
            Err(e) => {
                tracing::warn!(error = %e, "no box for links under the mouse on this computer");
                return None;
            }
        };
        // Without the system's look the box takes the colours it is given.
        // SAFETY: `hwnd` was just made.
        let _ = unsafe { SetWindowTheme(hwnd, w!(""), w!("")) };
        let mut empty = clean_tip_wide("", false, None);
        let mut info = Self::info(owner, &mut empty);
        // SAFETY: `info` and the text it points at live for the call.
        let added = unsafe { SendMessageW(hwnd, TTM_ADDTOOLW, None, Some(LPARAM(&raw mut info as isize))) };
        let tip = Self { hwnd, owner, showing: false };
        if added.0 == 0 {
            tracing::warn!("Windows refused the box for links under the mouse");
            return None;
        }
        Some(tip)
    }

    fn info(owner: HWND, text: &mut [u16]) -> TTTOOLINFOW {
        TTTOOLINFOW {
            // The size Windows' own (version 5) tooltips know: without the last field, which
            // only version 6 has. rustle.exe asks for no version 6, and a bigger size makes
            // version 5 refuse the tool, so the box would never show.
            cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
            uFlags: TTF_TRACK | TTF_ABSOLUTE,
            hwnd: owner,
            uId: 1,
            lpszText: PWSTR(text.as_mut_ptr()),
            ..Default::default()
        }
    }

    pub(crate) fn show(&mut self, tip: &Tip) {
        // SAFETY: `IsWindow` safely validates `self.hwnd` before sending messages to it.
        if !unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            self.showing = false;
            return;
        }
        let (title_str, text_str) = tip_parts(tip);
        let mut title = clean_tip_wide(title_str, false, Some(MAX_TITLE));
        let mut text = clean_tip_wide(text_str, true, None);
        let mut info = Self::info(self.owner, &mut text);
        let mut mouse = POINT::default();
        // SAFETY: every pointer handed over lives until its call returns.
        unsafe {
            if GetCursorPos(&mut mouse).is_err() {
                // No input desktop (a locked screen, a remote session starting up): the place
                // of the last mouse message is close enough.
                let at = GetMessagePos();
                mouse = POINT { x: i32::from(at as u16 as i16), y: i32::from((at >> 16) as u16 as i16) };
            }
            let dpi = match GetDpiForWindow(self.owner) {
                0 => 96,
                d => d as i32,
            };
            let hwnd = self.hwnd;
            SendMessageW(hwnd, TTM_SETMAXTIPWIDTH, None, Some(LPARAM((MAX_WIDTH * dpi / 96) as isize)));
            SendMessageW(hwnd, TTM_SETTIPBKCOLOR, Some(WPARAM(colorref(tip.background))), None);
            SendMessageW(hwnd, TTM_SETTIPTEXTCOLOR, Some(WPARAM(colorref(tip.color))), None);
            let icon = if tip.warning { TTI_WARNING } else { TTI_NONE };
            SendMessageW(hwnd, TTM_SETTITLEW, Some(WPARAM(icon.0 as usize)), Some(LPARAM(title.as_mut_ptr() as isize)));
            SendMessageW(hwnd, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&raw mut info as isize)));
            // Show it under the mouse first, then read its size and move it where it fits.
            // (Asking the size beforehand, crashes Windows' version 5 tooltips.)
            let below = BELOW_MOUSE * dpi / 96;
            let gap = (ABOVE_GAP * dpi / 96).max(1);
            SendMessageW(hwnd, TTM_TRACKPOSITION, None, Some(LPARAM(packed(mouse.x, mouse.y + below))));
            SendMessageW(hwnd, TTM_TRACKACTIVATE, Some(WPARAM(1)), Some(LPARAM(&raw mut info as isize)));
            let mut shown = RECT::default();
            if GetWindowRect(hwnd, &mut shown).is_ok() {
                let size = (shown.right - shown.left, shown.bottom - shown.top);
                let (x, y) = place(mouse, size, below, gap, work_area(mouse));
                if (x, y) != (shown.left, shown.top) {
                    SendMessageW(hwnd, TTM_TRACKPOSITION, None, Some(LPARAM(packed(x, y))));
                }
            }
        }
        self.showing = true;
    }

    #[cfg(test)]
    pub(crate) fn is_visible(&self) -> bool {
        // SAFETY: asks about our own window after checking it still exists.
        unsafe {
            IsWindow(Some(self.hwnd)).as_bool()
                && windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool()
        }
    }

    pub(crate) fn hide(&mut self) {
        if !self.showing {
            return;
        }
        self.showing = false;
        // SAFETY: `IsWindow` safely validates `self.hwnd` before sending a message.
        if !unsafe { IsWindow(Some(self.hwnd)).as_bool() } {
            return;
        }
        let mut empty = clean_tip_wide("", false, None);
        let mut info = Self::info(self.owner, &mut empty);
        // SAFETY: `info` lives for the call.
        unsafe {
            SendMessageW(self.hwnd, TTM_TRACKACTIVATE, Some(WPARAM(0)), Some(LPARAM(&raw mut info as isize)));
        }
    }
}

impl Drop for LinkTipWindow {
    fn drop(&mut self) {
        // SAFETY: `IsWindow` checks whether our owned popup still exists (if the owner
        // window closed first, Windows already destroyed the popup with it).
        unsafe {
            if IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// The part of the screen the mouse is on, without the taskbar.
fn work_area(mouse: POINT) -> RECT {
    let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `info` lives for the call.
    let found = unsafe { GetMonitorInfoW(MonitorFromPoint(mouse, MONITOR_DEFAULTTONEAREST), &mut info) };
    if found.as_bool() {
        info.rcWork
    } else {
        RECT { left: i32::MIN / 2, top: i32::MIN / 2, right: i32::MAX / 2, bottom: i32::MAX / 2 }
    }
}

/// Where the box goes: just under the mouse, or above it when there is no room below,
/// and moved left when it would run off the screen.
fn place(mouse: POINT, (width, height): (i32, i32), below: i32, gap: i32, screen: RECT) -> (i32, i32) {
    let mut x = mouse.x;
    let mut y = mouse.y + below;
    if y + height > screen.bottom {
        y = mouse.y - height - gap;
    }
    if x + width > screen.right {
        x = screen.right - width;
    }
    (x.max(screen.left), y.max(screen.top))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };

    #[test]
    fn the_box_sits_under_the_mouse_and_stays_on_the_screen() {
        assert_eq!(place(POINT { x: 100, y: 100 }, (300, 50), 22, 4, SCREEN), (100, 122));
        assert_eq!(place(POINT { x: 100, y: 1000 }, (300, 50), 22, 4, SCREEN), (100, 946), "no room below: above");
        assert_eq!(place(POINT { x: 1800, y: 100 }, (300, 50), 22, 4, SCREEN), (1620, 122), "no room right: left");
    }

    #[test]
    fn colours_are_turned_around_for_windows() {
        assert_eq!(colorref(0x112233), 0x332211);
    }
}
