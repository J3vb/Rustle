//! The Settings dialog: a tab per group of settings down the left, the settings of the chosen
//! tab on the right, and a search box that looks through every tab. Every click applies at
//! once; there is nothing to save or cancel.

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, ScrollHandle, SharedString,
    Subscription, Window, actions, div, px, relative,
};

use crate::input::{Changed, TextInput};

use crate::settings::{
    Appearance, BUNDLED_FONTS, LOCK_CHOICES, LineSpacing, MailLook, NoticeDetails, SYNC_CHOICES, SYSTEM_FONTS,
    Settings, TextSize, lock_label, sync_label,
};
use crate::theme::{Theme, scaled};

mod about;
mod sign_in;
mod support;

pub use about::AboutUpdate;

actions!(settings_view, [CloseSettings, NextTab, PrevTab, OpenFirstHit, NextBox, PrevBox]);

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("Settings");
    vec![
        KeyBinding::new("escape", CloseSettings, ctx),
        KeyBinding::new("ctrl-tab", NextTab, ctx),
        KeyBinding::new("ctrl-pagedown", NextTab, ctx),
        KeyBinding::new("down", NextTab, ctx),
        KeyBinding::new("ctrl-shift-tab", PrevTab, ctx),
        KeyBinding::new("ctrl-pageup", PrevTab, ctx),
        KeyBinding::new("up", PrevTab, ctx),
        KeyBinding::new("enter", OpenFirstHit, ctx),
        KeyBinding::new("tab", NextBox, ctx),
        KeyBinding::new("shift-tab", PrevBox, ctx),
    ]
}

pub enum SettingsEvent {
    /// The user picked something; the new settings are in effect from now.
    Changed(Settings),
    /// Empty the list of senders whose web pictures always show.
    ForgetPictureSenders,
    /// Open the unlock password dialog.
    Password(crate::lock::PasswordAsk),
    /// Lock Rustle now (only offered when an unlock password is set).
    LockNow,
    /// Forget the order the user gave the folders.
    StandardFolderOrder,
    /// Forget the order the user gave the accounts.
    StandardAccountOrder,
    /// Ask where to save a support bundle, then make it.
    ExportSupportBundle,
    /// Look for a newer Rustle now.
    CheckUpdate,
    /// The update button once a newer Rustle is known: download it, or restart into it.
    UpdateButton(crate::state::Update),
    /// Open one of Rustle's own pages (About tab) in the browser.
    OpenLink(String),
    Close,
}

/// The fonts to offer: the ones that come with Rustle, then the known easy-to-read
/// fonts this computer has.
pub fn fonts_to_offer(cx: &App) -> Vec<String> {
    let installed = cx.text_system().all_font_names();
    let mut fonts: Vec<String> = BUNDLED_FONTS.iter().map(|f| f.to_string()).collect();
    for font in SYSTEM_FONTS {
        if installed.iter().any(|name| name.eq_ignore_ascii_case(font)) {
            fonts.push(font.to_string());
        }
    }
    fonts
}

pub struct SettingsView {
    pub settings: Settings,
    pub save_failed: bool,
    fonts: Vec<String>,
    /// How many senders are on the "always show pictures" list.
    picture_senders: usize,
    /// `Some(password set?)` when the mail is encrypted (not in the demo).
    lock: Option<bool>,
    /// There is a tray icon, so closing the window can keep Rustle running.
    pub tray: bool,
    /// Languages Windows can spell check; empty where there is no spell checker.
    pub spell_languages: Vec<String>,
    /// `Some(on?)` where Rustle can start with Windows.
    pub autostart: Option<bool>,
    /// Switches starting with Windows; tests put a stand-in here.
    pub autostart_switch: fn(bool) -> Result<bool, String>,
    autostart_problem: Option<String>,
    /// The folders are in an order the user chose.
    pub own_folder_order: bool,
    /// The accounts are in an order the user chose.
    pub own_account_order: bool,
    /// Where the log files are, for the list of what goes in a support bundle.
    pub log_dir: Option<std::path::PathBuf>,
    show_bundle: bool,
    /// How the last support bundle went: where it was saved, or what went wrong.
    pub bundle_note: Option<Result<String, String>>,
    /// Updates as the About tab shows them; the main window keeps it fresh.
    pub about: AboutUpdate,
    /// "Copy version info" was clicked.
    version_copied: bool,
    show_licenses: bool,
    /// The boxes for the user's own Gmail and Outlook sign-in ids (not in the demo).
    pub sign_in: Option<sign_in::SignInFields>,
    search: Entity<TextInput>,
    /// The place in `GROUPS` of the tab that is open.
    pub tab: usize,
    /// The first group with a setting that fits the search, as of the last draw.
    first_hit: Option<usize>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _search_sub: Subscription,
}

