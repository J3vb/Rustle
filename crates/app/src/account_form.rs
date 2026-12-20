//! The "Add account" dialog, also used to sign in again or remove an account.

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, SharedString, Subscription,
    Window, actions, div, px,
};
use rustle_accounts::preset;
use rustle_accounts::presets::guess_provider;
use rustle_domain::{AccountConfig, AccountId, AuthKind, Provider, Secret, ServerConfig};
use rustle_engine::Command;

use crate::input::{Changed, TextInput};
use crate::textarea::TextArea;
use crate::theme::{Theme, scaled};

mod aliases;
mod existing;
mod parts;
mod servers;

pub(crate) use parts::button;
use parts::{label, link, server_row, steps, tab};
use servers::custom_servers;

actions!(account_form, [FocusNext, FocusPrev, Submit, Cancel]);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("AccountForm");
    vec![
        KeyBinding::new("tab", FocusNext, ctx),
        KeyBinding::new("shift-tab", FocusPrev, ctx),
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("escape", Cancel, ctx),
    ]
}

/// The tabs at the top of the dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Gmail,
    Outlook,
    Imap,
}

/// What the user typed, as plain strings.
#[derive(Debug, Clone, Default)]
pub struct Values {
    pub email: String,
    pub name: String,
    pub password: String,
    pub imap_host: String,
    pub imap_port: String,
    pub smtp_host: String,
    pub smtp_port: String,
    /// Gmail tab: sign in with a Google app password instead of the browser.
    pub app_password: bool,
}

/// Where people create a Gmail app password.
pub const GMAIL_APP_PASSWORDS: &str = "https://myaccount.google.com/apppasswords";

/// Settings Rustle already knows for this address, so no server fields are needed.
pub fn known_settings(email: &str) -> Option<AccountConfig> {
    match guess_provider(email.trim()) {
        Provider::Telenet => Some(preset(Provider::Telenet, email.trim(), "")),
        _ => None,
    }
}

/// Server names to suggest for an unknown domain.
pub fn suggested_servers(email: &str) -> (String, String) {
    match email.trim().rsplit_once('@') {
        Some((_, domain)) if domain.contains('.') => {
            let d = domain.to_ascii_lowercase();
            (format!("imap.{d}"), format!("smtp.{d}"))
        }
        _ => (String::new(), String::new()),
    }
}

/// The best tab for an address the user typed.
pub fn kind_for(email: &str) -> Kind {
    match guess_provider(email.trim()) {
        Provider::Gmail => Kind::Gmail,
        Provider::Microsoft => Kind::Outlook,
        _ => Kind::Imap,
    }
}

/// Turn the form into an account config, or say what to fix.
pub fn build_config(kind: Kind, v: &Values) -> Result<AccountConfig, String> {
    let email = v.email.trim();
    if !email.contains('@') {
        return Err("Enter your email address.".into());
    }
    let name = if v.name.trim().is_empty() { email.to_string() } else { v.name.trim().to_string() };
    let cfg = match kind {
        Kind::Gmail => {
            let mut c = preset(Provider::Gmail, email, &name);
            if v.app_password {
                c.auth = AuthKind::Password;
            }
            c
        }
        Kind::Outlook => preset(Provider::Microsoft, email, &name),
        Kind::Imap => match known_settings(email) {
            Some(mut c) => {
                c.display_name = name;
                c
            }
            None => {
                let (imap, smtp) = custom_servers(v)?;
                let mut c = preset(Provider::Custom, email, &name);
                c.imap = imap;
                c.smtp = smtp;
                c
            }
        },
    };
    let typed = if kind == Kind::Gmail && v.app_password { v.password.replace(' ', "") } else { v.password.clone() };
    let password = Secret::new(typed);
    if kind == Kind::Gmail && v.app_password && password.expose().is_empty() {
        return Err("Enter the 16-letter app password from your Google account.".into());
    }
    rustle_engine::setup::validate(&cfg, (cfg.auth == AuthKind::Password).then_some(&password))?;
    Ok(cfg)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    Add,
    /// Fix an existing account: sign in again or remove it.
    Existing {
        account: AccountId,
        email: String,
        auth: AuthKind,
        provider: Provider,
    },
}

