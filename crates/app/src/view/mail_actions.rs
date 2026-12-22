//! What can be done with the selected mail: read, flag, archive, spam, move, attachments.

use super::*;

impl MailView {
    pub(super) fn toggle_read(&mut self, _: &ToggleRead, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.toggle_read();
        self.send_all(cmds);
        cx.notify();
    }

    pub(super) fn toggle_flag(&mut self, _: &ToggleFlag, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.toggle_flag();
        self.send_all(cmds);
        cx.notify();
    }

    pub(super) fn archive_message(&mut self, _: &ArchiveMessage, _: &mut Window, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.archive_selected();
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    pub(super) fn toggle_spam(&mut self, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.toggle_spam();
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    pub(super) fn mark_all_read(&mut self, _: &MarkAllRead, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.mark_all_read();
        self.send_all(cmds);
        cx.notify();
    }

    pub(super) fn empty_folder(&mut self, cx: &mut Context<Self>) {
        self.move_menu = false;
        let cmds = self.state.empty_folder();
        self.send_all(cmds);
        self.after_selection(None, cx);
    }

    /// A double-click, or the menu: the one chosen mail gets a window of its own.
    pub(super) fn pop_out_selected(&mut self, cx: &mut Context<Self>) {
        if self.state.selection_len() != 1 {
            return;
        }
        if let Some(id) = self.state.selected().map(|m| m.id) {
            self.pop_out(id, cx);
        }
    }

    pub(super) fn move_selected_to(&mut self, to: rustle_domain::FolderId, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.move_menu) || !self.picker_still_applies(cx) {
            return;
        }
        let cmds = self.state.move_selected(to);
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    pub(super) fn drop_on_folder(
        &mut self,
        dragged: &DraggedMessage,
        to: rustle_domain::FolderId,
        cx: &mut Context<Self>,
    ) {
        let cmds = self.state.move_messages(&dragged.ids, to);
        self.send_all(cmds);
        self.after_selection(self.state.selected_message, cx);
    }

    pub(super) fn retry_body(&mut self, cx: &mut Context<Self>) {
        let cmds = self.state.retry_body();
        self.send_all(cmds);
        cx.notify();
    }

    /// Save an attachment to Downloads and open it with its default app, off the UI thread.
    /// Programs and scripts are saved but never opened.
    pub(super) fn open_attachment(&mut self, message: MessageId, att: AttachmentInfo, cx: &mut Context<Self>) {
        if self.refuse_if_flagged(message, &att, cx) {
            return;
        }
        let Some(store) = self.store_if_unlocked(cx) else {
            return;
        };
        let Some(dir) = crate::attachments::download_dir() else {
            self.state.status = Status::Error("no Downloads folder found".into());
            cx.notify();
            return;
        };
        let locked = self.lock_flag(cx);
        let span = self.attachment_span("open", message, Some(att.index));
        let task = crate::scan::on_own_thread(move || {
            let _span = span.entered();
            let bytes = {
                let raw = store.get_body(message)?.ok_or_else(|| anyhow::anyhow!("message is not downloaded yet"))?;
                rustle_protocol::mime::attachment_bytes(&raw, att.index)
                    .ok_or_else(|| anyhow::anyhow!("attachment not found"))?
            };
            // Drop the Store handle before scanning so locking does not keep the DB key alive.
            drop(store);
            let (path, checked) =
                crate::attachments::save_bytes(bytes, message, att.index, &att.filename, &dir, Some(&locked))?;
            if locked.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(anyhow::anyhow!("Rustle locked before the file could be opened"));
            }
            let opened = crate::attachments::safe_to_open(&path);
            if opened {
                let _starting = crate::spawn::lock();
                open::that_detached(&path)?;
            } else {
                tracing::warn!(index = att.index, "attachment can run code; saved but not opened");
            }
            anyhow::Ok((path, opened, checked))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|| Err(anyhow::anyhow!("the save stopped")));
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok((path, true, checked)) => Status::Ok(crate::scan::saved_status(&path, checked)),
                    Ok((path, false, checked)) => Status::Ok(format!(
                        "Saved {} but did not open it: this kind of file can run programs.{}",
                        path.display(),
                        crate::scan::not_checked_note(checked)
                    )),
                    Err(e) => {
                        let kind = crate::attachments::failure_for_log(&e);
                        tracing::warn!(kind, "could not open attachment");
                        Status::Error(format!("Attachment: {e:#}"))
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }
}
