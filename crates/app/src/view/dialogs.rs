//! The password and folder-name dialogs.

use super::*;

impl MailView {
    pub fn use_security(&mut self, security: Option<Security>, cx: &mut Context<Self>) {
        self.security = security;
        self.watch_away(cx);
    }

    pub(super) fn ask_password(&mut self, ask: PasswordAsk, cx: &mut Context<Self>) {
        let Some(security) = self.security.clone() else { return };
        if self.password_dialog.is_some() || self.form.is_some() || self.settings_view.is_some() {
            return;
        }
        let dialog = cx.new(|cx| PasswordDialog::new(ask, security, cx));
        let events = cx.subscribe(&dialog, move |this: &mut Self, _, ev: &PasswordDialogEvent, cx| {
            match ev {
                PasswordDialogEvent::Done(_) if ask == PasswordAsk::Phone => this.open_phone_window(cx),
                PasswordDialogEvent::Done(line) => {
                    this.state.status = Status::Ok((*line).into());
                    this.password_changed();
                }
                PasswordDialogEvent::Close => {}
            }
            this.password_dialog = None;
            this.pending_focus = Some(this.focus.clone());
            cx.notify();
        });
        self.pending_focus = Some(dialog.read(cx).first_field(cx));
        self.password_dialog = Some(Open::new(dialog, events));
        cx.notify();
    }

    pub(super) fn ask_folder(&mut self, ask: FolderAsk, cx: &mut Context<Self>) {
        if self.folder_dialog.is_some() || self.form.is_some() || self.settings_view.is_some() {
            return;
        }
        let dialog = cx.new(|cx| FolderDialog::new(ask, cx));
        let events = cx.subscribe(&dialog, |this: &mut Self, _, ev: &FolderDialogEvent, cx| {
            if let FolderDialogEvent::Do(command) = ev {
                if let Command::RenameFolder { folder, .. }
                | Command::DeleteFolder(folder)
                | Command::ExpungeFolder(folder) = command.as_ref()
                {
                    this.state.note_folder_edit(folder.id);
                }
                this.engine.send(command.as_ref().clone());
            }
            this.close_folder_dialog(cx);
        });
        self.pending_focus = Some(dialog.read(cx).first_field(cx));
        self.folder_dialog = Some(Open::new(dialog, events));
        cx.notify();
    }

    pub(super) fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.folder_dialog = None;
        self.pending_focus = Some(self.focus.clone());
        cx.notify();
    }
}