pub enum FormEvent {
    Send(Box<Command>),
    /// Change methods only after the pending sign-in has been cancelled.
    SwitchSignIn {
        kind: Kind,
        app_password: bool,
    },
    /// Keep this text as the account's signature.
    SaveSignature {
        account: AccountId,
        text: String,
    },
    /// Keep this as the name in front of the account's address.
    SaveName {
        account: AccountId,
        name: String,
    },
    /// Keep these as the other addresses the account sends as.
    SaveAliases {
        account: AccountId,
        aliases: Vec<rustle_domain::Address>,
    },
    /// Keep this calendar address (empty: let Rustle find it).
    SaveCalendarAddress {
        account: AccountId,
        text: String,
    },
    Close,
}

pub struct AccountForm {
    pub mode: Mode,
    pub kind: Kind,
    email: Entity<TextInput>,
    name: Entity<TextInput>,
    password: Entity<TextInput>,
    imap_host: Entity<TextInput>,
    imap_port: Entity<TextInput>,
    smtp_host: Entity<TextInput>,
    smtp_port: Entity<TextInput>,
    /// Existing account: the text put under new messages.
    signature: Entity<TextArea>,
    /// The signature shown is the one that is stored.
    pub signature_saved: bool,
    /// Send-as addresses, one per line.
    aliases: Entity<TextArea>,
    pub aliases_saved: bool,
    /// Existing account: a calendar address on another domain (iCloud style).
    calendar_address: Entity<TextInput>,
    /// The calendar address shown is the one that is stored.
    pub calendar_saved: bool,
    /// Why the typed calendar address was refused.
    pub calendar_error: Option<String>,
    /// The stored address could not be read: no Save, so it is not wiped by mistake.
    pub calendar_unreadable: bool,
    /// The text last put in the calendar address field by Rustle itself.
    calendar_stored: String,
    pub busy: bool,
    /// What went wrong, in plain words.
    pub error: Option<String>,
    /// What to change and where, one step per line. Empty when Rustle has no advice.
    pub error_steps: Vec<String>,
    /// The error as the provider worded it, shown behind "Details".
    pub error_details: Option<String>,
    pub details_open: bool,
    /// The list of error pages that only the browser shows.
    pub browser_help_open: bool,
    /// Gmail tab: use an app password instead of signing in through the browser.
    pub app_password: bool,
    confirm_remove: bool,
    confirm_reset: Option<(ServerConfig, ServerConfig)>,
    /// Server fields the user edited; those are no longer filled in automatically.
    servers_touched: bool,
    /// The account as it is stored, for an existing one: what the fields started with.
    current: Option<AccountConfig>,
    pub name_saved: bool,
    suggested: (String, String),
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl EventEmitter<FormEvent> for AccountForm {}

impl AccountForm {
    pub fn new(mode: Mode, cx: &mut Context<Self>) -> Self {
        let email = cx.new(|cx| TextInput::new("you@telenet.be", 1, cx).named("Email"));
        let name =
            cx.new(|cx| TextInput::new("Your name (optional)", 2, cx).named("Name shown to people you write to"));
        let password = cx.new(|cx| TextInput::new("Password", 3, cx).password());
        let imap_host = cx.new(|cx| TextInput::new("imap.example.com", 4, cx).named("Incoming server (IMAP)"));
        let imap_port = cx.new(|cx| TextInput::new("993", 5, cx).named("Incoming port (IMAP)"));
        let smtp_host = cx.new(|cx| TextInput::new("smtp.example.com", 6, cx).named("Outgoing server (SMTP)"));
        let smtp_port = cx.new(|cx| TextInput::new("587", 7, cx).named("Outgoing port (SMTP)"));
        let signature = cx.new(|cx| TextArea::new("For example your name and phone number", 8, cx).named("Signature"));
        let aliases = cx.new(|cx| TextArea::new("Shop <info@example.be>, one per line", 9, cx).named("Send as"));
        let calendar_address = cx.new(|cx| {
            TextInput::new("Empty: Rustle finds it. iCloud: caldav.icloud.com", 10, cx).named("Calendar address")
        });
        imap_port.update(cx, |i, cx| i.set_text("993", cx));
        smtp_port.update(cx, |i, cx| i.set_text("587", cx));

        let mut subs = vec![cx.subscribe(&email, |this: &mut Self, _, _: &Changed, cx| this.email_changed(cx))];
        for field in [&imap_host, &smtp_host] {
            subs.push(cx.subscribe(field, |this: &mut Self, _, _: &Changed, cx| {
                let now = (this.imap_host.read(cx).text().to_string(), this.smtp_host.read(cx).text().to_string());
                this.servers_touched = now != this.suggested;
                cx.notify();
            }));
        }
        subs.push(cx.subscribe(&name, |this: &mut Self, _, _: &Changed, cx| {
            this.name_saved = false;
            cx.notify();
        }));
        for field in [&password, &imap_port, &smtp_port] {
            subs.push(cx.subscribe(field, |_: &mut Self, _, _: &Changed, cx| cx.notify()));
        }
        subs.push(cx.subscribe(&calendar_address, |this: &mut Self, field, _: &Changed, cx| {
            // Setting the stored text also says "changed": only typing counts.
            if field.read(cx).text() != this.calendar_stored {
                this.calendar_saved = false;
                this.calendar_error = None;
            }
            cx.notify();
        }));
        subs.push(cx.subscribe(&signature, |this: &mut Self, _, _: &Changed, cx| {
            this.signature_saved = false;
            cx.notify();
        }));
        subs.push(cx.subscribe(&aliases, |this: &mut Self, _, _: &Changed, cx| {
            this.aliases_saved = false;
            cx.notify();
        }));
        let app_password = matches!(mode, Mode::Existing { provider: Provider::Gmail, auth: AuthKind::Password, .. });
        let kind = match &mode {
            Mode::Existing { auth: AuthKind::OAuth2, email, .. } => kind_for(email),
            _ => Kind::Imap,
        };
        Self {
            mode,
            kind,
            email,
            name,
            password,
            imap_host,
            imap_port,
            smtp_host,
            smtp_port,
            signature,
            signature_saved: false,
            aliases,
            aliases_saved: false,
            calendar_address,
            calendar_saved: false,
            calendar_error: None,
            calendar_unreadable: false,
            calendar_stored: String::new(),
            busy: false,
            error: None,
            error_steps: Vec::new(),
            error_details: None,
            details_open: false,
            browser_help_open: false,
            app_password,
            confirm_remove: false,
            confirm_reset: None,
            servers_touched: false,
            current: None,
            name_saved: false,
            suggested: Default::default(),
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// The field that should get the cursor when the dialog opens.
    pub fn first_field(&self, cx: &App) -> FocusHandle {
        match self.mode {
            Mode::Add => self.email.read(cx).focus_handle(cx),
            Mode::Existing { .. } => self.password_focus(cx),
        }
    }

    pub fn values(&self, cx: &App) -> Values {
        let t = |e: &Entity<TextInput>| e.read(cx).text().to_string();
        Values {
            email: t(&self.email),
            name: t(&self.name),
            password: t(&self.password),
            imap_host: t(&self.imap_host),
            imap_port: t(&self.imap_port),
            smtp_host: t(&self.smtp_host),
            smtp_port: t(&self.smtp_port),
            app_password: self.app_password,
        }
    }

    pub fn set_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.show_error(error, cx);
    }

    fn show_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.confirm_reset = None;
        self.error = Some(error);
        self.error_steps.clear();
        self.error_details = None;
        self.details_open = false;
        cx.notify();
    }

