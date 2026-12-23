//! The one row at the top of the main window: the app icon, the Mail / Calendar /
//! Contacts switch, the search box, the buttons, and on Windows the window buttons
//! too, because Rustle draws its own title bar there. In a window too narrow for the
//! words, the switch and the buttons show their icons only, and the words on hover.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{Context, FontWeight, Render, SharedString, Styled, TextRun, Window, WindowControlArea, div, px};

use super::actions::tip_box;
use super::{MailView, Screen, SyncAll, ToggleActivity};
use crate::compose_logic::ComposeKind;
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

/// Height of the top row, in pixels at normal size.
pub(super) const TITLE_BAR_H: f32 = 48.0;
/// Width of the search box where there is room.
const SEARCH_W: f32 = 400.0;

/// The space in and between the parts of the row. A pair is the space left and right of
/// a part, and between its icon and words.
struct Spacing {
    /// Between the parts of the row, and after the last one.
    gap: f32,
    end: f32,
    icon_box: f32,
    /// Around and between the three parts of the screen switch.
    switch: (f32, f32),
    switch_part: (f32, f32),
    button: (f32, f32),
    pill: (f32, f32),
    /// The least the search box shrinks to: its clear button always fits.
    search: f32,
}

/// As designed, closer together, and as close as it goes (half a screen with every
/// button showing).
const SPACINGS: [Spacing; 3] = [
    Spacing {
        gap: 10.,
        end: 12.,
        icon_box: TITLE_BAR_H,
        switch: (3., 2.),
        switch_part: (14., 7.),
        button: (10., 7.),
        pill: (11., 6.),
        search: 90.,
    },
    Spacing {
        gap: 4.,
        end: 2.,
        icon_box: 34.,
        switch: (2., 0.),
        switch_part: (7., 4.),
        button: (4., 3.),
        pill: (6., 3.),
        search: 48.,
    },
    Spacing {
        gap: 2.,
        end: 2.,
        icon_box: 30.,
        switch: (1., 0.),
        switch_part: (3., 3.),
        button: (2., 2.),
        pill: (4., 2.),
        search: 44.,
    },
];

/// The `SPACINGS` a window `width` wide (at normal text size) gets while the words fit
/// in it: `buttons` count those beyond Sync, Settings and Activity (Drafts, Outbox,
/// Snoozed, New mail).
fn roomy_spacing(width: f32, buttons: usize, long_activity: bool, own_title_bar: bool) -> usize {
    let n = buttons as f32;
    // What "Hide activity" and Rustle's own window buttons add to the room needed.
    let more = if long_activity { 35. } else { 0. } - if own_title_bar { 0. } else { WINDOW_BUTTON_W * 3. };
    if width >= 1000. + 125. * n + more {
        0
    } else if width >= 790. + 100. * n + more {
        1
    } else {
        2
    }
}

/// What the row holds this frame, with how wide each of its words is drawn.
struct Contents {
    /// Mail, Calendar, Contacts.
    switch: [f32; 3],
    /// Each button with a count: its word and its number.
    pills: Vec<(f32, f32)>,
    /// The words of the other buttons.
    buttons: Vec<f32>,
    search: bool,
    own_title_bar: bool,
    /// The text size compared to Normal.
    scale: f32,
}

