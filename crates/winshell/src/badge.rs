//! The number of unread mails on Rustle's taskbar button: a small red circle with a
//! white number, laid over the icon (`ITaskbarList3::SetOverlayIcon`).

use raw_window_handle::RawWindowHandle;

/// Icon size Windows asks for overlays (16 × 16 at 100 %; it scales it).
pub const SIZE: usize = 16;

/// What the badge says: nothing at 0, the number up to 99, "99+" above.
pub fn label(unread: u32) -> Option<String> {
    match unread {
        0 => None,
        1..=99 => Some(unread.to_string()),
        _ => Some("99+".into()),
    }
}

/// Digits and "+" in a 3 × 5 pixel font, one row per byte (bit 2 is the left column).
fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 2, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '+' => [0, 2, 7, 2, 0],
        _ => [0; 5],
    }
}

/// The badge as 16 × 16 pixels, top row first, 4 bytes each in Windows' order
/// (blue, green, red, alpha; colour already multiplied by alpha).
pub fn pixels(unread: u32) -> Option<Vec<u8>> {
    let text = label(unread)?;
    let mut px = vec![0u8; SIZE * SIZE * 4];
    let set = |px: &mut Vec<u8>, x: usize, y: usize, bgra: [u8; 4]| {
        if x < SIZE && y < SIZE {
            px[(y * SIZE + x) * 4..][..4].copy_from_slice(&bgra);
        }
    };
    // A red circle that fills the square.
    let r = SIZE as f32 / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
            if dx * dx + dy * dy <= r * r {
                set(&mut px, x, y, [0x29, 0x2b, 0xd9, 0xff]);
            }
        }
    }
    // One or two digits at double size; three signs ("99+") at single size.
    let scale = if text.chars().count() <= 2 { 2 } else { 1 };
    let (w, h) = (3 * scale, 5 * scale);
    let gap = 1;
    let count = text.chars().count();
    let total = count * w + (count - 1) * gap;
    let left = (SIZE - total) / 2;
    let top = (SIZE - h) / 2;
    for (i, c) in text.chars().enumerate() {
        let x0 = left + i * (w + gap);
        for (row, bits) in glyph(c).iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            set(&mut px, x0 + col * scale + sx, top + row * scale + sy, [0xff; 4]);
                        }
                    }
                }
            }
        }
    }
    Some(px)
}

/// Shows the unread count on one window's taskbar button.
pub struct Badge {
    /// On a thread of its own (see `worker`): the taskbar is Explorer's, and the window's
    /// thread must not wait for it inside a COM call.
    #[cfg(windows)]
    inner: crate::worker::Worker<windows_impl::Overlay>,
    /// Set by the worker when showing a count failed: the next `show` tries again.
    #[cfg(windows)]
    missed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    shown: Option<u32>,
    /// The last count asked for, also when showing it failed.
    wanted: Option<u32>,
}

impl Badge {
    /// `None` where there is no taskbar to put it on.
    pub fn new(window: RawWindowHandle) -> Option<Self> {
        #[cfg(windows)]
        {
            let RawWindowHandle::Win32(handle) = window else { return None };
            let hwnd = handle.hwnd.get();
            let inner = crate::worker::Worker::start_single_threaded("taskbar-count", move || {
                windows_impl::Overlay::new(hwnd)
            })?;
            Some(Self { inner, missed: Default::default(), shown: None, wanted: None })
        }
        #[cfg(not(windows))]
        {
            let _ = window;
            None
        }
    }

