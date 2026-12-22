//! The one row at the top of the main window: the app icon, the Mail / Calendar /
//! Contacts switch, the search box, the buttons, and on Windows the window buttons
//! too, because Rustle draws its own title bar there.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, FontWeight, Render, SharedString, Window, WindowControlArea, div, px};

use super::actions::tip_box;
use super::{MailView, Screen, SyncAll, ToggleActivity};
use crate::compose_logic::ComposeKind;
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

/// Height of the top row, in pixels at normal size.
pub(super) const TITLE_BAR_H: f32 = 48.0;
/// Width of one window button (minimise, maximise, close), like Windows' own.
const WINDOW_BUTTON_W: f32 = 46.0;
/// Rustle draws its own title bar on Windows. Elsewhere the system's stays.
pub const OWN_TITLE_BAR: bool = cfg!(target_os = "windows");

/// The tip under a top-row button: its name and its key.
struct BarTip {
    label: &'static str,
    key: &'static str,
    font: SharedString,
}

impl Render for BarTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tip_box(self.label, self.key, self.font.clone()).debug_selector(|| "bar-tip".into())
    }
}

/// A top-row button with an icon and a word. Its key shows on hover.
pub(super) fn bar_button(
    id: &'static str,
    picture: Icon,
    label: &'static str,
    key: &'static str,
    font: SharedString,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .occlude()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.))
        .h(scaled(34.))
        .px(scaled(10.))
        .rounded(px(6.))
        .text_color(Theme::text())
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .child(icon(picture, 16., Theme::text()))
        .child(label)
        .tooltip(move |_, cx| {
            let font = font.clone();
            cx.new(|_| BarTip { label, key, font }).into()
        })
}

/// A rounded orange pill with a count, for what waits: drafts, outbox, snoozed.
pub(super) fn bar_pill(
    id: &'static str,
    picture: Icon,
    label: &'static str,
    count: usize,
    open: bool,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .occlude()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(scaled(30.))
        .px(scaled(11.))
        .rounded_full()
        .border_1()
        .border_color(if open { Theme::accent() } else { gpui::transparent_black() })
        .bg(Theme::accent_soft())
        .text_color(Theme::text())
        .whitespace_nowrap()
        .cursor_pointer()
        .child(icon(picture, 14., Theme::accent()))
        .child(label)
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::accent()).child(count.to_string()))
}

/// One part of the Mail / Calendar / Contacts switch. The chosen one is filled orange.
fn switch_part(id: &'static str, picture: Icon, label: &'static str, chosen: bool) -> gpui::Stateful<gpui::Div> {
    let color = if chosen { Theme::accent() } else { Theme::text() };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .occlude()
        .flex()
        .items_center()
        .gap(px(7.))
        .h(scaled(32.))
        .px(scaled(14.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(color)
        .when(chosen, |d| d.bg(Theme::accent_soft()).font_weight(FontWeight::SEMIBOLD))
        .when(!chosen, |d| d.hover(|s| s.bg(Theme::hover())))
        .child(icon(picture, 16., color))
        .child(label)
}

/// The Rustle icon, decoded once. Drawn from the big picture so it stays sharp.
fn app_icon() -> Arc<gpui::Image> {
    static ICON: std::sync::OnceLock<Arc<gpui::Image>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let png = include_bytes!("../../../../assets/icons/rustle-icon-256.png");
        Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, png.to_vec()))
    })
    .clone()
}

