//! The unread count on Rustle's taskbar button (Windows), next to the one in the title.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Entity, Window};
use rustle_webpane::HasWindowHandle;
use rustle_winshell::badge::Badge;

use super::MailView;

thread_local! {
    static BADGE: RefCell<Option<Rc<RefCell<Badge>>>> = const { RefCell::new(None) };
    static BADGE_GEN: Cell<u64> = const { Cell::new(0) };
}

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

/// Clear and drop the taskbar badge worker while Windows still answers (lock, window close, quit).
pub fn remove_taskbar_badge() {
    BADGE_GEN.with(|g| g.set(g.get().wrapping_add(1)));
    let badge = BADGE.with(|b| b.borrow_mut().take());
    if let Some(badge) = badge {
        badge.borrow_mut().show(0);
        drop(badge);
    }
}

/// Keep the taskbar button's count in step with the main window. Nothing happens where
/// there is no taskbar.
pub fn show_unread_on_taskbar(window: &Window, view: &Entity<MailView>, cx: &mut App) {
    remove_taskbar_badge();
    let Some(raw) = HasWindowHandle::window_handle(window).ok().map(|h| h.as_raw()) else { return };
    let Some(badge) = Badge::new(raw) else { return };
    let badge = Rc::new(RefCell::new(badge));
    let gen_id = BADGE_GEN.with(|g| {
        let next = g.get().wrapping_add(1);
        g.set(next);
        next
    });
    BADGE.with(|b| *b.borrow_mut() = Some(badge.clone()));
    badge.borrow_mut().show(view.read(cx).inbox_unread());
    cx.observe(view, move |view, cx| {
        if BADGE_GEN.with(Cell::get) != gen_id {
            return;
        }
        let unread = view.read(cx).inbox_unread();
        let active = BADGE.with(|b| b.borrow().clone());
        if let Some(badge) = active {
            badge.borrow_mut().show(unread);
        }
    })
    .detach();
    // The taskbar forgets the count when its button is made again (Explorer restarted,
    // the window came back from the tray), and may not show one set too early.
    let view = view.downgrade();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(Duration::from_secs(15)).await;
            if BADGE_GEN.with(Cell::get) != gen_id || view.upgrade().is_none() {
                return;
            }
            let active = BADGE.with(|b| b.borrow().clone());
            let Some(badge) = active else { return };
            badge.borrow_mut().refresh();
        }
    })
    .detach();
}
