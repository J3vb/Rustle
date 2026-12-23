//! Changing an existing account in the account form: its name and, for
//! accounts with their own servers, the servers.

use gpui::prelude::*;
use gpui::{App, Context, FocusHandle, Focusable, Window, div, px};
use rustle_domain::{AccountConfig, AuthKind, Provider, ServerConfig};
use rustle_engine::Command;

use super::parts::{button, label, tab};
use super::{AccountForm, FormEvent, GMAIL_APP_PASSWORDS, Mode};
use crate::theme::{Theme, scaled};

impl AccountForm {
    /// Show the signature that is stored for this account.
    pub fn set_signature(&mut self, text: String, cx: &mut Context<Self>) {
        self.signature.update(cx, |a, cx| a.set_text(text, 0, cx));
        self.signature_saved = false;
    }

    pub fn signature_text(&self, cx: &App) -> String {
        self.signature.read(cx).text().to_string()
    }

    pub(super) fn save_signature(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        let text = self.signature_text(cx).trim().to_string();
        cx.emit(FormEvent::SaveSignature { account, text });
    }

    /// The view stored the signature.
    pub fn signature_was_saved(&mut self, cx: &mut Context<Self>) {
        self.signature_saved = true;
        cx.notify();
    }

    /// Show the calendar address that is stored for this account.
    pub fn set_calendar_address(&mut self, text: String, cx: &mut Context<Self>) {
        self.calendar_stored = text.clone();
        self.calendar_address.update(cx, |i, cx| i.set_text(text, cx));
        self.calendar_saved = false;
        self.calendar_error = None;
    }

    /// Reading the stored address failed: say so and offer no Save.
    pub fn calendar_address_unreadable(&mut self, error: String, cx: &mut Context<Self>) {
        self.calendar_unreadable = true;
        self.calendar_saved = false;
        self.calendar_error = Some(error);
        cx.notify();
    }

    pub(super) fn save_calendar_address(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        if self.calendar_unreadable {
            return;
        }
        let text = self.calendar_address.read(cx).text().to_string();
        cx.emit(FormEvent::SaveCalendarAddress { account, text });
    }

    /// The view stored the address (as cleaned up) or refused it.
    pub fn calendar_address_result(&mut self, result: Result<Option<String>, String>, cx: &mut Context<Self>) {
        match result {
            Ok(url) => {
                self.set_calendar_address(url.unwrap_or_default(), cx);
                self.calendar_saved = true;
            }
            Err(e) => {
                self.calendar_saved = false;
                self.calendar_error = Some(e);
            }
        }
        cx.notify();
    }

    pub fn password_focus(&self, cx: &App) -> FocusHandle {
        self.password.read(cx).focus_handle(cx)
    }

