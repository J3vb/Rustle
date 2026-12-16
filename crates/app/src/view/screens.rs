//! Switching between the mail, calendar and contacts screens, and the account form.

use super::*;

/// A small text button with its keyboard shortcut shown in mono.
pub(super) fn screen_tab(
    id: &'static str,
    picture: Icon,
    label: &'static str,
    chosen: bool,
) -> gpui::Stateful<gpui::Div> {
    let color = if chosen { Theme::text() } else { Theme::muted() };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .gap(px(6.))
        .h_full()
        .px(px(12.))
        .cursor_pointer()
        .text_color(color)
        // The chosen screen has an orange line under it.
        .border_b_2()
        .border_color(if chosen { Theme::accent() } else { gpui::transparent_black() })
        .when(!chosen, |d| d.hover(|s| s.text_color(Theme::text())))
        .child(icon(picture, 14., color))
        .child(label)
}

impl MailView {
    pub fn open_form(&mut self, mode: Mode, cx: &mut Context<Self>) {
        let form = cx.new(|cx| AccountForm::new(mode, cx));
        self._form_sub = Some(cx.subscribe(&form, |this: &mut Self, _, ev: &FormEvent, cx| match ev {
            FormEvent::Send(cmd) => this.engine.send((**cmd).clone()),
            FormEvent::SaveSignature { account, text } => this.save_signature(*account, text, cx),
            FormEvent::SaveAliases { account, aliases } => this.save_aliases(*account, aliases, cx),
            FormEvent::SaveName { account, name } => this.save_account_name(*account, name, cx),
            FormEvent::SaveCalendarAddress { account, text } => {
                let result = rustle_engine::calendar::set_calendar_address(this.state.store(), *account, text);
                if result.is_ok() {
                    this.engine.send(Command::SyncAccount(*account));
                }
                if let Some(form) = &this.form {
                    form.update(cx, |f, cx| f.calendar_address_result(result, cx));
                }
            }
            FormEvent::Close => this.close_form(cx),
        }));
        self.pending_focus = Some(form.read(cx).first_field(cx));
        self.form = Some(form);
        cx.notify();
    }

    pub(super) fn close_form(&mut self, cx: &mut Context<Self>) {
        self.form = None;
        self._form_sub = None;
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
        self.move_menu = false;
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

    pub(super) fn form_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        use rustle_engine::Event;
        let Some(form) = self.form.clone() else { return };
        match event {
            Event::AccountAdded { .. } | Event::SignedIn { .. } | Event::AccountRemoved { .. } => self.close_form(cx),
            Event::AccountSetupFailed { error, .. } => form.update(cx, |f, cx| f.set_failure(error.clone(), cx)),
            _ => {}
        }
    }

    pub(super) fn open_account(&mut self, account: rustle_domain::AccountId, cx: &mut Context<Self>) {
        let Some(t) = self.state.accounts.iter().find(|t| t.account.id == account) else { return };
        let mode = Mode::Existing {
            account,
            email: t.account.config.email.clone(),
            auth: t.account.config.auth,
            provider: t.account.config.provider,
        };
        let config = t.account.config.clone();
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
