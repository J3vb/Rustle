//! The Settings dialog. Every click applies at once; there is nothing to save or cancel.

use gpui::prelude::*;
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyBinding, SharedString, Window, actions, div, px,
};

use crate::settings::{
    BUNDLED_FONTS, LineSpacing, MailLook, SYNC_CHOICES, SYSTEM_FONTS, Settings, TextSize, sync_label,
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
    /// The folders are in an order the user chose.
    pub own_folder_order: bool,
    /// The accounts are in an order the user chose.
    pub own_account_order: bool,
    focus: FocusHandle,
}

impl EventEmitter<SettingsEvent> for SettingsView {}

impl SettingsView {
    pub fn new(settings: Settings, mut fonts: Vec<String>, picture_senders: usize, cx: &mut Context<Self>) -> Self {
        // A font chosen earlier stays in the list, also when this computer does not have it (any more).
        if !settings.font.is_empty() && !fonts.contains(&settings.font) {
            fonts.push(settings.font.clone());
        }
        Self {
            settings,
            fonts,
            picture_senders,
            lock: None,
            own_folder_order: false,
            own_account_order: false,
            focus: cx.focus_handle(),
        }
    }

    pub fn with_lock(mut self, password_set: Option<bool>) -> Self {
        self.lock = password_set;
        self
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

/// One setting: its name, a line of help, and the choices.
fn row(name: &'static str, help: &'static str, chips: Vec<gpui::Stateful<gpui::Div>>) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(name))
        .child(div().text_xs().text_color(Theme::muted()).child(help))
        .child(div().flex().flex_wrap().gap_2().pt_1().children(chips))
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
            row("Unlock password", help, chips)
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

        div()
            .id("settings")
            .debug_selector(|| "settings".into())
            .key_context("Settings")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::close))
            .w(scaled(600.))
            .max_h_full()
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
                    .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child("Settings")),
            )
            .child(
                div()
                    .id("settings-body")
                    .debug_selector(|| "settings-body".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_4()
                    .px(px(20.))
                    .py(px(18.))
                    .text_sm()
                    .child(row("Text size", "For everything in the window.", sizes))
                    .child(row("Line spacing", "Room between the lines of a message you read or write.", spacings))
                    .child(row(
                        "Font",
                        "OpenDyslexic and Atkinson Hyperlegible come with Rustle and are made to be easy to read.",
                        fonts,
                    ))
                    .child(sample)
                    .child(row(
                        "Check all folders",
                        "New mail in the Inbox comes in by itself. This is how often every other folder is checked.",
                        intervals,
                    ))
                    .child(row("New mail", "What happens when new mail arrives in an Inbox.", notices))
                    .child(row(
                        "Calendar reminders",
                        "Events that have a reminder show a notification and a line at the top of the window.",
                        reminders,
                    ))
                    .child(row(
                        "Week numbers",
                        "In the calendar: a number in front of each week of the month, and in the title of the week view.",
                        week_numbers,
                    ))
                    .child(row(
                        "Account order",
                        "Drag an account's name in the folder list onto another account to give it that place, or \
                         right-click it and pick Move up or Move down. The standard order is the order you added them in.",
                        account_order,
                    ))
                    .child(row(
                        "Folder order",
                        "Drag a folder onto a folder next to it to give it that place, or right-click it and pick \
                         Move up or Move down. Subfolders move along.",
                        folder_order,
                    ))
                    .child(row(
                        "Message list",
                        "A conversation is a mail and its replies. Its row shows the newest; the arrow opens the rest.",
                        conversations,
                    ))
                    .child(row(
                        "Mail look",
                        "Original look shows a mail the way its sender made it, with its layout, colours and tables. \
                         Clean view shows only the text, in your own font and size. Every mail has a switch as well.",
                        looks,
                    ))
                    .child(row(
                        "Pictures from the web",
                        "A sender can see that you opened a message when it loads pictures from the web. \
                         Mail in Junk always asks first.",
                        pictures,
                    ))
                    .children(lock),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(scaled(56.))
                    .px_4()
                    .border_t_1()
                    .border_color(Theme::border())
                    .child(div().flex_1().text_xs().text_color(Theme::muted()).child("Changes apply right away."))
                    .child(
                        crate::account_form::button("settings-close", "Close", true)
                            .on_click(cx.listener(|t, _, w, cx| t.close(&CloseSettings, w, cx))),
                    ),
            )
    }
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
