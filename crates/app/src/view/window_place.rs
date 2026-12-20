//! The main window opens where it was, as big as it was, on the folder that was open.

use gpui::{Context, Window};

use super::MailView;
use crate::folder_prefs::FolderKey;
use crate::window_place::WindowPlace;

impl MailView {
    /// Keep the window's place in the layout whenever it moves or changes size.
    pub fn remember_window_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.observe_mail_window(window, cx);
        // A move or a folder change just before quitting is not lost to the save timer.
        cx.on_app_quit(|view, _| {
            view.save_before_closing();
            async {}
        })
        .detach();
    }

    /// A minimized window may not render another frame. Cancel its timer on the move
    /// itself. Activation also covers a restore without a change in client size.
    pub(super) fn observe_mail_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.minimized = Self::is_minimized(window);
        cx.observe_window_bounds(window, |view, window, cx| {
            view.set_minimized(Self::is_minimized(window), cx);
            if !view.reader && !view.minimized {
                view.window_moved(WindowPlace::from_bounds(window.window_bounds()));
            }
        })
        .detach();
        cx.observe_window_activation(window, |view, window, cx| {
            view.set_minimized(Self::is_minimized(window), cx);
        })
        .detach();
    }

    pub(super) fn is_minimized(window: &Window) -> bool {
        #[cfg(windows)]
        if let Ok(handle) = rustle_webpane::HasWindowHandle::window_handle(window)
            && rustle_winshell::tray::is_minimized(handle.as_raw())
        {
            return true;
        }
        WindowPlace::is_minimized_spot(window.bounds())
    }

    pub(super) fn set_minimized(&mut self, minimized: bool, cx: &mut Context<Self>) {
        if self.minimized != minimized {
            self.minimized = minimized;
            self.read_timer = None;
            cx.notify();
        }
    }

    /// Save everything, and try once more a folder list save that failed.
    pub fn save_before_closing(&mut self) {
        self.save_layout_now();
        self.save_folder_list();
    }

    /// A failed save vetoes the close before the engine or any other window goes away.
    pub fn prepare_main_close(&mut self, cx: &mut Context<Self>) -> bool {
        self.save_before_closing();
        if !self.keep_drafts_before_closing(cx) {
            return false;
        }
        self.send_held_delete();
        self.close_readers(cx);
        let ready = self.ready_to_close(cx);
        if ready {
            super::remove_taskbar_badge();
            self.stop_engine_in_background();
        }
        ready
    }

    /// Contacts have no autosave. Let the user save or cancel the live form
    /// before an exit or an update. Locking has its own encrypted recovery path.
    pub(super) fn contact_blocks_exit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.reader || !self.contacts.read(cx).has_unsaved_contact(cx) {
            return false;
        }
        self.show_screen(super::Screen::Contacts, cx);
        self.contacts.update(cx, |c, cx| c.finish_contact_first(cx));
        true
    }

    /// The main window closes for good: what is being written in it (or in a window of its
    /// own) is kept as a draft now, not after the next pause in typing that never comes.
    pub fn keep_drafts_before_closing(&mut self, cx: &mut Context<Self>) -> bool {
        if self.contact_blocks_exit(cx) {
            return false;
        }
        for compose in self.draft_editors(cx) {
            if !compose.update(cx, |c, cx| c.can_close(cx)) {
                self.state.status = crate::state::Status::Error("A draft could not be saved. Check its window.".into());
                cx.notify();
                return false;
            }
        }
        true
    }

    pub(super) fn draft_editors(&self, cx: &mut Context<Self>) -> Vec<gpui::Entity<crate::compose::ComposeView>> {
        let mut editors: Vec<_> = self.compose.as_deref().cloned().into_iter().collect();
        editors.extend(self.popped.iter().map(|p| p.compose.clone()));
        if !self.reader {
            // The main window is on GPUI's stack while deciding whether to close.
            // Query only its registered readers, never re-enter the closing window.
            for (_, reader) in &self.readers {
                if let Ok(view) = reader.read(cx)
                    && let Some(compose) = view.compose.as_deref()
                {
                    editors.push(compose.clone());
                }
            }
        }
        editors
    }

    pub(super) fn window_moved(&mut self, place: Option<WindowPlace>) {
        if place.is_some() && self.layout.window != place {
            self.layout.window = place;
            self.layout_dirty = true;
        }
    }

    /// Write the layout now when something changed since the last save.
    pub fn save_layout_now(&mut self) {
        if self.note_open_folder() {
            self.folder_list_changed();
            self.save_folder_list();
        }
        if self.layout_dirty {
            self.layout_dirty = false;
            if let Some(path) = &self.layout_file.0 {
                self.layout.save(path);
            }
        }
    }

    /// The open folder, by account address and path.
    fn open_folder_key(&self) -> Option<FolderKey> {
        let id = self.state.selected_folder?;
        let tree = self.state.accounts.iter().find(|t| t.folders.iter().any(|f| f.id == id))?;
        let folder = tree.folders.iter().find(|f| f.id == id)?;
        Some(FolderKey { account: tree.account.config.email.clone(), path: folder.path.clone() })
    }

    /// Called with the layout's save timer: remember a newly opened folder.
    /// True when it is a different folder than the one written down.
    pub(super) fn note_open_folder(&mut self) -> bool {
        if self.layout_file.0.is_none() {
            return false;
        }
        // Mirrors what is open. A start before the second Inbox is known opens the last folder
        // instead, and that is what is remembered from then on.
        if self.state.all_inboxes != self.layout.all_inboxes {
            self.layout.all_inboxes = self.state.all_inboxes;
            self.layout_dirty = true;
        }
        let key = self.open_folder_key();
        if !self.state.all_inboxes && key.is_some() && key != self.last_folder {
            self.last_folder = key;
            return true;
        }
        false
    }

    /// Open the folder that was open last time, when it is still there.
    pub fn open_last_folder(&mut self) {
        if self.layout.all_inboxes && self.state.has_all_inboxes() {
            tracing::debug!("opening all inboxes, as last time");
            self.state.select_all_inboxes();
            return;
        }
        let Some(key) = self.last_folder.clone() else { return };
        let found = self
            .state
            .accounts
            .iter()
            .filter(|t| t.account.config.email == key.account)
            .flat_map(|t| t.folders.iter())
            .find(|f| f.path == key.path && f.selectable)
            .map(|f| f.id)
            // Hidden since: the account's first folder stays open, as without a last folder.
            .filter(|id| self.state.on_screen(*id));
        match found {
            Some(id) => {
                tracing::debug!(%id, "opening the folder that was open last time");
                self.state.select_folder(id);
            }
            None => tracing::debug!("the folder that was open last time is gone"),
        }
    }
}
