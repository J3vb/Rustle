//! Switching between the mail, calendar and contacts screens, and the account form.

use rustle_engine::setup::SetupAttempt;

use super::*;

impl MailView {
    pub(super) fn cancel_setup(&mut self) -> bool {
        if let Some(attempt) = &self.form_attempt
            && !attempt.is_removal()
            && !attempt.cancel()
        {
            // The final write is already underway. Let its response close the form.
            return false;
        }
        self.form_attempt = None;
        true
    }

    fn cancel_sign_in(&mut self) -> bool {
        !self.form_attempt.as_ref().is_some_and(SetupAttempt::is_removal) && self.cancel_setup()
    }

    pub fn open_form(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if !self.cancel_setup() {
            return;
        }
        let form = cx.new(|cx| AccountForm::new(mode, cx));
        let events = cx.subscribe(&form, |this: &mut Self, form, ev: &FormEvent, cx| match ev {
            FormEvent::Send(cmd) => {
                if let Command::RemoveAccount(account) = **cmd
                    && this.asks_before_removing(account, &form, cx)
                {
                    return;
                }
                this.offer_setup(&form, (**cmd).clone(), cx);
            }
            FormEvent::SwitchSignIn { kind, app_password } => {
                if this.cancel_sign_in() {
                    form.update(cx, |f, cx| {
                        f.busy = false;
                        f.set_sign_in(*kind, *app_password, cx);
                    });
                    if *app_password {
                        this.pending_focus = Some(form.read(cx).password_focus(cx));
                        cx.notify();
                    }
                }
            }
            FormEvent::SaveSignature { account, text } => this.save_signature(*account, text, cx),
            FormEvent::SaveAliases { account, aliases } => this.save_aliases(*account, aliases, cx),
            FormEvent::SaveName { account, name } => this.save_account_name(*account, name, cx),
            FormEvent::SaveCalendarAddress { account, text } => {
                let result = rustle_engine::calendar::set_calendar_address(this.state.store(), *account, text);
                if result.is_ok() {
                    this.engine.send(Command::SyncAccount(*account));
                }
                form.update(cx, |f, cx| f.calendar_address_result(result, cx));
            }
            FormEvent::SaveColour { account, colour } => this.save_account_colour(*account, *colour, cx),
            FormEvent::Close => this.close_form(cx),
        });
        self.pending_focus = Some(form.read(cx).first_field(cx));
        self.forget_remove_question();
        self.form = Some(Open::new(form, events));
        cx.notify();
    }

    /// Hand what the account form asks for to the engine.
    pub(super) fn offer_setup(&mut self, form: &Entity<AccountForm>, cmd: Command, cx: &mut Context<Self>) {
        if !self.cancel_sign_in() {
            return;
        }
        let attempt = match cmd {
            Command::RemoveAccount(_) => SetupAttempt::for_removal(),
            _ => SetupAttempt::default(),
        };
        if self.engine.offer_with_attempt(cmd, Some(attempt.clone())) {
            self.form_attempt = Some(attempt);
        } else {
            form.update(cx, |f, cx| f.set_error("Rustle could not start sign-in. Try again.".into(), cx));
        }
    }

    pub(super) fn close_form(&mut self, cx: &mut Context<Self>) {
        if !self.cancel_setup() {
            return;
        }
        self.form = None;
        self.forget_remove_question();
        self.pending_focus = Some(self.focus.clone());
        cx.notify();
    }