impl Contents {
    /// The least width the row needs, with the search box at its narrowest. It adds up
    /// what `render_title_bar` draws; every part is rounded up to whole pixels.
    fn width(&self, space: &Spacing, words: bool) -> f32 {
        let k = self.scale;
        // A part: its padding and icon, and its word after a gap.
        let part = |pad: f32, gap: f32, icon: f32, word: f32| {
            ((2. * pad + icon) * k + if words { gap + word } else { 0. }).ceil()
        };
        let window_buttons = if self.own_title_bar { WINDOW_BUTTON_W * 3. } else { 0. };
        let mut parts = vec![
            (space.icon_box * k).ceil(),
            // The switch: its border and padding, and the gaps between its three parts.
            2. * (1. + space.switch.0)
                + 2. * space.switch.1
                + self.switch.iter().map(|w| part(space.switch_part.0, space.switch_part.1, 16., *w)).sum::<f32>(),
            // The two empty parts that push the search box to the middle.
            0.,
            0.,
        ];
        if self.search {
            parts.push((space.search * k).ceil());
        }
        // A pill has a border, and always its number.
        parts.extend(
            self.pills
                .iter()
                .map(|(word, count)| 2. + space.pill.1 + count + part(space.pill.0, space.pill.1, 14., *word)),
        );
        parts.extend(self.buttons.iter().map(|w| part(space.button.0, space.button.1, 16., *w)));
        let gaps = (parts.len() - 1) as f32 * (space.gap * k).ceil();
        parts.iter().sum::<f32>() + gaps + ((window_buttons + space.end) * k).ceil()
    }

    /// Which of `SPACINGS` to draw in a window `room` wide, and whether with words. The
    /// words stay as long as they fit with any spacing from `roomy` on. After that, the
    /// icons get the widest spacing that has room for them.
    fn shape(&self, room: f32, roomy: usize) -> (usize, bool) {
        let fits = |level: &usize, words| self.width(&SPACINGS[*level], words) <= room;
        match (roomy..SPACINGS.len()).find(|level| fits(level, true)) {
            Some(level) => (level, true),
            None => ((0..SPACINGS.len()).find(|level| fits(level, false)).unwrap_or(SPACINGS.len() - 1), false),
        }
    }
}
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
        let label = self.label;
        div()
            .debug_selector(move || format!("bar-tip-{label}"))
            .child(tip_box(label, self.key, self.font.clone()).debug_selector(|| "bar-tip".into()))
    }
}

/// Show `label` (and `key`, if it has one) while the mouse rests on `part`.
fn tipped(
    part: gpui::Stateful<gpui::Div>,
    label: &'static str,
    key: &'static str,
    font: SharedString,
) -> gpui::Stateful<gpui::Div> {
    part.tooltip(move |_, cx| {
        let font = font.clone();
        cx.new(|_| BarTip { label, key, font }).into()
    })
}

/// The word of a part of the row, named after it for the tests.
fn word(id: &'static str, label: &'static str) -> gpui::Div {
    div().debug_selector(move || format!("{id}-words")).child(label)
}

/// A top-row button with an icon and, with `words`, its word. Its name and key show on
/// hover.
fn bar_button(
    id: &'static str,
    picture: Icon,
    label: &'static str,
    key: &'static str,
    words: bool,
    font: SharedString,
) -> gpui::Stateful<gpui::Div> {
    let button = div()
        .id(id)
        .debug_selector(move || id.to_string())
        // Named here, so a screen reader has the word when only the icon shows.
        .role(gpui::Role::Button)
        .aria_label(label)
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
        .when(words, |d| d.child(word(id, label)));
    tipped(button, label, key, font)
}

/// A part of the row with `space.0` left and right of it and `space.1` inside.
fn snug<E: Styled>(part: E, space: (f32, f32)) -> E {
    part.px(scaled(space.0)).gap(px(space.1))
}

/// A rounded orange pill with a count, for what waits: drafts, outbox, snoozed. Without
/// `words` it is the icon and the count, and the word shows on hover.
pub(super) fn bar_pill(
    id: &'static str,
    picture: Icon,
    label: &'static str,
    count: usize,
    open: bool,
    words: bool,
    font: SharedString,
) -> gpui::Stateful<gpui::Div> {
    let pill = div()
        .id(id)
        .debug_selector(move || id.to_string())
        .role(gpui::Role::Button)
        .aria_label(format!("{label}, {count}"))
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
        .when(words, |d| d.child(word(id, label)))
        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(Theme::accent()).child(count.to_string()));
    if words { pill } else { tipped(pill, label, "", font) }
}

