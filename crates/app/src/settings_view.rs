//! The Settings dialog: one page, the settings in groups, a search box and a chip per group to
//! jump to it. Every click applies at once; there is nothing to save or cancel.

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, ScrollHandle, SharedString,
    Subscription, Window, actions, div, px,
};

use crate::input::{Changed, TextInput};

use crate::settings::{
    Appearance, BUNDLED_FONTS, LOCK_CHOICES, LineSpacing, MailLook, NoticeDetails, SYNC_CHOICES, SYSTEM_FONTS,
    Settings, TextSize, lock_label, sync_label,
};
use crate::theme::{Theme, scaled};

actions!(settings_view, [CloseSettings]);

pub fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new("escape", CloseSettings, Some("Settings"))]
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
    fonts: Vec<String>,
    /// How many senders are on the "always show pictures" list.
    picture_senders: usize,
    /// `Some(password set?)` when the mail is encrypted (not in the demo).
    lock: Option<bool>,
    /// `Some(on?)` where Rustle can start with Windows.
    pub autostart: Option<bool>,
    /// Switches starting with Windows; tests put a stand-in here.
    pub autostart_switch: fn(bool) -> Result<bool, String>,
    autostart_problem: Option<String>,
    /// The folders are in an order the user chose.
    pub own_folder_order: bool,
    /// The accounts are in an order the user chose.
    pub own_account_order: bool,
    search: Entity<TextInput>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _search_sub: Subscription,
}

/// The groups of settings, in the order they are shown.
/// The choices of the "Undo send" setting, in seconds.
pub const UNDO_SEND_CHOICES: [u32; 5] = [0, 5, 10, 20, 30];

pub const GROUPS: [&str; 5] = ["Reading", "Mail", "Calendar", "Privacy and security", "Accounts and folders"];

/// Does the setting `name` (with its line of `help`, in `group`) fit what was typed in the
/// search box? Every word typed must be somewhere in the three; upper and lower case are the same.
pub fn fits_search(typed: &str, group: &str, name: &str, help: &str) -> bool {
    let all = format!("{group} {name} {help}").to_lowercase();
    typed.to_lowercase().split_whitespace().all(|word| all.contains(word))
}

fn selector_of(group: &str) -> String {
    group.to_lowercase().replace(' ', "-")
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(settings: Settings, mut fonts: Vec<String>, picture_senders: usize, cx: &mut Context<Self>) -> Self {
        // A font chosen earlier stays in the list, also when this computer does not have it (any more).
        if !settings.font.is_empty() && !fonts.contains(&settings.font) {
            fonts.push(settings.font.clone());
        }
        let search = cx.new(|cx| TextInput::new("Search settings", 0, cx));
        let _search_sub = cx.subscribe(&search, |this: &mut Self, _, _: &Changed, cx| {
            // A new search starts at the top of what it found.
            this.scroll.set_offset(gpui::point(px(0.), px(0.)));
            cx.notify();
        });
        Self {
            settings,
            fonts,
            picture_senders,
            lock: None,
            autostart: None,
            autostart_switch: crate::autostart::switch,
            autostart_problem: None,
            own_folder_order: false,
            own_account_order: false,
            search,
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
    pub fn search_for(&mut self, text: &str, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.set_text(text.to_string(), cx));
    }

    /// Bring the group with this place among the shown groups into view.
    fn jump(&mut self, place: usize, cx: &mut Context<Self>) {
        tracing::debug!(place, "settings: jump to a group");
        self.scroll.scroll_to_item(place);
        cx.notify();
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
}

fn entry(group: &'static str, name: &'static str, help: &'static str, chips: Vec<gpui::Stateful<gpui::Div>>) -> Entry {
    Entry { group, name, help, element: row(name, help, chips) }
}

/// One group of settings: its title in the accent colour, then its rows.
fn card(group: &'static str, rows: Vec<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    let selector = format!("settings-group-{}", selector_of(group));
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .flex()
        .flex_col()
        .flex_grow(1.)
        .flex_shrink(1.)
        .flex_basis(scaled(400.))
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

        let [reading, mail, calendar, privacy, accounts] = GROUPS;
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
            Entry { group: reading, name: "Preview", help: "text size line spacing font", element: sample },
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

        // Only the settings that fit the search, and only the groups that still have one.
        let typed = self.searched(cx);
        let mut cards = Vec::new();
        let mut shown_groups = Vec::new();
        for group in GROUPS {
            let mut rows = Vec::new();
            let mut rest = Vec::new();
            for e in entries {
                if e.group != group {
                    rest.push(e);
                } else if fits_search(&typed, e.group, e.name, e.help) {
                    rows.push(e.element);
                }
            }
            entries = rest;
            if let Some(first) = rows.first_mut() {
                // The first row sits right under the title: no line above it.
                *first = std::mem::replace(first, div()).border_t_0().pt_0();
                shown_groups.push(group);
                cards.push(card(group, rows));
            }
        }
        let nothing_found = cards.is_empty();

        let jumps = shown_groups.iter().enumerate().map(|(place, group)| {
            let selector = format!("settings-jump-{}", selector_of(group));
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_none()
                .items_center()
                .h(scaled(26.))
                .px_3()
                .rounded_full()
                .border_1()
                .border_color(Theme::input_border())
                .text_xs()
                .text_color(Theme::text())
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()))
                .child(*group)
                .on_click(cx.listener(move |t, _, _, cx| t.jump(place, cx)))
        });

        div()
            .id("settings")
            .role(gpui::Role::Dialog)
            .aria_label("Settings")
            .debug_selector(|| "settings".into())
            .key_context("Settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .w(scaled(980.))
            .max_w_full()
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
                    .child(div().text_xs().text_color(Theme::muted()).child("Changes apply right away."))
                    .child(
                        crate::account_form::button("settings-close", "Close", true)
                            .on_click(cx.listener(|t, _, w, cx| t.close(&CloseSettings, w, cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .pt_3()
                    .text_xs()
                    .child(div().text_color(Theme::muted()).child("Jump to"))
                    .children(jumps),
            )
            .child(
                div()
                    .id("settings-body")
                    .debug_selector(|| "settings-body".into())
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .content_start()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .gap_3()
                    .px_4()
                    .py_3()
                    .text_sm()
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
            )
    }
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
        assert_eq!(GROUPS.len(), 5);
    }
}
