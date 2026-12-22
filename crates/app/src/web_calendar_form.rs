//! The dialog to subscribe to a web calendar: paste an `.ics` or `webcal://`
//! link. The engine downloads it once to check it; the window closes the
//! dialog when it was added, or shows why not.

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, SharedString, Window, div, px,
};
use rustle_domain::{Account, AccountId};
use rustle_engine::Command;

use crate::account_form::button;
use crate::input::{Changed, TextInput};
use crate::theme::{Theme, scaled};

pub enum WebCalendarFormEvent {
    Send(Box<Command>),
    Close,
}

pub struct WebCalendarForm {
    accounts: Vec<Account>,
    /// The account the calendar is kept with (it goes when the account goes).
    pub account: Option<AccountId>,
    link: Entity<TextInput>,
    pub busy: bool,
    pub request: Option<u64>,
    pub error: Option<String>,
    focus: FocusHandle,
    /// The keyboard was moved here for this wait. Once is enough: a question on top keeps it.
    keys_moved: bool,
    _sub: gpui::Subscription,
}

impl EventEmitter<WebCalendarFormEvent> for WebCalendarForm {}

impl WebCalendarForm {
    pub fn new(accounts: Vec<Account>, cx: &mut Context<Self>) -> Self {
        let link = cx.new(|cx| TextInput::new("https://… or webcal://… (an .ics link)", 1, cx));
        let sub = cx.subscribe(&link, |this: &mut Self, _, _: &Changed, cx| {
            this.error = None;
            cx.notify();
        });
        Self {
            account: accounts.first().map(|a| a.id),
            accounts,
            link,
            busy: false,
            request: None,
            error: None,
            focus: cx.focus_handle(),
            keys_moved: false,
            _sub: sub,
        }
    }

    pub fn first_field(&self, cx: &App) -> FocusHandle {
        self.link.read(cx).focus_handle(cx)
    }

    #[cfg(test)]
    pub fn set_link(&mut self, text: &str, cx: &mut Context<Self>) {
        self.link.update(cx, |i, cx| i.set_text(text.to_string(), cx));
    }

    /// Check the link here (no network), then ask the engine.
    pub fn subscribe(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(account) = self.account else {
            self.error = Some("Add a mail account first: a web calendar is kept with one.".into());
            cx.notify();
            return;
        };
        match rustle_engine::webcal::check_feed_url(self.link.read(cx).text()) {
            Ok(url) => {
                self.busy = true;
                self.error = None;
                let request = crate::event_form::next_request();
                self.request = Some(request);
                cx.emit(WebCalendarFormEvent::Send(Box::new(Command::SubscribeCalendar { account, url, request })));
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    /// The engine could not add it.
    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.request = None;
        self.error = Some(error);
        cx.notify();
    }

    fn key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match ev.keystroke.key.as_str() {
            "enter" => self.subscribe(cx),
            "escape" => cx.emit(WebCalendarFormEvent::Close),
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Focusable for WebCalendarForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl WebCalendarForm {
    fn render_body(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut body = div().flex().flex_col().gap_3().px(px(20.)).py(px(18.)).text_sm();
        if self.busy {
            if let Some(account) = self.accounts.iter().find(|a| Some(a.id) == self.account) {
                body = body.child(div().truncate().child(account.config.email.clone()));
            }
            return body
                .child(div().truncate().child(self.link.read(cx).text().to_string()))
                .child(div().debug_selector(|| "webcal-busy".into()).text_xs().child("Downloading the calendar…"));
        }
        body = body
            .child(div().text_xs().text_color(Theme::muted()).child(
                "Paste the link of a calendar you want to see, like public holidays or a club's matches. \
                 It is read-only and is looked at again every few hours.",
            ))
            .child(div().debug_selector(|| "webcal-link".into()).child(self.link.clone()));
        if self.accounts.len() > 1 {
            let mut chips = div().flex().flex_wrap().gap(px(6.));
            for (ix, acc) in self.accounts.iter().enumerate() {
                let (id, chosen) = (acc.id, Some(acc.id) == self.account);
                let name = SharedString::from(format!("webcal-account-{ix}"));
                let selector = name.to_string();
                chips = chips.child(
                    div()
                        .id(name)
                        .debug_selector(move || selector)
                        .h(scaled(26.))
                        .px_3()
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .border_1()
                        .text_xs()
                        .cursor_pointer()
                        .border_color(if chosen { Theme::accent() } else { Theme::input_border() })
                        .when(chosen, |d| d.bg(Theme::accent_soft()).text_color(Theme::bright()))
                        .child(acc.config.email.clone())
                        .on_click(cx.listener(move |t, _, _, cx| {
                            t.account = Some(id);
                            cx.notify();
                        })),
                );
            }
            body = body.child(
                div().flex().flex_col().gap_1().text_xs().text_color(Theme::muted()).child("Keep it with").child(chips),
            );
        }
        if let Some(err) = &self.error {
            body = body.child(
                div().debug_selector(|| "webcal-error".into()).text_xs().text_color(Theme::error()).child(err.clone()),
            );
        }
        body
    }
}

impl Render for WebCalendarForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.busy && !self.keys_moved {
            window.focus(&self.focus, cx);
        } else if !self.busy && self.focus.is_focused(window) {
            window.focus(&self.first_field(cx), cx);
        }
        self.keys_moved = self.busy;
        let body = self.render_body(cx);
        let close = if self.busy { "Close" } else { "Cancel" };
        let mut buttons = div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(20.))
            .py(px(14.))
            .border_t_1()
            .border_color(Theme::border())
            .child(div().flex_1())
            .child(
                button("webcal-cancel", close, false)
                    .debug_selector(|| "webcal-cancel".into())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WebCalendarFormEvent::Close))),
            );
        if !self.busy {
            buttons = buttons.child(
                button("webcal-subscribe", "Subscribe", true)
                    .debug_selector(|| "webcal-subscribe".into())
                    .on_click(cx.listener(|t, _, _, cx| t.subscribe(cx))),
            );
        }
        div()
            .id("webcal-form")
            .debug_selector(|| "webcal-form".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .w(scaled(460.))
            .flex()
            .flex_col()
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::input_border())
            .rounded(px(6.))
            .shadow_lg()
            .text_color(Theme::text())
            .child(
                div()
                    .px(px(20.))
                    .pt(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .child("Subscribe to a web calendar"),
            )
            .child(body)
            .child(buttons)
    }
}
