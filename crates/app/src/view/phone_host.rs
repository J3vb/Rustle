//! "Set up your phone" in the main window: ask for the unlock password, open the window with
//! the QR code, and pass its clicks and the engine's answers on.

use gpui::{AppContext, Bounds, Focusable, Subscription, TitlebarOptions, WindowBounds, WindowHandle, WindowOptions};
use gpui::{px, size};
use rustle_engine::PhonePick;

use super::*;
use crate::phone_window::{PhoneAccount, PhoneWindow, PhoneWindowEvent, WIDTH};

/// The window with the QR code, as the main window keeps track of it.
#[derive(Default)]
pub(super) struct PhoneHost {
    window: Option<WindowHandle<PhoneWindow>>,
    opening: bool,
    /// The newest QR code. An answer about an older one is not shown.
    request: u64,
    _subs: Vec<Subscription>,
}

impl MailView {
    /// "Show the QR code" in Settings. The code can hand out every password, so with an unlock
    /// password set, that comes first: an unlocked computer alone is not enough.
    pub(super) fn set_up_phone(&mut self, cx: &mut Context<Self>) {
        if self.state.accounts.is_empty() {
            self.state.status = Status::Error("Add an account first. Then it can go to your phone.".into());
            return cx.notify();
        }
        if self.security.as_ref().is_some_and(Security::may_have_password) {
            self.ask_password(PasswordAsk::Phone, cx);
        } else {
            self.open_phone_window(cx);
        }
    }

    pub(super) fn open_phone_window(&mut self, cx: &mut Context<Self>) {
        if self.reader || self.is_locked(cx) || self.small.phone.opening {
            return;
        }
        if let Some(window) = self.small.phone.window
            && window.update(cx, |_, window, _| window.activate_window()).is_ok()
        {
            return;
        }
        let accounts: Vec<PhoneAccount> = self
            .state
            .accounts
            .iter()
            .map(|t| PhoneAccount {
                id: t.account.id,
                name: t.account.config.display_name.clone().into(),
                email: t.account.config.email.clone().into(),
                colour: self.account_colour(t.account.id).name(),
                chosen: true,
            })
            .collect();
        let (font, base_px, scale) = (self.font_family(), self.settings.text_size.base_px(), self.text_scale());
        // Two accounts fit on a line; more than a few lines scroll.
        let lines = accounts.len().div_ceil(2).min(5) as f32;
        let bounds = Bounds::centered(None, size(px(WIDTH * scale), px((436. + 38. * lines) * scale)), cx);
        self.small.phone.opening = true;
        cx.spawn(async move |this, cx| {
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some("Set up your phone".into()), ..Default::default() }),
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| PhoneWindow::new(accounts, font, base_px, cx));
                    window.focus(&view.read(cx).focus_handle(cx), cx);
                    view
                },
            );
            match opened.await {
                Ok(window) => {
                    let kept = this.update(cx, |view, cx| view.phone_window_opened(window, cx));
                    if !kept.unwrap_or(false) {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
                Err(e) => {
                    let _ = this.update(cx, |view, cx| {
                        tracing::error!(error = %e, "could not open the window with the QR code");
                        view.small.phone.opening = false;
                        view.state.status = Status::Error(format!("Could not open the window: {e}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// False when Rustle locked (or is closing) while the window was opening.
    fn phone_window_opened(&mut self, window: WindowHandle<PhoneWindow>, cx: &mut Context<Self>) -> bool {
        let wanted = std::mem::take(&mut self.small.phone.opening);
        let Ok(phone) = window.entity(cx) else { return false };
        if !wanted || self.is_locked(cx) {
            return false;
        }
        let events = cx.subscribe(&phone, |this: &mut Self, _, ev: &PhoneWindowEvent, cx| match ev {
            PhoneWindowEvent::NewCode => this.new_phone_code(cx),
            PhoneWindowEvent::LeftOpen => this.close_phone_window(cx),
            PhoneWindowEvent::Confirm { accounts, secrets } => {
                let pick = PhonePick { accounts: accounts.clone(), secrets: *secrets, clients: this.own_clients() };
                let request = this.small.phone.request;
                this.engine.send(Command::ConfirmPhone { request, pick: Box::new(pick) });
            }
        });
        // However the window closes, the QR code stops working.
        let closed = cx.observe_release(&phone, move |this: &mut Self, _, _| {
            if this.small.phone.window == Some(window) {
                this.small.phone.window = None;
                this.engine.send(Command::CancelPhone { request: this.small.phone.request });
            }
        });
        self.small.phone.window = Some(window);
        self.small.phone._subs = vec![events, closed];
        self.new_phone_code(cx);
        true
    }

    fn new_phone_code(&mut self, cx: &mut Context<Self>) {
        self.small.phone.request += 1;
        let request = self.small.phone.request;
        if !self.engine.offer(Command::ShowPhoneCode { request }) {
            self.phone_sees(
                &rustle_engine::Event::Phone {
                    request,
                    step: rustle_engine::PhoneStep::Ended(rustle_engine::TransferError::Lost),
                },
                cx,
            );
        }
    }

    /// The user's own Gmail and Outlook ids: a sign-in only works on the phone with the same ones.
    fn own_clients(&self) -> rustle_accounts::OAuthClients {
        let Some(file) = &self.oauth_file else { return Default::default() };
        rustle_accounts::OAuthClients::load(file).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not read the own sign-in ids for the phone");
            Default::default()
        })
    }

    pub(super) fn phone_sees(&mut self, event: &rustle_engine::Event, cx: &mut Context<Self>) {
        let rustle_engine::Event::Phone { request, step } = event else { return };
        let phone = &self.small.phone;
        if *request == phone.request
            && let Some(window) = phone.window
        {
            let _ = window.update(cx, |view, _, cx| view.sees(step, cx));
        }
    }

    /// Lock, quit, or the main window closes.
    pub(super) fn close_phone_window(&mut self, cx: &mut Context<Self>) {
        let phone = &mut self.small.phone;
        phone.opening = false;
        if let Some(window) = phone.window.take() {
            self.engine.send(Command::CancelPhone { request: phone.request });
            let _ = window.update(cx, |_, window, _| window.remove_window());
        }
    }

    #[cfg(test)]
    pub(super) fn phone_window(&self) -> Option<WindowHandle<PhoneWindow>> {
        self.small.phone.window
    }
}
