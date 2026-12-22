//! Save an attachment where the user picks, without keeping the store alive while the dialog is open.

use gpui::Context;
use rustle_domain::{AttachmentInfo, MessageId};

use super::MailView;
use crate::state::Status;

/// Preview detection can use MIME type. Opening a file on disk depends on its
/// final extension. A missing or mismatched extension must never imply Open.
#[derive(Clone, Copy)]
pub(super) enum PreviewAction {
    Open(&'static str),
    Save,
}

impl PreviewAction {
    pub(super) fn for_name(filename: &str, extension: &str, label: &'static str) -> Self {
        let name = crate::attachments::safe_file_name(filename);
        let path = std::path::Path::new(&name);
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
            && crate::attachments::safe_to_open(path)
        {
            Self::Open(label)
        } else {
            Self::Save
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Open(label) => label,
            Self::Save => "Save as…",
        }
    }

    pub(super) fn run(self, view: &mut MailView, id: MessageId, att: AttachmentInfo, cx: &mut Context<MailView>) {
        match self {
            Self::Open(_) => view.open_attachment(id, att, cx),
            Self::Save => view.save_attachment_as(id, att, cx),
        }
    }
}

impl MailView {
    /// Ask where to save an attachment, then write it there. The file is not opened.
    pub(super) fn save_attachment_as(&mut self, message: MessageId, att: AttachmentInfo, cx: &mut Context<Self>) {
        if self.refuse_if_flagged(message, &att, cx) {
            return;
        }
        let span = self.attachment_span("save_as", message, Some(att.index));
        let dir = crate::attachments::download_dir().unwrap_or_default();
        let name = crate::attachments::safe_file_name(&att.filename);
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(path))) => {
                    // The store is taken only now: a save window left open while Rustle locked
                    // must not keep the key alive, nor write the attachment after the lock.
                    let (store, locked) = match this
                        .update(cx, |view, cx| view.store_if_unlocked(cx).map(|store| (store, view.lock_flag(cx))))
                    {
                        Ok(Some(both)) => both,
                        Ok(None) => {
                            tracing::info!("save window answered after a lock; nothing saved");
                            return;
                        }
                        Err(_) => {
                            tracing::info!("save window answered after its window closed; nothing saved");
                            return;
                        }
                    };
                    // On a thread of its own: the virus check may be slow.
                    crate::scan::on_own_thread(move || {
                        let _span = span.entered();
                        let bytes = {
                            let raw = store
                                .get_body(message)?
                                .ok_or_else(|| anyhow::anyhow!("message is not downloaded yet"))?;
                            rustle_protocol::mime::attachment_bytes(&raw, att.index)
                                .ok_or_else(|| anyhow::anyhow!("attachment not found"))?
                        };
                        drop(store);
                        let checked = crate::attachments::save_bytes_to(
                            bytes,
                            message,
                            att.index,
                            &att.filename,
                            &path,
                            Some(&locked),
                        )?;
                        anyhow::Ok((path, checked))
                    })
                    .await
                    .unwrap_or_else(|| Err(anyhow::anyhow!("the save stopped")))
                }
                // The save window was closed without picking a place.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => Err(e),
            };
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok((path, checked)) => Status::Ok(crate::scan::saved_status(&path, checked)),
                    Err(e) => {
                        let kind = crate::attachments::failure_for_log(&e);
                        tracing::warn!(kind, "could not save attachment");
                        Status::Error(format!("Attachment: {e:#}"))
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::PreviewAction;

    #[test]
    fn a_preview_does_not_authorize_opening_a_file_by_mime_alone() {
        let pdf = |name| PreviewAction::for_name(name, "pdf", "Open in PDF app").label();
        assert_eq!(pdf("offer.PDF"), "Open in PDF app");
        assert_eq!(pdf("offer"), "Save as…");
        assert_eq!(pdf("offer.pdf.exe"), "Save as…");
        assert_eq!(pdf("offer.xlsx"), "Save as…");
    }
}
