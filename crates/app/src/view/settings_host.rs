//! The settings dialog in the main window, and putting its choices to work.

use super::*;

mod own_data;

impl MailView {
    /// Use the settings stored in this file, and save later changes there.
    pub fn use_settings(&mut self, file: SettingsFile, cx: &mut Context<Self>) {
        let (settings, problem) = file.load_checked();
        self.settings = settings;
        if let Some(problem) = problem {
            self.state.show_settings_problem(problem);
        }
        crate::spellcheck::use_language(&self.settings.spell_language);
        self.settings_file = file;
        let cmds = self.state.set_ask_before_web_pictures(self.settings.ask_before_web_pictures);
        self.send_all(cmds);
        self.state.set_conversations(self.settings.conversations);
        self.state.set_list_order(self.settings.list_order);
        let (mode, week_numbers) = (self.settings.calendar_mode, self.settings.calendar_week_numbers);
        self.calendar.update(cx, |c, cx| {
            c.use_mode(mode, cx);
            c.set_week_numbers(week_numbers, cx);
        });
        cx.notify();
    }

    /// Where the user's own Gmail and Outlook sign-in ids are kept, for Settings to show and save.
    pub fn use_oauth_file(&mut self, file: std::path::PathBuf) {
        self.oauth_file = Some(file);
    }

    pub(super) fn open_settings(&mut self, _: &OpenSettings, _: &mut Window, cx: &mut Context<Self>) {
        self.show_settings(cx);
    }