impl MailView {
    pub(super) fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let font = self.font_family();
        let own = self.own_title_bar;
        let switch = div()
            .flex()
            .flex_none()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(9.))
            .border_1()
            .border_color(Theme::border())
            .bg(Theme::bg())
            .child(
                switch_part("screen-mail", Icon::Envelope, "Mail", self.screen == Screen::Mail)
                    .on_click(cx.listener(|this, _, _, cx| this.show_screen(Screen::Mail, cx))),
            )
            .child(
                switch_part("screen-calendar", Icon::Calendar, "Calendar", self.screen == Screen::Calendar)
                    .on_click(cx.listener(|this, _, _, cx| this.show_screen(Screen::Calendar, cx))),
            )
            .child(
                switch_part("screen-contacts", Icon::Person, "Contacts", self.screen == Screen::Contacts)
                    .on_click(cx.listener(|this, _, _, cx| this.show_screen(Screen::Contacts, cx))),
            );
        let search = div()
            .id("search")
            .debug_selector(|| "search".into())
            .key_context("SearchBox")
            .occlude()
            .relative()
            .flex_none()
            .w(scaled(400.))
            .on_action(cx.listener(Self::clear_search))
            .on_action(cx.listener(Self::search_to_list))
            .on_action(cx.listener(Self::suggest_up))
            .on_action(cx.listener(Self::suggest_down))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| this.open_search_panel(cx)))
            .child(self.search.clone())
            .when(self.search_panel_shown(), |d| {
                d.child(div().absolute().left_0().top_full().child(gpui::deferred(
                    gpui::anchored().snap_to_window_with_margin(px(8.)).child(self.render_search_panel(cx)),
                )))
            })
            .when(self.suggestions_shown(), |d| {
                d.child(div().absolute().left_0().top_full().child(gpui::deferred(
                    gpui::anchored().snap_to_window_with_margin(px(8.)).child(self.render_suggestions(cx)),
                )))
            })
            .child(
                div().absolute().top_0().bottom_0().right(px(8.)).flex().items_center().child(
                    div()
                        .px(px(5.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(Theme::input_border())
                        .font_family(Theme::mono_family())
                        .text_xs()
                        .text_color(Theme::muted())
                        .child("Ctrl E"),
                ),
            );
        let activity = if self.layout.show_activity { "Hide activity" } else { "Activity" };
        div()
            .id("title-bar")
            .debug_selector(|| "title-bar".into())
            .when(own, |d| d.window_control_area(WindowControlArea::Drag))
            .flex()
            .flex_none()
            .items_center()
            .gap(scaled(10.))
            .h(scaled(TITLE_BAR_H))
            // On Windows the window buttons lie over the right end, drawn on top of everything.
            .pr(if own { scaled(WINDOW_BUTTON_W * 3. + 12.) } else { scaled(12.) })
            .bg(Theme::bar())
            .border_b_1()
            .border_color(Theme::border())
            .text_sm()
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(scaled(TITLE_BAR_H))
                    .child(gpui::img(app_icon()).debug_selector(|| "app-icon".into()).size(scaled(26.)).flex_none()),
            )
            .child(switch)
            .child(div().flex_1())
            .when(self.screen == Screen::Mail, |d| d.child(search))
            .child(div().flex_1())
            // On the mail screen the orange New mail button of the folder list does this.
            .when(self.screen != Screen::Mail, |d| {
                d.child(
                    bar_button("new-message", Icon::Plus, "New mail", "Ctrl N", font.clone())
                        .on_click(cx.listener(|this, _, _, cx| this.start_compose(ComposeKind::New, cx))),
                )
            })
            .children(self.snoozed_button(cx))
            .when(!self.drafts.is_empty(), |d| {
                d.child(
                    bar_pill("drafts-button", Icon::Drafts, "Drafts", self.drafts.len(), self.show_drafts)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_drafts(cx))),
                )
            })
            .when(!self.outbox.is_empty(), |d| {
                let stuck = self.outbox.iter().any(crate::problems::needs_attention);
                let picture = if stuck { Icon::Warning } else { Icon::Sent };
                d.child(
                    bar_pill("outbox-button", picture, "Outbox", self.outbox.len(), self.show_outbox)
                        // Mail that will not go out by itself turns the button red.
                        .when(stuck, |d| d.bg(Theme::scam_bg()).border_color(Theme::error()))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_outbox(cx))),
                )
            })
            .child(
                bar_button("sync", Icon::Sync, "Sync", "F5", font.clone())
                    .on_click(cx.listener(|this, _, w, cx| this.sync_all(&SyncAll, w, cx))),
            )
            .child(
                bar_button("settings-button", Icon::Gear, "Settings", "Ctrl ,", font.clone())
                    .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx))),
            )
            .child(
                bar_button("activity", Icon::Activity, activity, "Ctrl `", font)
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_activity(&ToggleActivity, w, cx))),
            )
    }

    /// Something dims the window: a dialog, or `others` (cards drawn this frame).
    /// A menu is not counted: a click anywhere closes it.
    pub(super) fn dims_window(&self, others: bool) -> bool {
        others
            || self.keys_open
            || self.folder_dialog.is_some()
            || self.password_dialog.is_some()
            || self.settings_view.is_some()
            || self.web_form.is_some()
            || self.rules_dialog.is_some()
            || self.event_form.is_some()
            || self.form.is_some()
    }

    /// Where dialogs and big views lie. With Rustle's own title bar they start under
    /// the top row, so nothing of theirs sits where the window is dragged.
    pub(super) fn overlay_layer(&self) -> gpui::Div {
        div().absolute().left_0().right_0().bottom_0().top(if self.own_title_bar {
            scaled(TITLE_BAR_H)
        } else {
            scaled(0.)
        })
    }

    /// Minimise, maximise and close, drawn last so no dialog covers them. While a
    /// dialog dims the window, a dimmed strip over the top row still moves it and
    /// keeps the bar's own buttons from being clicked.
    pub(super) fn render_window_buttons(&self, covered: bool, window: &Window) -> impl IntoElement {
        let maximized = window.is_maximized();
        let button = |id: &'static str, picture: Icon, area: WindowControlArea| {
            let close = area == WindowControlArea::Close;
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .window_control_area(area)
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .w(scaled(WINDOW_BUTTON_W))
                .h_full()
                .text_color(Theme::text())
                .group(id)
                .hover(move |s| if close { s.bg(gpui::rgb(0xc42b1c)) } else { s.bg(Theme::hover()) })
                .child(
                    icon(picture, 12., Theme::text())
                        .when(close, |i| i.group_hover(id, |s| s.text_color(gpui::white()))),
                )
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(scaled(TITLE_BAR_H))
            .flex()
            .child(div().id("window-drag-strip").flex_1().h_full().when(covered, |d| {
                d.debug_selector(|| "window-drag-strip".into())
                    .window_control_area(WindowControlArea::Drag)
                    .occlude()
                    .bg(gpui::hsla(0., 0., 0., 0.55))
            }))
            .child(button("window-minimise", Icon::WinMinimize, WindowControlArea::Min))
            .child(button(
                "window-maximise",
                if maximized { Icon::WinRestore } else { Icon::WinMaximize },
                WindowControlArea::Max,
            ))
            .child(button("window-close", Icon::WinClose, WindowControlArea::Close))
    }
}
