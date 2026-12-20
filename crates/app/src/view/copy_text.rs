//! Ctrl+C on the open mail: the marked text, or the whole text when nothing is marked.
//! Also tracks a non-reversible hash of text copied by Rustle so locking clears our own
//! clipboard contents without overwriting text copied from other apps.

use std::cell::Cell;

use gpui::{App, ClipboardItem, Context, Window};

use super::{CopyText, MailView, selection};
use crate::state::{BodyView, Status};

thread_local! {
    /// FNV-1a hash and byte length of the last string Rustle placed on the clipboard.
    static LAST_COPIED: Cell<Option<(u64, usize)>> = const { Cell::new(None) };
}

fn fingerprint(text: &str) -> (u64, usize) {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    (hash, text.len())
}

/// Write `text` to the system clipboard and record its hash so locking can clear it.
pub(crate) fn write_clipboard(text: String, cx: &mut App) {
    LAST_COPIED.with(|slot| slot.set(Some(fingerprint(&text))));
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

/// Clear the clipboard on lock if it still holds text copied from Rustle.
pub(crate) fn clear_own_clipboard(cx: &mut App) {
    let Some(expected) = LAST_COPIED.with(|slot| slot.take()) else { return };
    if cx.read_from_clipboard().and_then(|item| item.text()).is_some_and(|text| fingerprint(&text) == expected) {
        cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    }
}

impl MailView {
    /// The marked text of the open message, if any is marked.
    pub(super) fn marked_text(&self) -> Option<String> {
        let BodyView::Ready(id, body) = &self.state.body else { return None };
        let (_, sel) = self.text_sel.filter(|(m, s)| m == id && !s.is_empty())?;
        Some(sel.text(&body.lines)).filter(|t| !t.is_empty())
    }

    /// Ctrl+C: the marked text goes to the clipboard, or the whole message if nothing is marked.
    pub(super) fn copy_text(&mut self, _: &CopyText, _: &mut Window, cx: &mut Context<Self>) {
        let BodyView::Ready(id, body) = &self.state.body else { return };
        if self.state.reading().is_none_or(|mail| mail.id != *id) {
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
        write_clipboard(text, cx);
        self.state.status = Status::Ok(what.into());
        cx.notify();
    }
}
