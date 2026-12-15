//! Pane sizes, saved to `layout.json` in the config folder so they survive a restart.
//! The file is not encrypted, so it holds nothing that names mail addresses or
//! folders: the folder list's arrangement is in the store (`folder_prefs.rs`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::columns::ListColumns;
use crate::window_place::WindowPlace;

pub const HANDLE: f32 = 5.0;
pub const MIN_SIDEBAR: f32 = 140.0;
pub const MAX_SIDEBAR: f32 = 480.0;
pub const MIN_LIST: f32 = 260.0;
pub const MIN_READING: f32 = 280.0;
pub const MIN_ACTIVITY: f32 = 80.0;
pub const MIN_MAIN: f32 = 200.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub sidebar_w: f32,
    pub list_w: f32,
    pub activity_h: f32,
    pub show_activity: bool,
    /// The columns of the mail list.
    pub columns: ListColumns,
    /// Where the main window was, and its size.
    pub window: Option<WindowPlace>,
    /// "All inboxes" was open (it is no folder of one account, and names no address).
    pub all_inboxes: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            sidebar_w: 236.0,
            list_w: 470.0,
            activity_h: 200.0,
            show_activity: false,
            columns: ListColumns::default(),
            window: None,
            all_inboxes: false,
        }
    }
}

impl Layout {
    /// Drag the sidebar's right edge to window x position `x`.
    pub fn drag_sidebar(&mut self, x: f32, window_w: f32) {
        let max = (window_w - self.list_w - MIN_READING - 2.0 * HANDLE).min(MAX_SIDEBAR);
        self.sidebar_w = x.clamp(MIN_SIDEBAR, max.max(MIN_SIDEBAR));
    }

    /// Drag the message list's right edge to window x position `x`.
    pub fn drag_list(&mut self, x: f32, window_w: f32) {
        let left = self.sidebar_w + HANDLE;
        let max = window_w - left - MIN_READING - HANDLE;
        self.list_w = (x - left).clamp(MIN_LIST, max.max(MIN_LIST));
    }

    /// Sidebar and list widths to draw in a window `window_w` wide. When the window
    /// is too small the list gives up room first, then the sidebar, so the reading
    /// pane stays visible. The saved widths don't change: they come back when the
    /// window grows again.
    pub fn fit(&self, window_w: f32) -> (f32, f32) {
        let (mut side, mut list) = (self.sidebar_w, self.list_w);
        let mut over = side + list + 2.0 * HANDLE + MIN_READING - window_w;
        if over > 0.0 {
            let cut = over.min(list - MIN_LIST).max(0.0);
            list -= cut;
            over -= cut;
        }
        if over > 0.0 {
            side -= over.min(side - MIN_SIDEBAR).max(0.0);
        }
        (side, list)
    }

    /// Drag the activity panel's top edge to window y position `y`.
    /// `bottom` is where the panel ends (window height minus the status bar).
    pub fn drag_activity(&mut self, y: f32, bottom: f32, top_limit: f32) {
        let max = bottom - top_limit - MIN_MAIN;
        self.activity_h = (bottom - y).clamp(MIN_ACTIVITY, max.max(MIN_ACTIVITY));
    }

    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                warn!(error = %e, "layout.json unreadable, using defaults");
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    /// Write the file. Fields this version does not know stay as they were (a newer
    /// Rustle's, or an older arrangement that could not be moved into the store yet).
    pub fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut fields = match std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()) {
            Some(serde_json::Value::Object(fields)) => fields,
            _ => serde_json::Map::new(),
        };
        if let Ok(serde_json::Value::Object(ours)) = serde_json::to_value(self) {
            fields.extend(ours);
        }
        // Next to it first, so a crash halfway never leaves a cut-off file.
        let partial = path.with_extension("json.part");
        match serde_json::to_string_pretty(&fields) {
            Ok(json) => match std::fs::write(&partial, json).and_then(|()| std::fs::rename(&partial, path)) {
                Ok(()) => debug!(?self, "layout saved"),
                Err(e) => {
                    let _ = std::fs::remove_file(&partial);
                    warn!(error = %e, "could not save layout");
                }
            },
            Err(e) => warn!(error = %e, "could not encode layout"),
        }
    }
}

/// Where the layout lives. `None` (demo mode, tests) means don't save.
#[derive(Debug, Clone, Default)]
pub struct LayoutFile(pub Option<PathBuf>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidebar_clamps_to_limits() {
        let mut l = Layout::default();
        l.drag_sidebar(10.0, 1280.0);
        assert_eq!(l.sidebar_w, MIN_SIDEBAR);
        l.drag_sidebar(5000.0, 1280.0);
        assert_eq!(l.sidebar_w, MAX_SIDEBAR);
        l.drag_sidebar(300.0, 1280.0);
        assert_eq!(l.sidebar_w, 300.0);
    }

    #[test]
    fn list_leaves_room_for_reading_pane() {
        let mut l = Layout::default();
        l.drag_list(5000.0, 1280.0);
        assert_eq!(l.sidebar_w + HANDLE + l.list_w + HANDLE + MIN_READING, 1280.0);
        l.drag_list(0.0, 1280.0);
        assert_eq!(l.list_w, MIN_LIST);
    }

    /// Test report: in a small window the reading pane disappeared.
    #[test]
    fn small_window_shrinks_list_then_sidebar_but_keeps_reading_pane() {
        let l = Layout { sidebar_w: 220.0, list_w: 470.0, ..Layout::default() };
        assert_eq!(l.fit(1600.0), (220.0, 470.0), "big window: saved widths");
        let (side, list) = l.fit(900.0);
        assert_eq!(side, 220.0);
        assert_eq!(side + list + 2.0 * HANDLE + MIN_READING, 900.0);
        assert_eq!(l.fit(700.0), (700.0 - MIN_LIST - 2.0 * HANDLE - MIN_READING, MIN_LIST));
        assert_eq!(l.fit(300.0), (MIN_SIDEBAR, MIN_LIST), "never below the minimums");
    }

    #[test]
    fn activity_height_from_drag() {
        let mut l = Layout::default();
        l.drag_activity(500.0, 776.0, 36.0);
        assert_eq!(l.activity_h, 276.0);
        l.drag_activity(770.0, 776.0, 36.0);
        assert_eq!(l.activity_h, MIN_ACTIVITY);
        l.drag_activity(0.0, 776.0, 36.0);
        assert_eq!(l.activity_h, 776.0 - 36.0 - MIN_MAIN);
    }

    #[test]
    fn save_and_load_roundtrip_and_bad_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub/layout.json");
        let l = Layout { sidebar_w: 300.0, list_w: 400.0, activity_h: 150.0, show_activity: true, ..Layout::default() };
        l.save(&path);
        assert_eq!(Layout::load(&path), l);
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(Layout::load(&path), Layout::default());
        assert_eq!(Layout::load(&dir.path().join("missing.json")), Layout::default());
    }

    #[test]
    fn fields_this_version_does_not_know_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("layout.json");
        std::fs::write(&path, r#"{"sidebar_w": 250.0, "from_a_newer_rustle": [1, 2]}"#).unwrap();
        let l = Layout { sidebar_w: 300.0, ..Layout::load(&path) };
        l.save(&path);
        let text: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(text["from_a_newer_rustle"], serde_json::json!([1, 2]));
        assert_eq!(Layout::load(&path), l);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let l: Layout = serde_json::from_str(r#"{"sidebar_w": 250.0}"#).unwrap();
        assert_eq!(l.sidebar_w, 250.0);
        assert_eq!(l.list_w, Layout::default().list_w);
    }
}