    pub fn show_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.invite_confirm.clear();
        if screen == Screen::Contacts && self.screen != Screen::Contacts {
            // People from mail that came in since the last look.
            let store = self.state.store().clone();
            self.contacts.update(cx, |c, cx| c.reload(&store, cx));
        }
        self.screen = screen;
        self.close_pickers();
        self.search_panel.open = false;
        self.search_panel.suggest_open = false;
        self.pending_focus = Some(self.screen_focus(cx));
        cx.notify();
    }

    /// Where the keyboard goes on the screen that is shown.
    pub(super) fn screen_focus(&self, cx: &gpui::App) -> FocusHandle {
        match self.screen {
            Screen::Mail => self.focus.clone(),
            Screen::Calendar => self.calendar.read(cx).focus_handle(cx),
            Screen::Contacts => self.contacts.read(cx).focus_handle(cx),
        }
    }

    pub(super) fn show_contacts(&mut self, _: &ShowContacts, _: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(Screen::Contacts, cx);
    }

    /// The address books changed: show it when the contacts screen is open.
    pub(super) fn contacts_see(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        let changed = matches!(event, Event::ContactsSynced { changed: true, .. } | Event::AccountRemoved { .. });
        if changed && self.screen == Screen::Contacts {
            let store = self.state.store().clone();
            self.contacts.update(cx, |c, cx| c.reload(&store, cx));
        }
    }

    pub(super) fn show_mail(&mut self, _: &ShowMail, _: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(Screen::Mail, cx);
    }

    pub(super) fn show_calendar(&mut self, _: &ShowCalendar, _: &mut Window, cx: &mut Context<Self>) {
        self.show_screen(Screen::Calendar, cx);
    }

    /// Discard late responses from another form or a previous browser window.
    pub(super) fn current_event(
        &mut self,
        event: rustle_engine::Event,
        cx: &mut Context<Self>,
    ) -> Option<rustle_engine::Event> {
        use rustle_engine::Event;
        let Event::SetupFinished { attempt, result } = event else { return Some(event) };
        if self.form_attempt.as_ref() == Some(&attempt) || matches!(*result, Event::AccountRemoved { .. }) {
            // The account is gone for every window. Run the normal refresh and reader notifications.
            return Some(*result);
        }
        if attempt.is_removal()
            && let Event::AccountSetupFailed { error, .. } = result.as_ref()
        {
            // The user closed the form. Report the failure without touching a newer sign-in.
            self.state.status = Status::Error(format!("Could not remove the account: {error}"));
            cx.notify();
            return None;
        }
        if !matches!(*result, Event::AccountSetupFailed { .. }) {
            self.state.reload();
            cx.notify();
        }
        None
    }

    pub(super) fn form_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        let Some(form) = self.form.as_deref().cloned() else { return };
        let account = match form.read(cx).mode {
            Mode::Add => None,
            Mode::Existing { account, .. } => Some(account),
        };
        match event {
            Event::AccountAdded { .. } if account.is_none() => {
                self.form_attempt = None;
                self.close_form(cx);
            }
            Event::SignedIn { account: id } | Event::AccountRemoved { account: id } if account == Some(*id) => {
                self.form_attempt = None;
                self.close_form(cx);
            }
            Event::AccountSetupFailed { account: id, error } if account == *id => {
                self.form_attempt = None;
                form.update(cx, |f, cx| f.set_failure(error.clone(), cx));
            }
            _ => {}
        }
    }

    pub(super) fn open_account(&mut self, account: rustle_domain::AccountId, cx: &mut Context<Self>) {
        if !self.cancel_setup() {
            return;
        }
        let Some(t) = self.state.accounts.iter().find(|t| t.account.id == account) else { return };
        let mode = Mode::Existing {
            account,
            email: t.account.config.email.clone(),
            auth: t.account.config.auth,
            provider: t.account.config.provider,
        };
        let config = t.account.config.clone();
        let colour = self.account_colour(account);
        self.open_form(mode, cx);
        let signature = self.state.store().signature(account).unwrap_or_default();
        let aliases = self.state.store().aliases(account).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the send-as addresses");
            Vec::new()
        });
        let calendar = rustle_engine::calendar::calendar_address(self.state.store(), account);
        if let Err(e) = &calendar {
            tracing::warn!(error = %e, "could not read the calendar address");
        }
        if let Some(form) = &self.form {
            form.update(cx, |f, cx| {
                f.set_current(&config, cx);
                f.set_colour(colour, cx);
                f.set_signature(signature, cx);
                f.set_aliases(&aliases, cx);
                match calendar {
                    Ok(url) => f.set_calendar_address(url.unwrap_or_default(), cx),
                    Err(e) => f.calendar_address_unreadable(format!("Could not read the calendar address: {e}"), cx),
                }
            });
        }
    }
}