/// The choices of the "Undo send" setting, in seconds.
pub const UNDO_SEND_CHOICES: [u32; 5] = [0, 5, 10, 20, 30];

/// The groups of settings, one tab each, in the order they are shown.
pub const GROUPS: [&str; 7] =
    ["Reading", "Mail", "Calendar", "Privacy and security", "Accounts and folders", "Help", "About"];

/// Does the setting `name` (with its line of `help`, in `group`) fit what was typed in the
/// search box? Every word typed must be somewhere in the three; upper and lower case are the same.
pub fn fits_search(typed: &str, group: &str, name: &str, help: &str) -> bool {
    let all = format!("{group} {name} {help}").to_lowercase();
    typed.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

pub(crate) fn selector_of(group: &str) -> String {
    group.to_lowercase().replace(' ', "-")
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(settings: Settings, mut fonts: Vec<String>, picture_senders: usize, cx: &mut Context<Self>) -> Self {
        // A font chosen earlier stays in the list, also when this computer does not have it (any more).
        if !settings.font.is_empty() && !fonts.contains(&settings.font) {
            fonts.push(settings.font.clone());
        }
        if rustle_winshell::spell::AVAILABLE {
            cx.spawn(async move |this, cx| {
                let languages = cx.background_spawn(async { crate::spellcheck::languages() }).await;
                let _ = this.update(cx, |view, cx| {
                    view.spell_languages = languages;
                    cx.notify();
                });
            })
            .detach();
        }
        let search = cx.new(|cx| TextInput::new("Search settings", 0, cx));
        let _search_sub = cx.subscribe(&search, |this: &mut Self, _, _: &Changed, cx| {
            // A new search starts at the top of what it found.
            this.scroll.set_offset(gpui::point(px(0.), px(0.)));
            cx.notify();
        });
        Self {
            settings,
            save_failed: false,
            fonts,
            picture_senders,
            lock: None,
            tray: false,
            spell_languages: Vec::new(),
            autostart: None,
            autostart_switch: crate::autostart::switch,
            autostart_problem: None,
            own_folder_order: false,
            own_account_order: false,
            log_dir: None,
            show_bundle: false,
            bundle_note: None,
            about: AboutUpdate::default(),
            version_copied: false,
            show_licenses: false,
            sign_in: None,
            search,
            tab: 0,
            first_hit: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _search_sub,
        }
    }

    /// What is typed in the search box.
    pub fn searched(&self, cx: &App) -> String {
        self.search.read(cx).text().trim().to_string()
    }

    #[cfg(test)]
    pub fn search_text(&self, cx: &App) -> String {
        self.search.read(cx).text().to_string()
    }

    #[cfg(test)]
    pub fn search_for(&mut self, text: &str, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.set_text(text.to_string(), cx));
    }

    /// Open the tab of the group with this place in `GROUPS`. A search that was going on
    /// ends, so the whole group shows; Ctrl+Z in the search box brings it back.
    pub fn open_tab(&mut self, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(group) = GROUPS.get(tab) else { return };
        tracing::debug!(group, "settings: open a tab");
        self.tab = tab;
        // Also a box with only spaces in it is emptied. Clearing sends Changed, which
        // scrolls back to the top as well.
        self.search.update(cx, |input, cx| input.clear(window, cx));
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// The next or previous tab, going round at the ends. Not while searching: then the
    /// arrow keys belong to the search box and the results show every tab.
    fn step_tab(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.searched(cx).is_empty() || self.typing_sign_in(window, cx) {
            return;
        }
        let n = GROUPS.len();
        let tab = if forward { (self.tab + 1) % n } else { (self.tab + n - 1) % n };
        self.open_tab(tab, window, cx);
    }

    fn next_tab(&mut self, _: &NextTab, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(true, window, cx);
    }

    fn prev_tab(&mut self, _: &PrevTab, window: &mut Window, cx: &mut Context<Self>) {
        self.step_tab(false, window, cx);
    }

    /// Enter in the search: open the tab of the first setting that fits.
    fn open_first_hit(&mut self, _: &OpenFirstHit, window: &mut Window, cx: &mut Context<Self>) {
        if self.searched(cx).is_empty() {
            return;
        }
        if let Some(tab) = self.first_hit {
            self.open_tab(tab, window, cx);
        }
    }

    pub fn with_lock(mut self, password_set: Option<bool>) -> Self {
        self.lock = password_set;
        self
    }

    fn set_autostart(&mut self, on: bool, cx: &mut Context<Self>) {
        match (self.autostart_switch)(on) {
            Ok(now) => {
                self.autostart = Some(now);
                self.autostart_problem = None;
            }
            Err(e) => {
                tracing::warn!(error = %e, on, "could not switch start with Windows");
                self.autostart_problem = Some(format!("Windows did not allow it: {e}"));
            }
        }
        cx.notify();
    }

    fn forget_picture_senders(&mut self, cx: &mut Context<Self>) {
        self.picture_senders = 0;
        cx.emit(SettingsEvent::ForgetPictureSenders);
        cx.notify();
    }

    fn standard_folder_order(&mut self, cx: &mut Context<Self>) {
        if self.own_folder_order {
            self.own_folder_order = false;
            cx.emit(SettingsEvent::StandardFolderOrder);
            cx.notify();
        }
    }

    fn standard_account_order(&mut self, cx: &mut Context<Self>) {
        if self.own_account_order {
            self.own_account_order = false;
            cx.emit(SettingsEvent::StandardAccountOrder);
            cx.notify();
        }
    }

    fn change(&mut self, edit: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let before = self.settings.clone();
        edit(&mut self.settings);
        if self.settings != before {
            cx.emit(SettingsEvent::Changed(self.settings.clone()));
            cx.notify();
        }
    }

    fn close(&mut self, _: &CloseSettings, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SettingsEvent::Close);
    }
}

