//! The main window opens where it was, as big as it was, on the folder that was open.

use gpui::{Context, Window};

use super::MailView;
use crate::folder_prefs::FolderKey;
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
        let before = self.last_folder.clone();
        if self.note_open_folder() && !self.save_folder_list() {
            // Not saved: the next tick tries again.
            self.last_folder = before;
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
        let key = self.open_folder_key();
        if key.is_some() && key != self.last_folder {
            self.last_folder = key;
            return true;
        }
        false
    }

    /// Open the folder that was open last time, when it is still there.
    pub fn open_last_folder(&mut self) {
        let Some(key) = self.last_folder.clone() else { return };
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