    /// Signing in or adding the account did not work. `raw` is the error as
    /// it came back. A known one is shown in plain words with what to change;
    /// the raw text then sits behind "Details".
    pub fn set_failure(&mut self, raw: String, cx: &mut Context<Self>) {
        match rustle_accounts::help::explain(&raw, self.browser_provider()) {
            Some(help) => {
                tracing::info!(what = help.what, "sign-in error explained");
                self.busy = false;
                self.error = Some(help.what.to_string());
                self.error_steps = help.fix.iter().map(|s| s.to_string()).collect();
                self.error_details = Some(raw);
                self.details_open = false;
                cx.notify();
            }
            None => self.set_error(raw, cx),
        }
    }

    fn clear_error(&mut self) {
        self.confirm_reset = None;
        self.error = None;
        self.error_steps.clear();
        self.error_details = None;
        self.details_open = false;
    }

    /// Google or Microsoft, when this form signs in through the browser.
    pub fn browser_provider(&self) -> Option<Provider> {
        if self.uses_password() {
            return None;
        }
        match &self.mode {
            Mode::Add => match self.kind {
                Kind::Gmail => Some(Provider::Gmail),
                Kind::Outlook => Some(Provider::Microsoft),
                Kind::Imap => None,
            },
            Mode::Existing { provider, .. } => {
                matches!(provider, Provider::Gmail | Provider::Microsoft).then_some(*provider)
            }
        }
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.details_open = !self.details_open;
        cx.notify();
    }

