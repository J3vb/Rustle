//! The main window opens where it was, as big as it was, on the folder that was open.

use gpui::{Context, Window};

use super::MailView;
use crate::layout::FolderKey;
use crate::window_place::WindowPlace;

impl MailView {
    /// Keep the window's place in the layout whenever it moves or changes size.
    pub fn remember_window_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_bounds(window, |view, window, _| {
            // Minimizing moves the window out of sight and reads as "not maximized": keep what was there.
            if !WindowPlace::is_minimized_spot(window.bounds()) {
                view.window_moved(WindowPlace::from_bounds(window.window_bounds()));
            }
        })
        .detach();
        // A move or a folder change just before quitting is not lost to the save timer.
        cx.on_app_quit(|view, _| {
            view.save_layout_now();
            async {}
        })
        .detach();
    }

    pub(super) fn window_moved(&mut self, place: Option<WindowPlace>) {
        if place.is_some() && self.layout.window != place {
            self.layout.window = place;
            self.layout_dirty = true;
        }
    }

    /// Write the layout now when something changed since the last save.
    pub fn save_layout_now(&mut self) {
        self.note_open_folder();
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
    pub(super) fn note_open_folder(&mut self) {
        if self.layout_file.0.is_none() {
            return;
        }
        // Only changed when the row is there to choose: at a start before the second Inbox is
        // known, the saved choice stays for later.
        if self.state.all_inboxes != self.layout.all_inboxes && self.state.has_all_inboxes() {
            self.layout.all_inboxes = self.state.all_inboxes;
            self.layout_dirty = true;
        }
        let key = self.open_folder_key();
        if !self.state.all_inboxes && key.is_some() && key != self.layout.last_folder {
            self.layout.last_folder = key;
            self.layout_dirty = true;
        }
    }

    /// Open the folder that was open last time, when it is still there.
    pub fn open_last_folder(&mut self) {
        if self.layout.all_inboxes && self.state.has_all_inboxes() {
            tracing::debug!("opening all inboxes, as last time");
            self.state.select_all_inboxes();
            return;
        }
        let Some(key) = self.layout.last_folder.clone() else { return };
        let found = self
            .state
            .accounts
            .iter()
            .filter(|t| t.account.config.email == key.account)
            .flat_map(|t| t.folders.iter())
            .find(|f| f.path == key.path && f.selectable)
            .map(|f| f.id);
        match found {
            Some(id) => {
                tracing::debug!(%id, "opening the folder that was open last time");
                self.state.select_folder(id);
            }
            None => tracing::debug!("the folder that was open last time is gone"),
        }
    }
}
