//! The About tab of Settings: the version, "Check for updates", the daily check, and
//! links to Rustle's pages on GitHub.

use gpui::prelude::*;
use gpui::{Context, FontWeight, Hsla, SharedString, div, px, relative};

use super::{Entry, SettingsEvent, SettingsView, chip, entry};
use crate::state::{Update, UpdateCheck};
use crate::theme::{Theme, scaled};

/// What the About tab knows of updates; the main window keeps it fresh.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AboutUpdate {
    pub update: Update,
    pub check: UpdateCheck,
    pub unsaved_contact: bool,
    pub unsaved_group_input: bool,
}

impl AboutUpdate {
    /// The line under the version, and its colour.
    pub fn status(&self) -> (String, Hsla) {
        let c = &self.check;
        match &self.update {
            Update::Ready { .. } if self.unsaved_contact => {
                return ("Close Settings and save or cancel the contact before restarting.".into(), Theme::warn());
            }
            Update::Ready { .. } if self.unsaved_group_input => {
                return ("Close Settings and save or cancel the group input before restarting.".into(), Theme::warn());
            }
            Update::Ready { version, .. } => {
                return (format!("Rustle {version} is downloaded. Restart to finish."), Theme::accent());
            }
            Update::Downloading(v) => return (format!("Downloading Rustle {v}…"), Theme::accent()),
            Update::Available(v) => return (format!("Rustle {v} is available."), Theme::accent()),
            Update::None => {}
        }
        if c.checking {
            ("Looking for a newer version…".into(), Theme::muted())
        } else if let Some(error) = &c.error {
            if error == rustle_engine::UPDATES_OFF {
                ("Updates are off in this build.".into(), Theme::muted())
            } else {
                (format!("Could not check: {error}"), Theme::error())
            }
        } else if let Some(at) = c.last {
            let when = if at.date_naive() == chrono::Local::now().date_naive() {
                at.format("%H:%M").to_string()
            } else {
                at.format("%-d %b, %H:%M").to_string()
            };
            (format!("● You have the newest version (checked {when})"), Theme::ok())
        } else {
            ("Not checked yet.".into(), Theme::muted())
        }
    }

    /// The big button: what it says, and whether it does anything now.
    pub fn button(&self) -> (String, bool) {
        match &self.update {
            Update::Ready { .. } => ("Restart now".into(), !self.unsaved_contact && !self.unsaved_group_input),
            Update::Downloading(_) => ("Downloading…".into(), false),
            Update::Available(v) => (format!("Download {v}"), true),
            Update::None if self.check.checking => ("Checking…".into(), false),
            Update::None => ("Check for updates".into(), true),
        }
    }
}

/// A tile that opens one of Rustle's pages.
fn link_tile(id: &'static str, name: &'static str, line: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .flex_col()
        .flex_1()
        .min_w(scaled(150.))
        .gap(px(2.))
        .p_3()
        .rounded(px(6.))
        .border_1()
        .border_color(Theme::border())
        .bg(Theme::bg())
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::bright()).child(format!("{name} ↗")))
        .child(div().text_xs().text_color(Theme::muted()).child(line))
}