/// The parts of the Mail / Calendar / Contacts switch: id, icon, word, key and screen.
const SWITCH: [(&str, Icon, &str, &str, Screen); 3] = [
    ("screen-mail", Icon::Envelope, "Mail", "Ctrl 1", Screen::Mail),
    ("screen-calendar", Icon::Calendar, "Calendar", "Ctrl 2", Screen::Calendar),
    ("screen-contacts", Icon::Person, "Contacts", "Ctrl 3", Screen::Contacts),
];

/// One part of the switch. The chosen one is filled orange.
fn switch_part(
    id: &'static str,
    picture: Icon,
    label: &'static str,
    chosen: bool,
    words: bool,
) -> gpui::Stateful<gpui::Div> {
    let color = if chosen { Theme::accent() } else { Theme::text() };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        // A tab, because a screen reader says "selected" for a tab, not for a button.
        .role(gpui::Role::Tab)
        .aria_label(label)
        .aria_selected(chosen)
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
        .when(words, |d| d.child(word(id, label)))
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
    /// Which of `SPACINGS` the row uses this frame, and whether it shows its words. It
    /// is worked out from the words themselves before anything is drawn, so the first
    /// frame after a resize or a new button is right.
    fn bar_shape(&self, activity: &'static str, window: &Window) -> (usize, bool) {
        let font = self.font_family();
        // The row is in small text (`text_sm`).
        let size = window.rem_size() * 0.875;
        let measure = |text: SharedString, weight: FontWeight| {
            let run = TextRun {
                len: text.len(),
                font: gpui::Font { weight, ..gpui::font(font.clone()) },
                color: Theme::text(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            f32::from(window.text_system().shape_line(text, size, &[run], None).width).ceil()
        };
        let plain = |label: &'static str| measure(label.into(), FontWeight::NORMAL);
        let counts = [("Snoozed", self.snoozed.len()), ("Drafts", self.drafts.len()), ("Outbox", self.outbox.len())];
        let new_mail = (self.screen != Screen::Mail).then_some("New mail");
        let contents = Contents {
            // The chosen part is in bold.
            switch: SWITCH.map(|(_, _, label, _, screen)| {
                let weight = if self.screen == screen { FontWeight::SEMIBOLD } else { FontWeight::NORMAL };
                measure(label.into(), weight)
            }),
            pills: counts
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(label, count)| (plain(label), measure(count.to_string().into(), FontWeight::SEMIBOLD)))
                .collect(),
            buttons: new_mail.into_iter().chain(["Sync", "Settings", activity]).map(plain).collect(),
            search: self.screen == Screen::Mail,
            own_title_bar: self.own_title_bar,
            scale: self.text_scale(),
        };
        let extra = contents.pills.len() + usize::from(new_mail.is_some());
        let room = f32::from(window.viewport_size().width);
        let roomy = roomy_spacing(room / contents.scale, extra, self.layout.show_activity, self.own_title_bar);
        contents.shape(room, roomy)
    }

    pub(super) fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = self.font_family();
        let own = self.own_title_bar;
        let activity = if self.layout.show_activity { "Hide activity" } else { "Activity" };
        let (level, words) = self.bar_shape(activity, window);
        let space = &SPACINGS[level];
        let button = |b| snug(b, space.button);
        let pill = |b| snug(b, space.pill);
        let switch = div()
            .flex()
            .flex_none()
            .gap(px(space.switch.1))
            .p(px(space.switch.0))
            .rounded(px(9.))
            .border_1()
            .border_color(Theme::border())
            .bg(Theme::bg())
            .children(SWITCH.map(|(id, picture, label, key, screen)| {
                let part = switch_part(id, picture, label, self.screen == screen, words);
                let part = snug(part, space.switch_part)
                    .on_click(cx.listener(move |this, _, _, cx| this.show_screen(screen, cx)));
                if words { part } else { tipped(part, label, key, font.clone()) }
            }));
        let search = div()
            .id("search")
            .debug_selector(|| "search".into())
            .key_context("SearchBox")
            .occlude()
            .relative()
            // In a narrow window the box gets narrower, and nothing else in the row does.
            .w(scaled(SEARCH_W))
            .flex_shrink(1.)
            .min_w(scaled(space.search))
            .on_action(cx.listener(Self::clear_search))
            .on_action(cx.listener(Self::search_to_list))
            .on_action(cx.listener(Self::suggest_up))
            .on_action(cx.listener(Self::suggest_down))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| this.open_search_panel(cx)))
            .child(self.render_search_field(window, cx))
            .when(self.search_panel_shown(), |d| {
                d.child(div().absolute().left_0().top_full().child(gpui::deferred(
                    gpui::anchored().snap_to_window_with_margin(px(8.)).child(self.render_search_panel(cx)),
                )))
            })
            .when(self.suggestions_shown(), |d| {
                d.child(div().absolute().left_0().top_full().child(gpui::deferred(
                    gpui::anchored().snap_to_window_with_margin(px(8.)).child(self.render_suggestions(cx)),
                )))
            });
        div()
            .id("title-bar")
            .debug_selector(|| "title-bar".into())
            .when(own, |d| d.window_control_area(WindowControlArea::Drag))
            .flex()
            .flex_none()
            .items_center()
            .gap(scaled(space.gap))
            .h(scaled(TITLE_BAR_H))
            // On Windows the window buttons lie over the right end, drawn on top of everything.
            .pr(scaled(if own { WINDOW_BUTTON_W * 3. } else { 0. } + space.end))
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
                    .w(scaled(space.icon_box))
                    .h(scaled(TITLE_BAR_H))
                    .child(gpui::img(app_icon()).debug_selector(|| "app-icon".into()).size(scaled(26.)).flex_none()),
            )
            .child(switch)
            .child(div().flex_1())
            .when(self.screen == Screen::Mail, |d| d.child(search))
            .child(div().flex_1())
            // On the mail screen the orange New mail button of the folder list does this.
            .when(self.screen != Screen::Mail, |d| {
                d.child(
                    button(bar_button("new-message", Icon::Plus, "New mail", "Ctrl N", words, font.clone()))
                        .on_click(cx.listener(|this, _, _, cx| this.start_compose(ComposeKind::New, cx))),
                )
            })
            .children(self.snoozed_button(words, cx).map(pill))
            .when(!self.drafts.is_empty(), |d| {
                d.child(
                    pill(bar_pill(
                        "drafts-button",
                        Icon::Drafts,
                        "Drafts",
                        self.drafts.len(),
                        self.show_drafts,
                        words,
                        font.clone(),
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_drafts(cx))),
                )
            })
            .when(!self.outbox.is_empty(), |d| {
                let stuck = self.outbox.iter().any(crate::problems::needs_attention);
                let picture = if stuck { Icon::Warning } else { Icon::Sent };
                d.child(
                    pill(bar_pill(
                        "outbox-button",
                        picture,
                        "Outbox",
                        self.outbox.len(),
                        self.show_outbox,
                        words,
                        font.clone(),
                    ))
                    // Mail that will not go out by itself turns the button red.
                    .when(stuck, |d| d.bg(Theme::scam_bg()).border_color(Theme::error()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_outbox(cx))),
                )
            })
            .child(
                button(bar_button("sync", Icon::Sync, "Sync", "F5", words, font.clone()))
                    .on_click(cx.listener(|this, _, w, cx| this.sync_all(&SyncAll, w, cx))),
            )
            .child(
                button(bar_button("settings-button", Icon::Gear, "Settings", "Ctrl ,", words, font.clone()))
                    .on_click(cx.listener(|this, _, _, cx| this.show_settings(cx))),
            )
            .child(
                button(bar_button("activity", Icon::Activity, activity, "Ctrl `", words, font))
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
