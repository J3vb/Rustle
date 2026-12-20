//! The buttons on a new-mail notice: Mark as read, and Delete for a single mail.
//! They work where the user is; Rustle stays where it is.

use gpui::Context;

use super::MailView;
use crate::notify::{ACTION_DELETE, mail_button};

thread_local! {
    static SERIAL: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl MailView {
    /// A number for the next new-mail notice, so its buttons can be told from an older one's.
    pub(super) fn next_notice_serial(&self) -> u64 {
        SERIAL.set(SERIAL.get() + 1);
        SERIAL.get()
    }

    /// True when `action` was a button of a new-mail notice and has been handled.
    pub(super) fn mail_notice_button(&mut self, tag: &str, action: Option<&str>, cx: &mut Context<Self>) -> bool {
        let Some((action, serial)) = action.and_then(mail_button) else { return false };
        // The notice under this tag may be a newer one by now: then the press is not for its mail.
        if self.notice_mail.get(tag).is_none_or(|(current, _)| *current != serial) {
            tracing::info!("button on a notice that was replaced or used: nothing done");
            return true;
        }
        // A notice's buttons work once.
        self.noticed.remove(tag);
        let Some((_, ids)) = self.notice_mail.remove(tag) else { return true };
        let selection = |view: &Self| (view.state.selected().map(|m| m.id), view.state.selection_len());
        let before = selection(self);
        let cmds = match (action, ids.as_slice()) {
            (ACTION_DELETE, [one]) => self.state.delete_one(*one),
            (ACTION_DELETE, _) => Vec::new(),
            _ => self.state.mark_read(&ids),
        };
        self.send_all(cmds);
        if selection(self) != before {
            // A notice can remove the open mail or reduce a multi-selection to one.
            self.after_selection(self.state.selected_message, cx);
        } else {
            cx.notify();
        }
        true
    }
}
