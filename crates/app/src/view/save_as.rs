//! Save an attachment where the user picks, without keeping the store alive while the dialog is open.

use gpui::Context;
use gpui::prelude::*;
use rustle_domain::{AttachmentInfo, MessageId};

use super::MailView;
use crate::state::Status;

impl MailView {
    /// Ask where to save an attachment, then write it there. The file is not opened.
    pub(super) fn save_attachment_as(&mut self, message: MessageId, att: AttachmentInfo, cx: &mut Context<Self>) {
        let dir = crate::attachments::download_dir().unwrap_or_default();
        let name = crate::attachments::safe_file_name(&att.filename);
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(path))) => {
                    // The store is taken only now: a save window left open while Rustle locked
                    // must not keep the key alive, nor write the attachment after the lock.
                    let store = match this.update(cx, |view, cx| view.store_if_unlocked(cx)) {
                        Ok(Some(store)) => store,
                        Ok(None) => {
                            tracing::info!("save window answered after a lock; nothing saved");
                            return;
                        }
                        Err(_) => {
                            tracing::info!("save window answered after its window closed; nothing saved");
                            return;
                        }
                    };
                    cx.background_spawn(async move {
                        crate::attachments::save_to(&store, message, att.index, &path)?;
                        anyhow::Ok(path)
                    })
                    .await
                }
                // The save window was closed without picking a place.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => Err(e),
            };
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok(path) => Status::Ok(format!("Saved {}", path.display())),
                    Err(e) => {
                        tracing::warn!(error = %e, "could not save attachment");
                        Status::Error(format!("Attachment: {e}"))
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }
}