    pub fn toggle_browser_help(&mut self, cx: &mut Context<Self>) {
        self.browser_help_open = !self.browser_help_open;
        cx.notify();
    }

    /// Show the signature that is stored for this account.
    pub fn set_signature(&mut self, text: String, cx: &mut Context<Self>) {
        self.signature.update(cx, |a, cx| a.set_text(text, 0, cx));
        self.signature_saved = false;
    }

    pub fn signature_text(&self, cx: &App) -> String {
        self.signature.read(cx).text().to_string()
    }

    fn save_signature(&mut self, cx: &mut Context<Self>) {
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

    fn save_calendar_address(&mut self, cx: &mut Context<Self>) {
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

    fn email_changed(&mut self, cx: &mut Context<Self>) {
        let email = self.email.read(cx).text().to_string();
        if !self.servers_touched {
            self.suggested = suggested_servers(&email);
            let (imap, smtp) = self.suggested.clone();
            self.imap_host.update(cx, |i, cx| i.set_text(imap, cx));
            self.smtp_host.update(cx, |i, cx| i.set_text(smtp, cx));
        }
        let guessed = kind_for(&email);
        self.set_kind(if guessed == Kind::Imap { self.kind } else { guessed }, cx);
    }

    pub fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.set_sign_in(kind, self.kind == kind && self.app_password, cx);
    }

    pub fn set_app_password(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_sign_in(self.kind, on, cx);
    }

    pub fn set_sign_in(&mut self, kind: Kind, app_password: bool, cx: &mut Context<Self>) {
        if self.busy && (self.kind, self.app_password) != (kind, app_password) {
            cx.emit(FormEvent::SwitchSignIn { kind, app_password });
            return;
        }
        self.kind = kind;
        self.app_password = app_password;
        self.clear_error();
        cx.notify();
    }

    fn uses_password(&self) -> bool {
        match &self.mode {
            Mode::Add => self.kind == Kind::Imap || (self.kind == Kind::Gmail && self.app_password),
            Mode::Existing { provider: Provider::Gmail, auth: AuthKind::Password, .. } => self.app_password,
            Mode::Existing { auth, .. } => *auth == AuthKind::Password,
        }
    }

    pub fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        // A browser sign-in can be started again while Rustle waits: the page
        // may show an error that Rustle never hears about.
        if self.busy && self.uses_password() {
            return;
        }
        let v = self.values(cx);
        let strip_spaces = (self.kind == Kind::Gmail && self.app_password)
            || self.current.as_ref().is_some_and(|c| c.provider == Provider::Gmail && c.auth == AuthKind::Password);
        let typed = if strip_spaces { v.password.replace(' ', "") } else { v.password.clone() };
        let password = self.uses_password().then(|| Secret::new(typed));
        let cmd = match &self.mode {
            Mode::Add => match build_config(self.kind, &v) {
                Ok(config) => Command::AddAccount { config, password },
                Err(e) => return self.show_error(e, cx),
            },
            Mode::Existing { account, provider: Provider::Gmail, auth: AuthKind::Password, .. }
                if !self.app_password =>
            {
                Command::UseGoogle(*account)
            }
            Mode::Existing { account, .. } => {
                if password.as_ref().is_some_and(|p| p.expose().is_empty()) {
                    return self.show_error("Enter your password.".into(), cx);
                }
                // Changed servers are tried with this sign-in and only kept when it works.
                let servers = match self.current.as_ref().filter(|_| self.servers_editable()) {
                    Some(cur) => match servers::edited_servers(&v, Some(cur)) {
                        Ok(new)
                            if servers::resets_mail(&cur.imap, &new.0) && self.confirm_reset.as_ref() != Some(&new) =>
                        {
                            window.focus(&self.focus, cx);
                            return self.warn_about_reset(new, cx);
                        }
                        Ok(new) if (&new.0, &new.1) != (&cur.imap, &cur.smtp) => Some(new),
                        Ok(_) => None,
                        Err(e) => return self.show_error(e, cx),
                    },
                    None => None,
                };
                Command::SignIn { account: *account, password, servers }
            }
        };
        self.busy = true;
        self.clear_error();
        cx.emit(FormEvent::Send(Box::new(cmd)));
        cx.notify();
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm_reset.is_some() {
            self.clear_error();
            window.focus(&self.password_focus(cx), cx);
            cx.notify();
            return;
        }
        cx.emit(FormEvent::Close);
    }