fn chip(id: String, text: impl Into<SharedString>, chosen: bool) -> gpui::Stateful<gpui::Div> {
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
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
        .child(text.into())
}

/// One setting: its name and a line of help on the left, the choices on the right.
/// In a narrow card the choices drop below the text.
fn row(name: &'static str, help: &'static str, chips: Vec<gpui::Stateful<gpui::Div>>) -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_x_4()
        .gap_y_2()
        .py(px(11.))
        .border_t_1()
        .border_color(Theme::row_border())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(scaled(170.))
                .gap(px(2.))
                .child(div().font_weight(FontWeight::MEDIUM).text_color(Theme::bright()).child(name))
                .child(div().text_xs().text_color(Theme::muted()).child(help)),
        )
        .child(div().flex().flex_wrap().flex_none().max_w_full().gap_1().children(chips))
}

/// A setting of one group, with the text the search looks in.
struct Entry {
    group: &'static str,
    name: &'static str,
    help: &'static str,
    element: gpui::Div,
    /// A real setting, counted on the tabs while searching (the preview box is not).
    setting: bool,
}

fn entry(group: &'static str, name: &'static str, help: &'static str, chips: Vec<gpui::Stateful<gpui::Div>>) -> Entry {
    Entry { group, name, help, element: row(name, help, chips), setting: true }
}

