//! The "Add account" dialog, also used to sign in again or remove an account.

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, SharedString, Subscription,
    Window, actions, div, px,
};
use rustle_accounts::preset;
use rustle_accounts::presets::guess_provider;
use rustle_domain::{AccountConfig, AccountId, AuthKind, Provider, Secret, Security, ServerConfig};
use rustle_engine::Command;

use crate::input::{Changed, TextInput};
use crate::textarea::TextArea;
use crate::theme::{Theme, scaled};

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

fn parse_port(text: &str, what: &str) -> Result<u16, String> {
    match text.trim().parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(format!("{what} port must be a number like 993.")),
    }
}

/// The incoming and outgoing server typed in the form. IMAP always goes over SSL;
/// SMTP over SSL on port 465 and with STARTTLS on the others.
pub fn custom_servers(v: &Values) -> Result<(ServerConfig, ServerConfig), String> {
    let imap_port = parse_port(&v.imap_port, "IMAP")?;
    let smtp_port = parse_port(&v.smtp_port, "SMTP")?;
    if imap_port == 143 {
        return Err("Rustle needs IMAP over SSL. Use port 993.".into());
    }
    let smtp_security = if smtp_port == 465 { Security::Tls } else { Security::StartTls };
    Ok((
        ServerConfig { host: v.imap_host.trim().to_string(), port: imap_port, security: Security::Tls },
        ServerConfig { host: v.smtp_host.trim().to_string(), port: smtp_port, security: smtp_security },
    ))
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
        let email = cx.new(|cx| TextInput::new("you@telenet.be", 1, cx));
        let name = cx.new(|cx| TextInput::new("Your name (optional)", 2, cx));
        let password = cx.new(|cx| TextInput::new("Password", 3, cx).password());
        let imap_host = cx.new(|cx| TextInput::new("imap.example.com", 4, cx));
        let imap_port = cx.new(|cx| TextInput::new("993", 5, cx));
        let smtp_host = cx.new(|cx| TextInput::new("smtp.example.com", 6, cx));
        let smtp_port = cx.new(|cx| TextInput::new("587", 7, cx));
        let signature = cx.new(|cx| TextArea::new("For example your name and phone number", 8, cx));
        let aliases = cx.new(|cx| TextArea::new("Shop <info@example.be>, one per line", 9, cx));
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
        for field in [&name, &password, &imap_port, &smtp_port] {
            subs.push(cx.subscribe(field, |_: &mut Self, _, _: &Changed, cx| cx.notify()));
        }
        subs.push(cx.subscribe(&signature, |this: &mut Self, _, _: &Changed, cx| {
            this.signature_saved = false;
            cx.notify();
        }));
        subs.push(cx.subscribe(&aliases, |this: &mut Self, _, _: &Changed, cx| {
            this.aliases_saved = false;
            cx.notify();
        }));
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
            busy: false,
            error: None,
            error_steps: Vec::new(),
            error_details: None,
            details_open: false,
            browser_help_open: false,
            app_password: false,
            confirm_remove: false,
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
            Mode::Existing { .. } => self.password.read(cx).focus_handle(cx),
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
    fn servers_editable(&self) -> bool {
        self.current.as_ref().is_some_and(|c| c.provider == Provider::Custom && c.auth == AuthKind::Password)
    }

    fn save_name(&mut self, cx: &mut Context<Self>) {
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

    /// Show the send-as addresses that are stored for this account.
    pub fn set_aliases(&mut self, list: &[rustle_domain::Address], cx: &mut Context<Self>) {
        let text = list.iter().map(crate::compose_logic::fmt).collect::<Vec<_>>().join("\n");
        self.aliases.update(cx, |a, cx| a.set_text(text, 0, cx));
        self.aliases_saved = false;
    }

    fn save_aliases(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, email, .. } = &self.mode else { return };
        let text = self.aliases.read(cx).text().to_string();
        match crate::compose_logic::parse_aliases(&text, email) {
            Ok(aliases) => {
                self.error = None;
                cx.emit(FormEvent::SaveAliases { account: *account, aliases });
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    /// The view stored the send-as addresses.
    pub fn aliases_were_saved(&mut self, cx: &mut Context<Self>) {
        self.aliases_saved = true;
        cx.notify();
    }

    /// The view stored the signature.
    pub fn signature_was_saved(&mut self, cx: &mut Context<Self>) {
        self.signature_saved = true;
        cx.notify();
    }

    fn email_changed(&mut self, cx: &mut Context<Self>) {
        let email = self.email.read(cx).text().to_string();
        let guessed = kind_for(&email);
        if guessed != Kind::Imap {
            self.kind = guessed;
        }
        if !self.servers_touched {
            self.suggested = suggested_servers(&email);
            let (imap, smtp) = self.suggested.clone();
            self.imap_host.update(cx, |i, cx| i.set_text(imap, cx));
            self.smtp_host.update(cx, |i, cx| i.set_text(smtp, cx));
        }
        self.clear_error();
        cx.notify();
    }

    pub fn set_kind(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.kind = kind;
        self.clear_error();
        cx.notify();
    }

    pub fn set_app_password(&mut self, on: bool, cx: &mut Context<Self>) {
        self.app_password = on;
        self.clear_error();
        cx.notify();
    }

    fn uses_password(&self) -> bool {
        match &self.mode {
            Mode::Add => self.kind == Kind::Imap || (self.kind == Kind::Gmail && self.app_password),
            Mode::Existing { auth, .. } => *auth == AuthKind::Password,
        }
    }

    pub fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        // A browser sign-in can be started again while Rustle waits: the page
        // may show an error that Rustle never hears about.
        if self.busy && self.uses_password() {
            return;
        }
        let v = self.values(cx);
        let typed = if self.app_password { v.password.replace(' ', "") } else { v.password.clone() };
        let password = self.uses_password().then(|| Secret::new(typed));
        let cmd = match &self.mode {
            Mode::Add => match build_config(self.kind, &v) {
                Ok(config) => Command::AddAccount { config, password },
                Err(e) => return self.set_error(e, cx),
            },
            Mode::Existing { account, .. } => {
                if password.as_ref().is_some_and(|p| p.expose().is_empty()) {
                    return self.set_error("Enter your password.".into(), cx);
                }
                // Changed servers are tried with this sign-in and only kept when it works.
                let servers = match self.current.as_ref().filter(|_| self.servers_editable()) {
                    Some(cur) => match custom_servers(&v) {
                        Ok(new) if (&new.0, &new.1) != (&cur.imap, &cur.smtp) => Some(new),
                        Ok(_) => None,
                        Err(e) => return self.set_error(e, cx),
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

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FormEvent::Close);
    }

    fn remove(&mut self, cx: &mut Context<Self>) {
        let Mode::Existing { account, .. } = self.mode else { return };
        if !self.confirm_remove {
            self.confirm_remove = true;
            cx.notify();
            return;
        }
        self.busy = true;
        cx.emit(FormEvent::Send(Box::new(Command::RemoveAccount(account))));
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

/// A text that works as a small button, like "Details".
fn link(id: &'static str, text: String) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .text_xs()
        .text_color(Theme::accent())
        .cursor_pointer()
        .hover(|s| s.text_color(Theme::bright()))
        .child(text)
}

/// "1. Open ...", "2. Set ...": what to change and where.
fn steps(lines: &[String]) -> gpui::Div {
    let mut col = div().flex().flex_col().gap_1().text_xs().text_color(Theme::text());
    for (ix, line) in lines.iter().enumerate() {
        col = col.child(
            div()
                .flex()
                .gap_2()
                .child(div().flex_none().text_color(Theme::muted()).child(format!("{}.", ix + 1)))
                .child(div().flex_1().min_w_0().child(line.clone())),
        );
    }
    col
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

fn label(text: &'static str, field: impl IntoElement) -> impl IntoElement {
    div().flex().flex_col().gap_1().text_xs().text_color(Theme::muted()).child(text).child(field)
}

fn tab(id: &'static str, text: &'static str, chosen: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .h(scaled(28.))
        .px_3()
        .rounded(px(4.))
        .border_1()
        .text_xs()
        .cursor_pointer()
        .when(chosen, |d| d.border_color(Theme::accent()).bg(Theme::accent_soft()).text_color(Theme::bright()))
        .when(!chosen, |d| {
            d.border_color(Theme::input_border()).text_color(Theme::muted()).hover(|s| s.bg(Theme::hover()))
        })
        .child(text)
}

pub(crate) fn button(id: &'static str, text: impl Into<SharedString>, primary: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .items_center()
        .h(scaled(30.))
        .px(px(14.))
        .rounded(px(4.))
        .text_sm()
        .cursor_pointer()
        .when(primary, |d| d.bg(Theme::accent()).text_color(Theme::bg()).font_weight(FontWeight::SEMIBOLD))
        .when(!primary, |d| {
            d.border_1().border_color(Theme::input_border()).text_color(Theme::text()).hover(|s| s.bg(Theme::hover()))
        })
        .child(text.into())
}

fn server_row(name: &'static str, s: &ServerConfig) -> impl IntoElement {
    let sec = match s.security {
        Security::Tls => "SSL",
        Security::StartTls => "TLS",
        Security::Plain => "plain",
    };
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(scaled(34.))
        .px_3()
        .child(div().w(scaled(52.)).text_color(Theme::muted()).child(name))
        .child(div().flex_1().child(s.host.clone()))
        .child(format!("{} · {sec}", s.port))
}

impl Render for AccountForm {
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
                    Kind::Gmail => {
                        body = body.child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    tab("gmail-browser", "Sign in with Google", !self.app_password)
                                        .on_click(cx.listener(|t, _, _, cx| t.set_app_password(false, cx))),
                                )
                                .child(
                                    tab("gmail-app-password", "Use an app password", self.app_password)
                                        .on_click(cx.listener(|t, _, _, cx| t.set_app_password(true, cx))),
                                ),
                        );
                        if self.app_password {
                            body = body.child(label("App password", self.password.clone())).child(
                                div().text_xs().text_color(Theme::muted()).child(format!(
                                    "Create one at {GMAIL_APP_PASSWORDS} (needs 2-step verification). Rustle connects to imap.gmail.com and smtp.gmail.com."
                                )),
                            );
                        } else {
                            body = body.child(div().text_xs().text_color(Theme::muted()).child(
                                "Your browser opens so you can sign in with Google. Rustle never sees your password.",
                            ));
                        }
                    }
                    Kind::Outlook => {
                        body = body.child(div().text_xs().text_color(Theme::muted()).child(
                            "Your browser opens so you can sign in with Microsoft. Rustle never sees your password.",
                        ));
                    }
                }
            }
            Mode::Existing { auth, .. } => {
                body = body.child(div().text_xs().text_color(Theme::muted()).child(
                    "Sign in again if your password changed or the server asks for it. Removing the account deletes Rustle's copy of its mail; the mail stays on the server.",
                ));
                if *auth == AuthKind::Password {
                    body = body.child(label("Password", self.password.clone()));
                }
                body = body.child(label(
                    "Your name: shown in front of your address in mail you send",
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(self.name.clone()))
                        .child(
                            button("form-save-name", "Save name", false)
                                .on_click(cx.listener(|t, _, _, cx| t.save_name(cx))),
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
                if self.servers_editable() {
                    body = body
                        .child(div().text_xs().text_color(Theme::muted()).child(
                            "Servers: change them and press Sign in again. They are only kept when the sign-in works.",
                        ))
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
        if let Some(err) = &self.error {
            body = body.child(self.render_error(err, cx));
        }
        if let Some(provider) = self.browser_provider() {
            body = body.child(self.render_browser_help(provider, cx));
        }

        let waiting_for_browser = self.busy && !self.uses_password();
        let primary = match (&self.mode, self.kind) {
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
        if matches!(self.mode, Mode::Existing { .. }) {
            footer = footer.child(
                button(
                    "form-remove",
                    if self.confirm_remove { "Click again to remove" } else { "Remove account" },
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
mod tests {
    use super::*;

    fn values(email: &str, password: &str) -> Values {
        Values {
            email: email.into(),
            password: password.into(),
            imap_port: "993".into(),
            smtp_port: "587".into(),
            ..Default::default()
        }
    }

    #[test]
    fn telenet_uses_known_settings() {
        let c = build_config(Kind::Imap, &values("jeroen@telenet.be", "pw")).unwrap();
        assert_eq!(c.provider, Provider::Telenet);
        assert_eq!(c.imap.host, "imap.telenet.be");
        assert_eq!(c.display_name, "jeroen@telenet.be", "name falls back to the address");
    }

    #[test]
    fn gmail_and_outlook_need_no_password() {
        let g = build_config(Kind::Gmail, &values("me@gmail.com", "")).unwrap();
        assert_eq!(g.auth, AuthKind::OAuth2);
        let o = build_config(Kind::Outlook, &values("me@outlook.com", "")).unwrap();
        assert_eq!(o.provider, Provider::Microsoft);
    }

    #[test]
    fn other_domains_use_the_server_fields() {
        let mut v = values("me@example.org", "pw");
        let (imap, smtp) = suggested_servers(&v.email);
        v.imap_host = imap;
        v.smtp_host = smtp;
        v.smtp_port = "465".into();
        let c = build_config(Kind::Imap, &v).unwrap();
        assert_eq!(c.imap.host, "imap.example.org");
        assert_eq!(c.smtp.security, Security::Tls);
        assert_eq!(c.provider, Provider::Custom);
    }

    #[test]
    fn mistakes_are_explained() {
        assert!(build_config(Kind::Imap, &values("me@telenet.be", "")).unwrap_err().contains("password"));
        assert!(build_config(Kind::Imap, &values("nope", "pw")).unwrap_err().contains("email"));
        let mut v = values("me@example.org", "pw");
        v.imap_host = "imap.example.org".into();
        v.smtp_host = "smtp.example.org".into();
        v.imap_port = "abc".into();
        assert!(build_config(Kind::Imap, &v).unwrap_err().contains("port"));
        v.imap_port = "143".into();
        assert!(build_config(Kind::Imap, &v).unwrap_err().contains("993"));
    }

    /// Made up at run time: "abcd efgh ijkl mnop", the way Google shows app passwords.
    fn sample_app_password() -> String {
        let letters: Vec<char> = (b'a'..=b'p').map(char::from).collect();
        letters.chunks(4).map(|c| c.iter().collect::<String>()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn gmail_app_password_uses_plain_login_on_gmail_servers() {
        let mut v = values("me@gmail.com", &sample_app_password());
        v.app_password = true;
        let c = build_config(Kind::Gmail, &v).unwrap();
        assert_eq!(c.provider, Provider::Gmail);
        assert_eq!(c.auth, AuthKind::Password);
        assert_eq!(c.imap.host, "imap.gmail.com");
        assert_eq!(c.imap.port, 993);
        assert_eq!(c.smtp.host, "smtp.gmail.com");
        assert_eq!(c.username, "me@gmail.com");

        v.password = "   ".into();
        assert!(build_config(Kind::Gmail, &v).unwrap_err().contains("app password"));
    }

    #[test]
    fn tab_follows_the_address() {
        assert_eq!(kind_for("a@gmail.com"), Kind::Gmail);
        assert_eq!(kind_for("a@hotmail.com"), Kind::Outlook);
        assert_eq!(kind_for("a@telenet.be"), Kind::Imap);
        assert_eq!(suggested_servers("nope"), (String::new(), String::new()));
    }
}