    pub fn show_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_view.is_some() || self.form.is_some() || self.event_form.is_some() || self.web_form.is_some() {
            return;
        }
        self.move_menu = false;
        let (settings, fonts) = (self.settings.clone(), crate::settings_view::fonts_to_offer(cx));
        let trusted = self.state.store().picture_sender_count().unwrap_or(0);
        // A slot that cannot be read right now: show what the lock watch last knew.
        let lock = self.security.as_ref().map(|s| s.password_known().unwrap_or(self.away.away.password_set));
        // Not in the demo: that would make Windows start the demo.
        let autostart = self.security.as_ref().and_then(|_| crate::autostart::current());
        let own_folder_order = !self.state.order.folders.is_empty();
        let own_account_order = !self.state.order.accounts.is_empty();
        let log_dir = self.log_dir.clone();
        let about = self.about_update(cx);
        let oauth_file = self.oauth_file.clone();
        let view = cx.new(|cx| {
            let mut view = SettingsView::new(settings, fonts, trusted, cx).with_lock(lock);
            view.own_folder_order = own_folder_order;
            view.own_account_order = own_account_order;
            view.autostart = autostart;
            view.tray = crate::tray::active();
            view.log_dir = log_dir;
            view.about = about;
            if let Some(file) = oauth_file {
                view.use_oauth_file(file, cx);
            }
            view
        });
        let events = cx.subscribe(&view, |this: &mut Self, _, ev: &SettingsEvent, cx| match ev {
            SettingsEvent::Changed(new) => this.apply_settings(new.clone(), cx),
            SettingsEvent::StandardFolderOrder => this.reset_folder_order(cx),
            SettingsEvent::StandardAccountOrder => this.reset_account_order(cx),
            SettingsEvent::ExportSupportBundle => this.export_support_bundle(cx),
            SettingsEvent::ExportOwnData => this.export_own_data(cx),
            SettingsEvent::ImportOwnData => this.import_own_data(cx),
            SettingsEvent::CheckUpdate => {
                let cmds = this.state.check_update();
                this.send_all(cmds);
                this.settings_see_update(cx);
            }
            SettingsEvent::UpdateButton(shown) => {
                this.update_clicked(shown, cx);
                this.settings_see_update(cx);
            }
            SettingsEvent::OpenLink(url) => this.open_web_link(url, cx),
            SettingsEvent::ForgetPictureSenders => {
                match this.state.store().forget_picture_senders() {
                    Ok(n) => tracing::info!(senders = n, "always-show-pictures list emptied"),
                    Err(e) => tracing::error!(error = %e, "could not empty the always-show-pictures list"),
                }
                cx.notify();
            }
            SettingsEvent::Password(ask) => {
                this.close_settings(cx);
                this.ask_password(*ask, cx);
            }
            SettingsEvent::SetUpPhone => {
                this.close_settings(cx);
                this.set_up_phone(cx);
            }
            SettingsEvent::LockNow => {
                this.close_settings(cx);
                this.lock_now(crate::away::Why::Asked, cx);
            }
            SettingsEvent::Close => this.close_settings(cx),
        });
        self.pending_focus = Some(view.read(cx).focus_handle(cx));
        self.settings_view = Some(Open::new(view, events));
        cx.notify();
    }

    fn about_update(&self, cx: &App) -> crate::settings_view::AboutUpdate {
        crate::settings_view::AboutUpdate {
            update: self.state.update.clone(),
            check: self.state.update_check.clone(),
            unsaved_contact: !self.reader && self.contacts.read(cx).has_unsaved_contact(cx),
            unsaved_group_input: !self.reader && self.contacts.read(cx).has_unsaved_group_input(cx),
        }
    }

    /// Keep the About tab in step with the updates: after an engine event or a click.
    pub(super) fn settings_see_update(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.settings_view.as_deref().cloned() else { return };
        let about = self.about_update(cx);
        view.update(cx, |v, cx| {
            if v.about != about {
                v.about = about;
                cx.notify();
            }
        });
    }

    pub(super) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings_view = None;
        self.pending_focus = Some(match &self.compose {
            Some(compose) => compose.read(cx).first_field(cx),
            None => self.screen_focus(cx),
        });
        cx.notify();
    }

    pub(super) fn save_settings(&mut self, cx: &mut Context<Self>) {
        let failed = match self.settings_file.save(&self.settings) {
            Ok(()) => false,
            Err(e) => {
                tracing::warn!(error = %e, "could not save settings");
                self.state.status = Status::Error("Save failed. Settings apply only until you quit.".into());
                true
            }
        };
        if let Some(view) = &self.settings_view {
            view.update(cx, |v, cx| {
                v.save_failed = failed;
                cx.notify();
            });
        }
        cx.notify();
    }

    /// Put new settings to work and save them.
    pub fn apply_settings(&mut self, new: Settings, cx: &mut Context<Self>) {
        if new == self.settings {
            return;
        }
        tracing::info!(settings = ?new, "settings changed");
        if new.check_updates != self.settings.check_updates {
            self.engine.send(Command::SetUpdateCheck(new.check_updates));
        }
        if new.sync_minutes != self.settings.sync_minutes {
            self.engine.send(Command::SetSyncInterval(new.sync_interval()));
        }
        if let Some(compose) = &self.compose {
            let line_px = new.line_spacing.line_px();
            compose.update(cx, |v, cx| v.set_line_px(line_px, cx));
        }
        self.popped_take_settings(&new, cx);
        let cmds = self.state.set_ask_before_web_pictures(new.ask_before_web_pictures);
        self.send_all(cmds);
        self.state.set_conversations(new.conversations);
        self.state.set_list_order(new.list_order);
        crate::spellcheck::use_language(&new.spell_language);
        let reminders_on = new.calendar_reminders && !self.settings.calendar_reminders;
        let week_numbers = new.calendar_week_numbers;
        self.calendar.update(cx, |c, cx| c.set_week_numbers(week_numbers, cx));
        if new.mail_look != self.settings.mail_look {
            // The new choice counts for the open mail too, whatever was picked on it.
            self.look_choice = None;
        }
        self.settings = new;
        self.save_settings(cx);
        if reminders_on {
            self.plan_reminders(cx);
            self.check_reminders(cx);
        }
        // Other text size, font or spacing: the measured line heights no longer fit.
        self.line_window.borrow_mut().forget();
        self.readers_take_settings(cx);
        cx.notify();
    }

    /// The font for the whole window.
    pub(super) fn font_family(&self) -> SharedString {
        if self.settings.font.is_empty() { Theme::font_family().into() } else { self.settings.font.clone().into() }
    }

    /// Dark or light, as chosen (or as Windows is). A change redraws every window of Rustle.
    pub(super) fn use_colours(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._appearance_sub.is_none() {
            self._appearance_sub = Some(cx.observe_window_appearance(window, |_, _, cx| cx.notify()));
        }
        if crate::theme::use_appearance(self.settings.appearance, window.appearance()) {
            tracing::info!(light = crate::theme::is_light(), "colours changed");
            cx.defer(|cx| cx.refresh_windows());
        }
    }

    /// How much bigger (or smaller) than Normal everything is drawn.
    pub(super) fn text_scale(&self) -> f32 {
        self.settings.text_size.base_px() / 16.
    }
}