    fn choose_gmail_login(&mut self, app_password: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.set_app_password(app_password, cx);
        if app_password && self.app_password {
            window.focus(&self.password_focus(cx), cx);
        } else {
            // Escape still belongs to the dialog when the password field disappears.
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn gmail_controls(&self, mut body: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        body = body.child(
            div()
                .flex()
                .gap(px(6.))
                .child(
                    tab("gmail-browser", "Sign in with Google", !self.app_password)
                        .on_click(cx.listener(|t, _, w, cx| t.choose_gmail_login(false, w, cx))),
                )
                .child(
                    tab("gmail-app-password", "Use an app password", self.app_password)
                        .on_click(cx.listener(|t, _, w, cx| t.choose_gmail_login(true, w, cx))),
                ),
        );
        if self.app_password {
            body = body.child(label("App password", self.password.clone())).child(
                div().text_xs().text_color(Theme::muted()).child(format!(
                    "Create one at {GMAIL_APP_PASSWORDS} (needs 2-step verification). Rustle connects to imap.gmail.com and smtp.gmail.com."
                )),
            );
        } else {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("Your browser opens so you can sign in with Google. Rustle never sees your password."),
            );
        }
        body
    }

    /// Fill the fields of an existing account with how it is set up now.
    pub fn set_current(&mut self, cfg: &AccountConfig, cx: &mut Context<Self>) {
        self.name.update(cx, |i, cx| i.set_text(cfg.display_name.clone(), cx));
        self.imap_host.update(cx, |i, cx| i.set_text(cfg.imap.host.clone(), cx));
        self.imap_port.update(cx, |i, cx| i.set_text(cfg.imap.port.to_string(), cx));
        self.smtp_host.update(cx, |i, cx| i.set_text(cfg.smtp.host.clone(), cx));
        self.smtp_port.update(cx, |i, cx| i.set_text(cfg.smtp.port.to_string(), cx));
        self.current = Some(cfg.clone());
        self.name_saved = false;
    }

    /// Servers can be changed for accounts with their own servers and a password.
    pub(super) fn servers_editable(&self) -> bool {
        self.current.as_ref().is_some_and(|c| c.provider == Provider::Custom && c.auth == AuthKind::Password)
    }

    pub(super) fn remove(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        let warning = rustle_engine::setup::ACCOUNT_REMOVAL_WARNING;
        if !self.confirm_remove || self.error.as_deref() != Some(warning) {
            self.confirm_remove = true;
            self.show_error(warning.into(), cx);
            return;
        }
        self.busy = true;
        cx.emit(FormEvent::Send(Box::new(Command::RemoveAccount(account))));
    }

    /// "Keep account" on the question about a message being written: as before the first click.
    pub(crate) fn removal_called_off(&mut self, cx: &mut Context<Self>) {
        self.busy = false;
        self.confirm_remove = false;
        self.clear_error();
        cx.notify();
    }

    pub(super) fn warn_about_reset(&mut self, servers: (ServerConfig, ServerConfig), cx: &mut Context<Self>) {
        let calendar = if self.calendar_address_goes(&servers, cx) {
            " The calendar address you typed belongs to the previous server: it is cleared with its calendars, \
             so your new password is not sent there. Type it again if it is still right."
        } else {
            ""
        };
        self.show_error(
            format!(
                "Changing IMAP to {}:{} clears cached mail and permanently removes local snoozes. \
                 Rustle will download mail again and pause move rules until you choose their destinations. \
                 Queued drafts stay local. Reopening and closing a draft uploads it to the new server. \
                 Copies on the previous server may remain there.{calendar}",
                servers.0.host, servers.0.port
            ),
            cx,
        );
        self.confirm_remove = false;
        self.confirm_reset = Some(servers);
    }

    /// Will the engine clear the typed calendar address when the account moves to `servers`?
    fn calendar_address_goes(&self, servers: &(ServerConfig, ServerConfig), cx: &mut Context<Self>) -> bool {
        let Some(current) = &self.current else { return false };
        let typed = rustle_engine::calendar::check_calendar_address(self.calendar_address.read(cx).text());
        let Ok(Some(typed)) = typed else { return false };
        let new = AccountConfig { imap: servers.0.clone(), smtp: servers.1.clone(), ..current.clone() };
        !rustle_engine::setup::calendar_address_stays(current, &new, &typed)
    }

    pub(super) fn save_name(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        let name = self.name.read(cx).text().trim().to_string();
        cx.emit(FormEvent::SaveName { account, name });
    }

    #[cfg(test)]
    pub fn set_name_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.name.update(cx, |i, cx| i.set_text(text.to_string(), cx));
    }

    #[cfg(test)]
    pub fn set_password_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.password.update(cx, |i, cx| i.set_text(text.to_string(), cx));
    }

    #[cfg(test)]
    pub fn set_servers_for_test(
        &mut self,
        imap: &str,
        imap_port: &str,
        smtp: &str,
        smtp_port: &str,
        cx: &mut Context<Self>,
    ) {
        for (field, text) in [
            (&self.imap_host, imap),
            (&self.imap_port, imap_port),
            (&self.smtp_host, smtp),
            (&self.smtp_port, smtp_port),
        ] {
            field.update(cx, |i, cx| i.set_text(text.to_string(), cx));
        }
    }

    /// The view stored the name.
    pub fn name_was_saved(&mut self, cx: &mut Context<Self>) {
        self.name_saved = true;
        cx.notify();
    }

    /// The name field and, for accounts with their own servers, the server fields.
    pub(super) fn render_name_and_servers(&self, mut body: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        body = body.child(label(
            "Your name: shown in front of your address in mail you send",
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(self.name.clone()))
                .child(
                    button("form-save-name", "Save name", false).on_click(cx.listener(|t, _, _, cx| t.save_name(cx))),
                )
                .when(self.name_saved, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "form-name-saved".into())
                            .text_xs()
                            .text_color(Theme::ok())
                            .child("Saved"),
                    )
                }),
        ));
        body = self.render_colour(body, cx);
        if self.servers_editable() {
            body = body
                .child(
                    div().text_xs().text_color(Theme::muted()).child(
                        "Servers: change them and press Sign in again. They are only kept when the sign-in works.",
                    ),
                )
                .child(
                    div()
                        .debug_selector(|| "form-servers".into())
                        .flex()
                        .gap_2()
                        .child(div().flex_1().child(label("Incoming server (IMAP)", self.imap_host.clone())))
                        .child(div().w(scaled(80.)).child(label("Port", self.imap_port.clone()))),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_1().child(label("Outgoing server (SMTP)", self.smtp_host.clone())))
                        .child(div().w(scaled(80.)).child(label("Port", self.smtp_port.clone()))),
                );
        }
        body
    }
}
