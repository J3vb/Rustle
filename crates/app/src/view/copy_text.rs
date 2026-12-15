//! Ctrl+C on the open mail: the marked text, or the whole text when nothing is marked.

use gpui::{Context, Window};

use super::{CopyText, MailView, selection};
use crate::state::{BodyView, Status};

impl MailView {
    /// The marked text of the open message, if any is marked.
    pub(super) fn marked_text(&self) -> Option<String> {
        let BodyView::Ready(id, body) = &self.state.body else { return None };
        let (_, sel) = self.text_sel.filter(|(m, s)| m == id && !s.is_empty())?;
        Some(sel.text(&body.lines)).filter(|t| !t.is_empty())
    }

    /// Ctrl+C: the marked text goes to the clipboard, or the whole message if nothing is marked.
    pub(super) fn copy_text(&mut self, _: &CopyText, _: &mut Window, cx: &mut Context<Self>) {
        let BodyView::Ready(_, body) = &self.state.body else { return };
        if self.state.selection_len() != 1 {
            return;
        }
        let (text, what) = match self.marked_text() {
            Some(text) => (text, "Copied the marked text"),
            None => (selection::whole_text(&body.lines), "Copied the text of this message"),
        };
        if text.is_empty() {
            return;
        }
        tracing::info!(chars = text.chars().count(), "message text copied");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.state.status = Status::Ok(what.into());
        cx.notify();
    }
}
