//! The unread count on Rustle's taskbar button (Windows), next to the one in the title.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Entity, Window};
use rustle_webpane::HasWindowHandle;
use rustle_winshell::badge::Badge;

use super::MailView;

impl MailView {
    /// Unread mail in all inboxes: the number in the title and on the taskbar.
    pub fn inbox_unread(&self) -> u32 {
        self.state.total_unread()
    }

    /// Closing the main window keeps Rustle running in the tray.
    pub fn close_to_tray(&self) -> bool {
        self.settings.close_to_tray
    }
}

/// Keep the taskbar button's count in step with the main window. Nothing happens where
/// there is no taskbar.
pub fn show_unread_on_taskbar(window: &Window, view: &Entity<MailView>, cx: &mut App) {
    let Some(raw) = HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) else { return };
    let Some(badge) = Badge::new(raw) else { return };
    let badge = Rc::new(RefCell::new(badge));
    badge.borrow_mut().show(view.read(cx).inbox_unread());
    let shown = badge.clone();
    cx.observe(view, move |view, cx| shown.borrow_mut().show(view.read(cx).inbox_unread())).detach();
    // The taskbar forgets the count when its button is made again (Explorer restarted,
    // the window came back from the tray), and may not show one set too early.
    let view = view.downgrade();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(15)).await;
            if view.upgrade().is_none() {
                return;
            }
            badge.borrow_mut().refresh();
        }
    })
    .detach();
}