/// One group of settings: its title in the accent colour, then its rows.
fn card(group: &'static str, rows: Vec<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    let selector = format!("settings-group-{}", selector_of(group));
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_col()
        .flex_none()
        .w_full()
        .min_w_0()
        .px_4()
        .pt_3()
        .pb_1()
        .rounded(px(6.))
        .bg(Theme::bar())
        .border_1()
        .border_color(Theme::border())
        .child(
            div()
                .pb_2()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(Theme::accent())
                .child(group.to_uppercase()),
        )
        .children(rows)
}

impl Render for SettingsView {
    #[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.settings.clone();

        let sizes = TextSize::ALL
            .into_iter()
            .map(|size| {
                chip(format!("text-size-{size:?}"), size.label(), s.text_size == size)
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.text_size = size, cx)))
            })
            .collect();
        let spacings = LineSpacing::ALL
            .into_iter()
            .map(|spacing| {
                chip(format!("line-spacing-{spacing:?}"), spacing.label(), s.line_spacing == spacing)
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.line_spacing = spacing, cx)))
            })
            .collect();
        let colours = Appearance::ALL
            .into_iter()
            .map(|look| {
                chip(format!("colours-{look:?}"), look.label(), s.appearance == look)
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.appearance = look, cx)))
            })
            .collect();
        let mut fonts = vec![
            chip("font-standard".into(), "Standard", s.font.is_empty())
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.font.clear(), cx))),
        ];
        for font in self.fonts.clone() {
            let chosen = s.font == font;
            let label = font.clone();
            fonts.push(
                chip(format!("font-{font}"), label, chosen)
                    .font_family(font.clone())
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.font = font.clone(), cx))),
            );
        }
        let intervals = SYNC_CHOICES
            .into_iter()
            .map(|minutes| {
                chip(format!("sync-{minutes}"), sync_label(minutes), s.sync_minutes == minutes)
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.sync_minutes = minutes, cx)))
            })
            .collect();
        let notices = vec![
            chip("notify-on".into(), "Show a notification", s.notify_new_mail)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.notify_new_mail = true, cx))),
            chip("notify-off".into(), "No notification", !s.notify_new_mail)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.notify_new_mail = false, cx))),
        ];
        let reminders = vec![
            chip("reminders-on".into(), "Remind me", s.calendar_reminders)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.calendar_reminders = true, cx))),
            chip("reminders-off".into(), "No reminders", !s.calendar_reminders)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.calendar_reminders = false, cx))),
        ];
        let week_numbers = vec![
            chip("week-numbers-on".into(), "Show week numbers", s.calendar_week_numbers)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.calendar_week_numbers = true, cx))),
            chip("week-numbers-off".into(), "No week numbers", !s.calendar_week_numbers)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.calendar_week_numbers = false, cx))),
        ];
        let agenda = vec![
            chip("agenda-on".into(), "Show today", s.show_agenda)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.show_agenda = true, cx))),
            chip("agenda-off".into(), "Hide it", !s.show_agenda)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.show_agenda = false, cx))),
        ];
        let folder_order = vec![if self.own_folder_order {
            chip("folder-order-standard".into(), "Back to the standard order", false)
                .on_click(cx.listener(|t, _, _, cx| t.standard_folder_order(cx)))
        } else {
            chip("folder-order-is-standard".into(), "Standard order", true)
        }];
        let account_order = vec![if self.own_account_order {
            chip("account-order-standard".into(), "Back to the standard order", false)
                .on_click(cx.listener(|t, _, _, cx| t.standard_account_order(cx)))
        } else {
            chip("account-order-is-standard".into(), "Standard order", true)
        }];
        let undo = UNDO_SEND_CHOICES
            .into_iter()
            .map(|secs| {
                let label = if secs == 0 { "Off".to_string() } else { format!("{secs} seconds") };
                chip(format!("undo-send-{secs}"), label, s.undo_send_seconds == secs)
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.undo_send_seconds = secs, cx)))
            })
            .collect();
        let conversations = vec![
            chip("conversations-on".into(), "One row per conversation", s.conversations)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.conversations = true, cx))),
            chip("conversations-off".into(), "One row per mail", !s.conversations)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.conversations = false, cx))),
        ];
        let looks = vec![
            chip("look-original-default".into(), "Original look", s.mail_look == MailLook::Original)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.mail_look = MailLook::Original, cx))),
            chip("look-clean-default".into(), "Clean view", s.mail_look == MailLook::Clean)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.mail_look = MailLook::Clean, cx))),
        ];
        let details = |id: &str, label: &'static str, choice: NoticeDetails| {
            chip(id.into(), label, s.notice_details == choice)
                .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.notice_details = choice, cx)))
        };
        let notice_details = vec![
            details("notice-details-locked", "Hide when a password is set", NoticeDetails::HideWhenLocked),
            details("notice-details-show", "Always show", NoticeDetails::Show),
            details("notice-details-hide", "Always hide", NoticeDetails::Hide),
        ];
        let dark_mail = vec![
            chip("dark-mail-on".into(), "Dark", s.dark_mail)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.dark_mail = true, cx))),
            chip("dark-mail-off".into(), "As the sender made it", !s.dark_mail)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.dark_mail = false, cx))),
        ];
        let mut spelling = vec![
            chip("spell-windows".into(), "Windows' language", s.spell_language.is_empty())
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.spell_language.clear(), cx))),
        ];
        for lang in &self.spell_languages {
            let l = lang.clone();
            spelling.push(
                chip(format!("spell-{lang}"), lang.clone(), s.spell_language == *lang)
                    .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.spell_language = l.clone(), cx))),
            );
        }
        spelling.push(
            chip("spell-off".into(), "Off", s.spell_language == crate::spellcheck::OFF).on_click(
                cx.listener(|t, _, _, cx| t.change(|s| s.spell_language = crate::spellcheck::OFF.into(), cx)),
            ),
        );
        let closing = vec![
            chip("close-to-tray".into(), "Keep running in the tray", s.close_to_tray)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.close_to_tray = true, cx))),
            chip("close-quits".into(), "Quit Rustle", !s.close_to_tray)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.close_to_tray = false, cx))),
        ];
        let autostart = self.autostart.map(|on| {
            let mut chips = vec![
                chip("autostart-on".into(), "Start with Windows", on)
                    .on_click(cx.listener(|t, _, _, cx| t.set_autostart(true, cx))),
                chip("autostart-off".into(), "Only when I open it", !on)
                    .on_click(cx.listener(|t, _, _, cx| t.set_autostart(false, cx))),
            ];
            if let Some(problem) = &self.autostart_problem {
                chips.push(
                    div()
                        .id("autostart-problem")
                        .debug_selector(|| "autostart-problem".into())
                        .text_color(Theme::error())
                        .child(problem.clone()),
                );
            }
            entry(
                GROUPS[1],
                "Start with Windows",
                "Rustle opens in the background when you sign in to Windows, so new mail comes in from the start.",
                chips,
            )
        });
        let mut pictures = vec![
            chip("pictures-ask".into(), "Ask first", s.ask_before_web_pictures)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.ask_before_web_pictures = true, cx))),
            chip("pictures-always".into(), "Always show", !s.ask_before_web_pictures)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.ask_before_web_pictures = false, cx))),
        ];
        if self.picture_senders > 0 {
            let label = match self.picture_senders {
                1 => "Forget 1 trusted sender".to_string(),
                n => format!("Forget {n} trusted senders"),
            };
            pictures.push(
                chip("pictures-forget".into(), label, false)
                    .on_click(cx.listener(|t, _, _, cx| t.forget_picture_senders(cx))),
            );
        }

        let lock = self.lock.map(|password_set| {
            use crate::lock::PasswordAsk;
            let ask = |id: &str, label: &'static str, ask: PasswordAsk| {
                chip(id.into(), label, false)
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::Password(ask))))
            };
            let (help, chips) = if password_set {
                (
                    "Your mail on this PC is encrypted and locked with your password. Rustle asks for it at every start.",
                    vec![
                        ask("password-change", "Change password", PasswordAsk::Change),
                        ask("password-remove", "Remove password", PasswordAsk::Remove),
                    ],
                )
            } else {
                (
                    "Your mail on this PC is encrypted. The key is kept in Windows, so anyone who can sign in to \
                     your Windows account can open it. A password locks it for them too.",
                    vec![ask("password-set", "Set an unlock password", PasswordAsk::Set)],
                )
            };
            entry(GROUPS[3], "Unlock password", help, chips)
        });
        // Locking needs the password: without one the key opens by itself.
        let away = (self.lock == Some(true)).then(|| {
            let mut chips: Vec<_> = LOCK_CHOICES
                .into_iter()
                .map(|minutes| {
                    chip(format!("lock-after-{minutes}"), lock_label(minutes), s.lock_after_minutes == minutes)
                        .on_click(cx.listener(move |t, _, _, cx| t.change(|s| s.lock_after_minutes = minutes, cx)))
                })
                .collect();
            chips.push(
                chip("lock-with-windows".into(), "Also when Windows locks or sleeps", s.lock_with_windows)
                    .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.lock_with_windows = !s.lock_with_windows, cx))),
            );
            chips.push(
                chip("lock-now".into(), "Lock now", false)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::LockNow))),
            );
            entry(
                GROUPS[3],
                "Lock when away",
                "After this long without keyboard or mouse, Rustle closes your mail and asks for the unlock \
                 password again. While it is locked, no new mail comes in and calendar reminders do not show.",
                chips,
            )
        });

        let sample = div()
            .debug_selector(|| "settings-sample".into())
            .p_3()
            .rounded(px(4.))
            .bg(Theme::bg())
            .border_1()
            .border_color(Theme::border())
            .line_height(scaled(s.line_spacing.line_px()))
            .child("This is how a message looks with these choices.")
            .child(div().child("A second line shows the room between lines."));

        let sample = div().py(px(11.)).border_t_1().border_color(Theme::row_border()).child(sample);

        let [reading, mail, calendar, privacy, accounts, help, about] = GROUPS;
        let mut entries = vec![
            entry(reading, "Text size", "For everything in the window.", sizes),
            entry(reading, "Line spacing", "Room between the lines of a message you read or write.", spacings),
            entry(
                reading,
                "Colours",
                "Dark or light. Like Windows follows the light or dark mode of Windows, also when it changes.",
                colours,
            ),
            entry(
                reading,
                "Font",
                "OpenDyslexic and Atkinson Hyperlegible come with Rustle and are made to be easy to read.",
                fonts,
            ),
            Entry {
                group: reading,
                name: "Preview",
                help: "text size line spacing font",
                element: sample,
                setting: false,
            },
            entry(
                reading,
                "Mail look",
                "Original look shows a mail the way its sender made it, with its layout, colours and tables. \
                 Clean view shows only the text, in your own font and size. Every mail has a switch as well.",
                looks,
            ),
            entry(
                reading,
                "Mail colours",
                "Dark turns the original look of a mail dark, like the rest of Rustle (dark mode). \
                 Pictures keep their own colours. The clean view is always dark.",
                dark_mail,
            ),
            entry(
                mail,
                "Check all folders",
                "New mail in the Inbox comes in by itself. This is how often every other folder is checked.",
                intervals,
            ),
            entry(mail, "New mail", "What happens when new mail arrives in an Inbox.", notices),
            entry(
                mail,
                "Undo send",
                "After Send, a message waits this long with an Undo button before it goes out.",
                undo,
            ),
            entry(
                mail,
                "Message list",
                "A conversation is a mail and its replies. Its row shows the newest; the arrow opens the rest.",
                conversations,
            ),
            entry(
                calendar,
                "Calendar reminders",
                "Events that have a reminder show a notification and a line at the top of the window.",
                reminders,
            ),
            entry(
                calendar,
                "Week numbers",
                "In the calendar: a number in front of each week of the month, and in the title of the week view.",
                week_numbers,
            ),
            entry(
                calendar,
                "Today's agenda",
                "Under the folder list: today's events, so a quick look needs no calendar screen.",
                agenda,
            ),
            entry(
                privacy,
                "Pictures from the web",
                "A sender can see that you opened a message when it loads pictures from the web. \
                 Mail in Junk always asks first.",
                pictures,
            ),
            entry(
                privacy,
                "Notification details",
                "Windows keeps notifications and can show them on the lock screen. Hidden details means a \
                 notification says only \"New mail\" or \"Calendar reminder\", without sender, subject or title.",
                notice_details,
            ),
        ];
        if !self.spell_languages.is_empty() {
            entries.push(entry(
                GROUPS[1],
                "Spell check",
                "Words Windows doesn't know get a red wavy line while you write. Right-click one for suggestions. \
                 A new choice counts for the next mail you start.",
                spelling,
            ));
        }
        if self.tray {
            entries.push(entry(
                GROUPS[1],
                "Closing the window",
                "In the tray (by the clock) Rustle keeps getting new mail and reminders. Right-click its icon to quit.",
                closing,
            ));
        }
        entries.extend(autostart);
        entries.extend(lock);
        entries.extend(away);
        entries.extend([
            entry(
                accounts,
                "Account order",
                "Drag an account's name in the folder list onto another account to give it that place, or \
                 right-click it and pick Move up or Move down. The standard order is the order you added them in.",
                account_order,
            ),
            entry(
                accounts,
                "Folder order",
                "Drag a folder onto a folder next to it to give it that place, or right-click it and pick \
                 Move up or Move down. Subfolders move along.",
                folder_order,
            ),
        ]);
        entries.extend(self.sign_in_entries(accounts, cx));
        entries.extend(self.support_entries(help, cx));
        entries.extend(self.about_entries(about, cx));

        // Without a search: the settings of the open tab. With one: the settings of every
        // tab that fit it, under the name of their group, and a count on each tab.
        let typed = self.searched(cx);
        let searching = !typed.is_empty();
        let mut cards = Vec::new();
        let mut hits = [0usize; GROUPS.len()];
        for (place, group) in GROUPS.into_iter().enumerate() {
            let mut rows = Vec::new();
            let mut rest = Vec::new();
            for e in entries {
                if e.group != group {
                    rest.push(e);
                } else if fits_search(&typed, e.group, e.name, e.help) {
                    hits[place] += usize::from(e.setting);
                    rows.push(e.element);
                }
            }
            entries = rest;
            // While searching, a group shows only when a real setting of it fits, not for
            // the preview box alone: the counts on the tabs, Enter and the results agree.
            if (if searching { hits[place] > 0 } else { place == self.tab })
                && let Some(first) = rows.first_mut()
            {
                // The first row sits right under the title: no line above it.
                *first = std::mem::replace(first, div()).border_t_0().pt_0();
                cards.push(card(group, rows));
            }
        }
        self.first_hit = hits.iter().position(|&n| n > 0);
        let nothing_found = cards.is_empty();

        let tabs = GROUPS.into_iter().enumerate().map(|(place, group)| {
            let count = searching.then_some(hits[place]);
            tab(group, !searching && place == self.tab, count)
                .on_click(cx.listener(move |t, _, w, cx| t.open_tab(place, w, cx)))
        });

        div()
            .id("settings")
            .role(gpui::Role::Dialog)
            .aria_label("Settings")
            .debug_selector(|| "settings".into())
            .key_context("Settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .on_action(cx.listener(Self::next_tab))
            .on_action(cx.listener(Self::prev_tab))
            .on_action(cx.listener(Self::open_first_hit))
            .on_action(cx.listener(Self::next_box))
            .on_action(cx.listener(Self::prev_box))
            // Most of the main window, so a whole tab fits without much scrolling; not wider
            // than reads well on a big screen.
            .w(relative(0.9))
            .h(relative(0.95))
            .max_w(scaled(1280.))
            .max_h_full()
            .flex()
            .flex_col()
            .bg(Theme::bg())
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
                    .gap_4()
                    .h(scaled(48.))
                    .px_4()
                    .bg(Theme::bar())
                    .border_b_1()
                    .border_color(Theme::border())
                    .text_sm()
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child("Settings"))
                    .child(
                        div()
                            .debug_selector(|| "settings-search".into())
                            .w(scaled(280.))
                            .flex_shrink(1.)
                            .min_w_0()
                            .child(self.search.clone()),
                    )
                    .child(div().flex_1())
                    .child(if self.save_failed {
                        div()
                            .debug_selector(|| "settings-save-failed".into())
                            .text_xs()
                            .text_color(Theme::error())
                            .child("Save failed. Changes apply only until you quit.")
                    } else {
                        div().text_xs().text_color(Theme::muted()).child("Changes apply right away.")
                    })
                    .child(
                        crate::account_form::button("settings-close", "Close", true)
                            .on_click(cx.listener(|t, _, w, cx| t.close(&CloseSettings, w, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("settings-tabs")
                            .debug_selector(|| "settings-tabs".into())
                            .flex()
                            .flex_col()
                            .flex_none()
                            .w(scaled(210.))
                            .gap_1()
                            .p_2()
                            .overflow_y_scroll()
                            .bg(Theme::bar())
                            .border_r_1()
                            .border_color(Theme::border())
                            .text_sm()
                            .children(tabs),
                    )
                    .child(
                        div()
                            .id("settings-body")
                            .debug_selector(|| "settings-body".into())
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .gap_3()
                            .px_4()
                            .py_3()
                            .text_sm()
                            .when(searching && !nothing_found, |d| {
                                d.child(
                                    div()
                                        .debug_selector(|| "settings-search-results".into())
                                        .text_xs()
                                        .text_color(Theme::muted())
                                        .child("Settings from every tab that fit the search. A tab on the left shows its whole group."),
                                )
                            })
                            .children(cards)
                            .when(nothing_found, |d| {
                                d.child(
                                    div()
                                        .debug_selector(|| "settings-nothing-found".into())
                                        .py_4()
                                        .text_color(Theme::muted())
                                        .child("No setting fits this search."),
                                )
                            }),
                    ),
            )
    }
}

