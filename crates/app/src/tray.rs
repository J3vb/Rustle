//! The tray icon (Windows): closing the main window can keep Rustle running there.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::{App, Entity, SystemNotification, Window};
use rustle_webpane::HasWindowHandle;
use rustle_winshell::tray::{Tray, TrayEvent, hide_window, show_window, tooltip};

use crate::view::MailView;

thread_local! {
    static TRAY: RefCell<Option<Rc<Tray>>> = const { RefCell::new(None) };
    static TOLD: Cell<bool> = const { Cell::new(false) };
    static HIDDEN: Cell<bool> = const { Cell::new(false) };
}

/// Hiding the main window leaves separate readers visible.
pub fn hidden() -> bool {
    HIDDEN.get()
}

pub(crate) fn set_hidden(hidden: bool, cx: &mut App) {
    if HIDDEN.replace(hidden) != hidden {
        MailView::tray_visibility_changed(cx);
    }
}

/// Is there a tray icon to come back from?
pub fn active() -> bool {
    TRAY.with_borrow(|tray| tray.as_ref().is_some_and(|icon| icon.is_registered()))
}

/// Put Rustle's icon in the tray, with the unread count as its tooltip. `show` brings the
/// main window back. Nothing happens where there is no tray.
pub fn start(view: &Entity<MailView>, show: fn(&mut App), cx: &mut App) {
    remove();
    let unread = view.read(cx).inbox_unread();
    let Some((tray, events)) = Tray::new(&tooltip(unread)) else { return };
    TRAY.with(|t| *t.borrow_mut() = Some(Rc::new(tray)));
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            tracing::debug!(?event, "tray icon used");
            cx.update(|cx| match event {
                TrayEvent::Show => show(cx),
                TrayEvent::Lost if HIDDEN.get() => show(cx),
                TrayEvent::Lost => {}
                TrayEvent::Quit => crate::view::quit_from_anywhere(cx),
            });
        }
    })
    .detach();
    let mut shown = unread;
    cx.observe(view, move |view, cx| {
        let unread = view.read(cx).inbox_unread();
        if unread != shown {
            shown = unread;
            // Clone the Rc out so the RefCell borrow is released before Shell_NotifyIconW runs.
            let tray = TRAY.with(|t| t.borrow().clone());
            if let Some(tray) = tray {
                tray.set_tooltip(&tooltip(unread));
            }
        }
    })
    .detach();
}

/// Take the icon out of the tray, at the end, while Windows still answers. Left to the
/// very end of the program, this can hang it.
pub fn remove() {
    HIDDEN.set(false);
    if TRAY.with(|t| t.borrow_mut().take()).is_some() {
        tracing::debug!("tray icon removed");
    }
}

/// Hide the window to the tray. False when it can't be hidden (then it should close).
/// `tell`: say once that Rustle keeps running (not for a start by Windows at sign-in).
pub fn hide(window: &Window, tell: bool, cx: &mut App) -> bool {
    let Some(raw) = HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) else { return false };
    if !active() || !hide_window(raw) {
        return false;
    }
    set_hidden(true, cx);
    tracing::info!("main window hidden to the tray");
    crate::view::stop_reading();
    if tell && !TOLD.replace(true) {
        cx.show_system_notification(SystemNotification {
            tag: "rustle-in-tray".into(),
            title: "Rustle keeps running".into(),
            body: "New mail still comes in. Click the Rustle icon by the clock to open it, or right-click it to quit."
                .into(),
            actions: Vec::new(),
        });
    }
    true
}

/// Show the window again when it was hidden to the tray, and bring it to the front.
pub fn bring_back(window: &mut Window) {
    if hidden() {
        // The native show can be posted. Only the next frame is visible reading time.
        window.on_next_frame(|_, cx| set_hidden(false, cx));
    }
    let raw = HasWindowHandle::window_handle(&*window).ok().map(|h| h.as_raw());
    if raw.is_some_and(show_window) {
        // Back from the tray: the show is posted (see `show_window`), so activate once
        // it has happened and the window draws again.
        window.on_next_frame(|window, _| window.activate_window());
    } else {
        // Shown already, or minimized (which draws nothing): activate now, as before.
        // GPUI's activate restores a minimized window.
        window.activate_window();
    }
}
