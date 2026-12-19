//! A restored forward has saved files instead of an original message to scan.
//! Check those exact copies before sending, even after another restart.

use gpui::Context;
use rustle_domain::DraftAttachment;
use rustle_storage::Store;

use super::{ComposeKind, ComposeView};
use crate::scan;

const CHECKING: &str = "Rustle is still checking the forwarded attachments. Press Send again in a moment.";

pub(super) enum Check {
    Waiting,
    Running,
    Passed,
    Refused(String),
}

fn check(store: &Store, copies: &[DraftAttachment]) -> anyhow::Result<()> {
    for part in store.draft_attachments(copies)? {
        scan::attachment_in_time_cancelable(part.data, part.filename, None)?;
    }
    Ok(())
}

impl ComposeView {
    fn has_saved_forward(&self) -> bool {
        self.kind == ComposeKind::Forward && !self.saved_attachments.is_empty()
    }

    pub fn check_saved_forward(&mut self, cx: &mut Context<Self>) {
        let refused = matches!(&self.saved_check, Check::Refused(why) if self.error.as_ref() == Some(why));
        if refused || self.error.as_deref() == Some(CHECKING) {
            self.error = None;
        }
        if !self.has_saved_forward() {
            self.saved_check = Check::Waiting;
            return;
        }
        let Some(store) = self.store.clone() else { return };
        let copies = self.saved_attachments.clone();
        self.saved_check = Check::Running;
        let current = copies.clone();
        let task = scan::on_own_thread(move || check(&store, &copies));
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|| Err(anyhow::anyhow!("The attachment check stopped.")));
            let _ = this.update(cx, |view, cx| {
                // Removing a file starts a check of the remaining copies.
                if view.saved_attachments != current {
                    return;
                }
                view.saved_check = match result {
                    Ok(()) => {
                        if view.error.as_deref() == Some(CHECKING) {
                            view.error = None;
                        }
                        Check::Passed
                    }
                    Err(e) => {
                        let why = format!("Could not send the forwarded attachments. {e}");
                        view.error = Some(why.clone());
                        Check::Refused(why)
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn saved_forward_ready(&self) -> bool {
        !self.has_saved_forward() || matches!(self.saved_check, Check::Passed)
    }

    pub(super) fn saved_forward_blocked(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if !self.has_saved_forward() {
            return None;
        }
        let reason = match &self.saved_check {
            Check::Passed => return None,
            Check::Running => return Some(CHECKING.into()),
            Check::Waiting | Check::Refused(_) => CHECKING.into(),
        };
        self.check_saved_forward(cx);
        Some(reason)
    }
}