impl SettingsView {
    /// The logo, the version, how the last check went, and the update button.
    fn about_hero(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (status, colour) = self.about.status();
        let (label, active) = self.about.button();
        let mut go = div()
            .id("about-update-button")
            .debug_selector(|| "about-update-button".into())
            .flex()
            .flex_none()
            .items_center()
            .h(scaled(34.))
            .px_4()
            .rounded(px(4.))
            .font_weight(FontWeight::SEMIBOLD)
            .child(label);
        go = if active {
            let shown = self.about.update.clone();
            go.bg(Theme::accent()).text_color(Theme::bg()).cursor_pointer().on_click(cx.listener(move |_, _, _, cx| {
                let event = match &shown {
                    Update::None => SettingsEvent::CheckUpdate,
                    _ => SettingsEvent::UpdateButton(shown.clone()),
                };
                cx.emit(event);
            }))
        } else {
            go.border_1().border_color(Theme::input_border()).text_color(Theme::muted())
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_4()
            .py(px(11.))
            .border_t_1()
            .border_color(Theme::row_border())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(scaled(64.))
                    .rounded(px(14.))
                    .bg(Theme::accent())
                    .text_color(Theme::bg())
                    .text_size(scaled(30.))
                    .font_weight(FontWeight::BOLD)
                    .child("R"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(scaled(200.))
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(scaled(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Theme::bright())
                            .child("Rustle"),
                    )
                    .child(div().debug_selector(|| "about-version".into()).text_color(Theme::text()).child(format!(
                        "Version {} · {}",
                        crate::about::VERSION,
                        crate::about::platform()
                    )))
                    .child(
                        div()
                            .debug_selector(|| "about-update-status".into())
                            .pt_1()
                            .text_xs()
                            .text_color(colour)
                            .child(status),
                    ),
            )
            .child(go)
    }

    fn about_footer(&self, cx: &mut Context<Self>) -> gpui::Div {
        let copy_label: SharedString = if self.version_copied { "Copied".into() } else { "Copy version info".into() };
        let licenses = if self.show_licenses { "Hide licenses" } else { "Show licenses" };
        let footer = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .py(px(11.))
            .border_t_1()
            .border_color(Theme::row_border())
            .text_xs()
            .text_color(Theme::muted())
            .child(div().flex_1().min_w(relative(0.3)).child("MIT license · Made with Rust and GPUI"))
            .child(chip("about-licenses".into(), licenses, self.show_licenses).on_click(cx.listener(|t, _, _, cx| {
                t.show_licenses = !t.show_licenses;
                cx.notify();
            })))
            .child(chip("about-copy-version".into(), copy_label, self.version_copied).on_click(cx.listener(
                |t, _, _, cx| {
                    crate::view::write_clipboard(crate::about::version_line(), cx);
                    t.version_copied = true;
                    cx.notify();
                },
            )));
        div().flex().flex_col().child(footer).when(self.show_licenses, |d| {
            d.child(
                div()
                    .debug_selector(|| "about-license-text".into())
                    .text_color(Theme::text())
                    .text_sm()
                    .py_2()
                    .child(crate::about::LICENSES),
            )
        })
    }

    pub(super) fn about_entries(&self, about: &'static str, cx: &mut Context<Self>) -> Vec<Entry> {
        let hero = self.about_hero(cx);
        let on = self.settings.check_updates;
        let daily = vec![
            chip("update-check-daily".into(), "Once a day", on)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.check_updates = true, cx))),
            chip("update-check-asked".into(), "Only when I ask", !on)
                .on_click(cx.listener(|t, _, _, cx| t.change(|s| s.check_updates = false, cx))),
        ];
        let open = |url: String| cx.listener(move |_, _, _, cx| cx.emit(SettingsEvent::OpenLink(url.clone())));
        let tiles = div()
            .flex()
            .flex_wrap()
            .gap_3()
            .py(px(11.))
            .border_t_1()
            .border_color(Theme::row_border())
            .child(
                link_tile("about-source", "Source code", "github.com/J3vb/Rustle")
                    .on_click(open(crate::about::REPO_URL.into())),
            )
            .child(
                link_tile("about-whats-new", "What's new", "Notes for every release")
                    .on_click(open(crate::about::RELEASES_URL.into())),
            )
            .child(
                link_tile("about-report", "Report a problem", "Opens a GitHub issue")
                    .on_click(open(crate::about::NEW_ISSUE_URL.into())),
            );
        vec![
            Entry {
                group: about,
                name: "Check for updates",
                help: "version rustle newest update download restart",
                element: hero,
                setting: true,
            },
            entry(
                about,
                "Check by itself",
                "Look for a newer Rustle once a day and show a card in the corner when there is one. \
                 Nothing is downloaded until you click Download.",
                daily,
            ),
            Entry {
                group: about,
                name: "Links",
                help: "source code github repository what's new release notes report a problem bug issue",
                element: tiles,
                setting: true,
            },
            Entry {
                group: about,
                name: "License",
                help: "licenses mit fonts SIL OFL Atkinson Hyperlegible OpenDyslexic copy version info",
                element: self.about_footer(cx),
                setting: true,
            },
        ]
    }
}