/// A tab in the list on the left. While searching it shows how many settings of its group
/// fit, and a tab without any is dimmed.
fn tab(group: &'static str, chosen: bool, hits: Option<usize>) -> gpui::Stateful<gpui::Div> {
    let selector = format!("settings-tab-{}", selector_of(group));
    let count_selector = format!("{selector}-{}", hits.unwrap_or(0));
    let empty = hits == Some(0);
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_none()
        .items_center()
        .justify_between()
        .gap_2()
        .h(scaled(34.))
        .px_3()
        .rounded(px(4.))
        .border_l_2()
        .cursor_pointer()
        .when(chosen, |d| {
            d.border_color(Theme::accent())
                .bg(Theme::accent_soft())
                .text_color(Theme::bright())
                .font_weight(FontWeight::MEDIUM)
        })
        .when(!chosen, |d| {
            d.border_color(gpui::transparent_black())
                .text_color(if empty { Theme::muted() } else { Theme::text() })
                .hover(|s| s.bg(Theme::hover()))
        })
        .child(group)
        .when_some(hits.filter(|&n| n > 0), |d, n| {
            d.child(
                div()
                    .debug_selector(move || count_selector.clone())
                    .text_xs()
                    .text_color(Theme::accent())
                    .child(n.to_string()),
            )
        })
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_looks_in_group_name_and_help_and_wants_every_word() {
        let fits = |typed| fits_search(typed, "Calendar", "Week numbers", "A number in front of each week.");
        assert!(fits(""), "nothing typed: everything fits");
        assert!(fits("   "));
        assert!(fits("week"));
        assert!(fits("WEEK Numb"), "case does not matter, part of a word is enough");
        assert!(fits("calendar"), "the group counts");
        assert!(fits("front"), "the help line counts");
        assert!(fits("numbers calendar"), "words in any order");
        assert!(!fits("week font"), "every word must be there");
        assert!(!fits("password"));
    }

    #[test]
    fn group_names_make_plain_selectors() {
        assert_eq!(selector_of("Privacy and security"), "privacy-and-security");
        assert_eq!(GROUPS.len(), 7);
    }
}