    fn focus_next(&mut self, _: &FocusNext, window: &mut Window, cx: &mut Context<Self>) {
        window.focus_next(cx);
    }

    fn focus_prev(&mut self, _: &FocusPrev, window: &mut Window, cx: &mut Context<Self>) {
        window.focus_prev(cx);
    }

    fn busy_text(&self) -> &'static str {
        if self.uses_password() {
            "Checking your login with the server…"
        } else {
            "Finish signing in in your browser. Rustle continues when you're done."
        }
    }

    fn title(&self) -> SharedString {
        match &self.mode {
            Mode::Add => "Add account".into(),
            Mode::Existing { email, .. } => email.clone().into(),
        }
    }
}

impl AccountForm {
    /// The error in plain words, the steps to fix it, and the raw text behind "Details".
    fn render_error(&self, err: &str, cx: &mut Context<Self>) -> gpui::Div {
        let mut block = div().flex().flex_col().gap_2().child(
            div().debug_selector(|| "form-error".into()).text_xs().text_color(Theme::error()).child(err.to_string()),
        );
        if !self.error_steps.is_empty() {
            block = block.child(div().debug_selector(|| "form-error-steps".into()).child(steps(&self.error_steps)));
        }
        if let Some(raw) = &self.error_details {
            let text = if self.details_open { "Hide details" } else { "Details" };
            block = block.child(
                div().flex().child(
                    link("form-error-details-toggle", text.to_string())
                        .on_click(cx.listener(|t, _, _, cx| t.toggle_details(cx))),
                ),
            );
            if self.details_open {
                block = block.child(
                    div()
                        .debug_selector(|| "form-error-details".into())
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(4.))
                        .bg(Theme::bg())
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .text_color(Theme::muted())
                        .child(raw.clone()),
                );
            }
        }
        block
    }

    /// Error pages that stay in the browser, where Rustle cannot see them.
    fn render_browser_help(&self, provider: Provider, cx: &mut Context<Self>) -> gpui::Div {
        let text = if self.browser_help_open { "Hide the browser errors" } else { "The browser shows an error?" };
        let mut block = div().flex().flex_col().gap_2().child(
            div().flex().child(
                link("form-browser-help-toggle", text.to_string())
                    .on_click(cx.listener(|t, _, _, cx| t.toggle_browser_help(cx))),
            ),
        );
        if self.browser_help_open {
            let mut list = div()
                .id("form-browser-help")
                .debug_selector(|| "form-browser-help".into())
                .max_h(scaled(240.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_3()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(4.))
                .bg(Theme::bg())
                .child(div().text_xs().text_color(Theme::muted()).child(
                    "Rustle cannot see an error page in the browser. Find the words of your page here, fix it, then press \"Open the browser again\".",
                ));
            for (ix, e) in rustle_accounts::help::browser_errors(provider).iter().enumerate() {
                let lines: Vec<String> = e.help.fix.iter().map(|s| s.to_string()).collect();
                list = list.child(
                    div()
                        .debug_selector(move || format!("form-browser-error-{ix}"))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_xs().text_color(Theme::bright()).child(format!("If it says {}", e.says)))
                        .child(div().text_xs().text_color(Theme::muted()).child(e.help.what))
                        .child(steps(&lines)),
                );
            }
            block = block.child(list);
        }
        block
    }
}

impl Render for AccountForm {
    #[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let email = self.email.read(cx).text().to_string();
        let mut body = div().flex().flex_col().flex_1().gap_3().px(px(20.)).py(px(18.)).text_sm();