    /// Show this count. The same count again does nothing; a failure (the taskbar
    /// button is not made yet, Explorer restarted) is tried again at the next `show`
    /// or `refresh` (the worker reports it after the fact).
    pub fn show(&mut self, unread: u32) {
        self.wanted = Some(unread);
        #[cfg(windows)]
        if self.missed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.shown = None;
        }
        if self.shown != Some(unread) && self.apply(unread) {
            self.shown = Some(unread);
        }
    }

    /// Show the count again even when it did not change: the taskbar forgets it when
    /// its button is made again (Explorer restarted, the window came back from the tray).
    pub fn refresh(&mut self) {
        self.shown = None;
        if let Some(unread) = self.wanted {
            self.show(unread);
        }
    }

    #[cfg(windows)]
    fn apply(&self, unread: u32) -> bool {
        // Not waited for: Explorer may want something from Rustle's window first, which
        // the window's thread can't give while it waits. A count that did not show is
        // shown again by `refresh`.
        let missed = self.missed.clone();
        self.inner.tell(move |overlay| {
            if !overlay.set(unread) {
                missed.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        true
    }

    #[cfg(not(windows))]
    fn apply(&self, _: u32) -> bool {
        false
    }
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "taskbar and icon calls into Win32; each block says why it is safe")]
mod windows_impl {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HGDIOBJ};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
    use windows::Win32::UI::Shell::{ITaskbarList3, TaskbarList};
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};
    use windows::core::{HSTRING, PCWSTR};

    pub struct Overlay {
        hwnd: HWND,
        list: ITaskbarList3,
    }

    impl Overlay {
        pub fn new(hwnd: isize) -> Option<Self> {
            // SAFETY: a plain COM object request; the worker's thread joined STA COM (`com::init_sta`).
            let list: ITaskbarList3 = match unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) } {
                Ok(list) => list,
                Err(e) => {
                    tracing::warn!(error = %e, "no taskbar to show the unread count on");
                    return None;
                }
            };
            // SAFETY: `list` is a live ITaskbarList3; HrInit takes no arguments.
            if let Err(e) = unsafe { list.HrInit() } {
                tracing::warn!(error = %e, "the taskbar did not start");
                return None;
            }
            Some(Self { hwnd: HWND(hwnd as *mut _), list })
        }

        pub fn set(&self, unread: u32) -> bool {
            let Some(pixels) = super::pixels(unread) else {
                return self.apply(HICON::default(), "");
            };
            let Some(icon) = icon(&pixels) else { return false };
            let text = format!("{unread} unread");
            let done = self.apply(icon, &text);
            // The taskbar keeps its own copy.
            // SAFETY: `icon` was made by `icon()` above and is not used after this.
            unsafe {
                let _ = DestroyIcon(icon);
            }
            done
        }

        fn apply(&self, icon: HICON, text: &str) -> bool {
            let text = HSTRING::from(text);
            // SAFETY: `text` lives until the call returns; `icon` may be empty, which clears the badge.
            match unsafe { self.list.SetOverlayIcon(self.hwnd, icon, PCWSTR(text.as_ptr())) } {
                Ok(()) => true,
                Err(e) => {
                    tracing::debug!(error = %e, "taskbar count not shown yet");
                    false
                }
            }
        }
    }

    pub(super) fn icon(pixels: &[u8]) -> Option<HICON> {
        const { assert!(super::SIZE.is_multiple_of(16)) };
        if pixels.len() < super::SIZE * super::SIZE * 4 {
            tracing::warn!(len = pixels.len(), "badge pixel buffer is smaller than 16x16 BGRA");
            return None;
        }
        let size = super::SIZE as i32;
        // SAFETY: `pixels` holds at least SIZE × SIZE × 4 bytes and `mask_bits` is WORD-aligned
        // (as CreateBitmap requires for 1-bpp scanlines) holding SIZE × SIZE bits; both outlive
        // the calls and the bitmaps are deleted after CreateIconIndirect copies them.
        unsafe {
            let color = CreateBitmap(size, size, 1, 32, Some(pixels.as_ptr().cast()));
            let mask_bits = [0u16; (super::SIZE * super::SIZE) / 16];
            let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
            if color.is_invalid() || mask.is_invalid() {
                if !color.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(color.0));
                }
                if !mask.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(mask.0));
                }
                tracing::warn!("could not create badge icon bitmaps");
                return None;
            }
            let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info);
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            match icon {
                Ok(icon) => Some(icon),
                Err(e) => {
                    tracing::warn!(error = %e, "could not draw the unread count");
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_label_stays_short() {
        assert_eq!(label(0), None);
        assert_eq!(label(7).as_deref(), Some("7"));
        assert_eq!(label(99).as_deref(), Some("99"));
        assert_eq!(label(100).as_deref(), Some("99+"));
        assert_eq!(label(u32::MAX).as_deref(), Some("99+"));
    }

    fn white(px: &[u8]) -> usize {
        px.chunks(4).filter(|p| *p == [0xff; 4]).count()
    }

    #[test]
    fn the_badge_is_a_red_circle_with_a_white_number() {
        assert!(pixels(0).is_none(), "no badge without unread mail");
        let one = pixels(1).unwrap();
        assert_eq!(one.len(), SIZE * SIZE * 4);
        assert_eq!(&one[..4], &[0; 4], "the corner is see-through");
        let middle_left = (8 * SIZE + 1) * 4;
        assert_eq!(&one[middle_left..middle_left + 4], &[0x29, 0x2b, 0xd9, 0xff], "red inside the circle");
        assert_eq!(white(&one), 8 * 4, "a 1 has 8 lit pixels, each 2 × 2 here");
        assert_eq!(white(&pixels(88).unwrap()), 2 * 13 * 4, "an 8 has 13 lit pixels");
        assert_eq!(white(&pixels(500).unwrap()), 12 + 12 + 5, "99+ at the small size");
    }

    /// Windows itself turns the pixels into an icon (runs in the Windows CI job).
    #[cfg(windows)]
    #[test]
    #[expect(unsafe_code, reason = "frees the icon Windows made")]
    fn windows_makes_an_icon_of_the_badge() {
        assert!(windows_impl::icon(&[0u8; 4]).is_none(), "short pixel buffer is rejected safely");
        for n in [1, 42, 1000] {
            let icon = windows_impl::icon(&pixels(n).unwrap()).expect("an icon");
            // SAFETY: the icon was just made and is not used again.
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyIcon(icon);
            }
        }
    }
}