        match &self.mode {
            Mode::Add => {
                body = body
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                tab("kind-gmail", "Gmail", self.kind == Kind::Gmail)
                                    .on_click(cx.listener(|t, _, _, cx| t.set_kind(Kind::Gmail, cx))),
                            )
                            .child(
                                tab("kind-outlook", "Outlook", self.kind == Kind::Outlook)
                                    .on_click(cx.listener(|t, _, _, cx| t.set_kind(Kind::Outlook, cx))),
                            )
                            .child(
                                tab("kind-imap", "IMAP / SMTP", self.kind == Kind::Imap)
                                    .on_click(cx.listener(|t, _, _, cx| t.set_kind(Kind::Imap, cx))),
                            ),
                    )
                    .child(label("Email", self.email.clone()))
                    .child(label("Name shown to people you write to", self.name.clone()));
                match self.kind {
                    Kind::Imap => {
                        body = body.child(label("Password", self.password.clone()));
                        match known_settings(&email) {
                            Some(known) => {
                                let domain = email.rsplit('@').next().unwrap_or("").to_string();
                                body = body
                                    .child(
                                        div()
                                            .mt_1()
                                            .text_xs()
                                            .text_color(Theme::muted())
                                            .child(format!("Known settings for {domain}")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .border_1()
                                            .border_color(Theme::border())
                                            .rounded(px(4.))
                                            .font_family(Theme::mono_family())
                                            .text_xs()
                                            .child(
                                                div()
                                                    .border_b_1()
                                                    .border_color(Theme::border())
                                                    .child(server_row("IMAP", &known.imap)),
                                            )
                                            .child(server_row("SMTP", &known.smtp)),
                                    );
                            }
                            None => {
                                body = body
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .child(label("Incoming server (IMAP)", self.imap_host.clone())),
                                            )
                                            .child(div().w(scaled(80.)).child(label("Port", self.imap_port.clone()))),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .child(label("Outgoing server (SMTP)", self.smtp_host.clone())),
                                            )
                                            .child(div().w(scaled(80.)).child(label("Port", self.smtp_port.clone()))),
                                    );
                            }
                        }
                    }
                    Kind::Gmail => body = self.gmail_controls(body, cx),
                    Kind::Outlook => {
                        body = body.child(div().text_xs().text_color(Theme::muted()).child(
                            "Your browser opens so you can sign in with Microsoft. Rustle never sees your password.",
                        ));
                    }
                }
            }
            Mode::Existing { provider, auth, .. } => {
                body = body.child(div().text_xs().text_color(Theme::muted()).child(
                    "Removing this account deletes drafts on this PC and all unsent mail. Server copies stay there.",
                ));
                if *auth == AuthKind::Password && *provider == Provider::Gmail {
                    body = self.gmail_controls(body, cx);
                } else if *auth == AuthKind::Password {
                    body = body.child(label("Password", self.password.clone()));
                }
                body = self.render_name_and_servers(body, cx);
                body = body
                    .child(label(
                        "Signature: put under every new message, reply and forward from this account",
                        div()
                            .id("form-signature")
                            .debug_selector(|| "form-signature".into())
                            .h(scaled(96.))
                            .overflow_y_scroll()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(Theme::input_border())
                            .bg(Theme::bg())
                            .text_sm()
                            .text_color(Theme::text())
                            .child(self.signature.clone()),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button("form-save-signature", "Save signature", false)
                                    .debug_selector(|| "form-save-signature".into())
                                    .on_click(cx.listener(|t, _, _, cx| t.save_signature(cx))),
                            )
                            .when(self.signature_saved, |d| {
                                d.child(
                                    div()
                                        .debug_selector(|| "form-signature-saved".into())
                                        .text_xs()
                                        .text_color(Theme::ok())
                                        .child("Saved"),
                                )
                            }),
                    )
                    .child(label(
                        "Send as: other addresses of this account (the server must allow them)",
                        div()
                            .id("form-aliases")
                            .debug_selector(|| "form-aliases".into())
                            .h(scaled(64.))
                            .overflow_y_scroll()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(Theme::input_border())
                            .bg(Theme::bg())
                            .text_sm()
                            .text_color(Theme::text())
                            .child(self.aliases.clone()),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                button("form-save-aliases", "Save addresses", false)
                                    .debug_selector(|| "form-save-aliases".into())
                                    .on_click(cx.listener(|t, _, _, cx| t.save_aliases(cx))),
                            )
                            .when(self.aliases_saved, |d| {
                                d.child(
                                    div()
                                        .debug_selector(|| "form-aliases-saved".into())
                                        .text_xs()
                                        .text_color(Theme::ok())
                                        .child("Saved"),
                                )
                            }),
                    );
                // Gmail and Outlook calendars always come from Google and Microsoft.
                if !matches!(self.mode, Mode::Existing { provider: Provider::Microsoft | Provider::Gmail, .. }) {
                    body = body
                        .child(label(
                            "Calendar address: only when your calendars live elsewhere than your mail",
                            self.calendar_address.clone(),
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when(!self.calendar_unreadable, |d| {
                                    d.child(
                                        button("form-save-calendar", "Save calendar address", false)
                                            .debug_selector(|| "form-save-calendar".into())
                                            .on_click(cx.listener(|t, _, _, cx| t.save_calendar_address(cx))),
                                    )
                                })
                                .when(self.calendar_saved, |d| {
                                    d.child(
                                        div()
                                            .debug_selector(|| "form-calendar-saved".into())
                                            .text_xs()
                                            .text_color(Theme::ok())
                                            .child("Saved. Calendars are looked up again."),
                                    )
                                })
                                .when_some(self.calendar_error.clone(), |d, e| {
                                    d.child(
                                        div()
                                            .debug_selector(|| "form-calendar-error".into())
                                            .text_xs()
                                            .text_color(Theme::error())
                                            .child(e),
                                    )
                                }),
                        );
                }
            }
        }

        if self.busy {
            body = body.child(
                div()
                    .debug_selector(|| "form-busy".into())
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(4.))
                    .bg(Theme::bg())
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(div().text_color(Theme::accent()).child(".."))
                            .child(self.busy_text()),
                    ),
            );
        }
        if self.confirm_reset.is_some() {
            body = div().flex().flex_col().gap_3().px(px(20.)).py(px(18.)).text_sm();
        }
        if let Some(err) = &self.error {
            body = body.child(self.render_error(err, cx));
        }
        if let Some(provider) = self.browser_provider() {
            body = body.child(self.render_browser_help(provider, cx));
        }

        let waiting_for_browser = self.busy && !self.uses_password();
        let primary = match (&self.mode, self.kind) {
            _ if self.confirm_reset.is_some() => "Reset and sign in",
            _ if waiting_for_browser => "Open the browser again",
            (Mode::Add, _) if self.uses_password() => "Add account",
            (Mode::Add, _) => "Sign in and add",
            (Mode::Existing { .. }, _) => "Sign in again",
        };
        let mut footer = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .h(scaled(56.))
            .px_4()
            .border_t_1()
            .border_color(Theme::border());
        if matches!(self.mode, Mode::Existing { .. }) && self.confirm_reset.is_none() && !self.busy {
            footer = footer.child(
                button(
                    "form-remove",
                    if self.confirm_remove { "Delete local mail and remove" } else { "Remove account" },
                    false,
                )
                .when(self.confirm_remove, |d| d.text_color(Theme::error()))
                .on_click(cx.listener(|t, _, _, cx| t.remove(cx))),
            );
        }
        footer = footer
            .child(div().flex_1())
            .child(button("form-cancel", "Cancel", false).on_click(cx.listener(|t, _, w, cx| t.cancel(&Cancel, w, cx))))
            .child(
                button("form-submit", primary, true)
                    .when(self.busy && !waiting_for_browser, |d| d.opacity(0.5))
                    .on_click(cx.listener(|t, _, w, cx| t.submit(&Submit, w, cx))),
            );

        div()
            .id("account-form")
            .role(gpui::Role::Dialog)
            .aria_label("Account")
            .key_context("AccountForm")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::focus_next))
            .on_action(cx.listener(Self::focus_prev))
            .w(scaled(520.))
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
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(scaled(40.))
                    .px_4()
                    .border_b_1()
                    .border_color(Theme::border())
                    .text_sm()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(self.title())),
            )
            .child(body)
            .child(footer)
    }
}

impl Focusable for AccountForm {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests;
