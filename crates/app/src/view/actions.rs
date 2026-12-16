//! The row of buttons above a mail: Reply, Forward, Delete and the others.
//!
//! Every button has an icon, the buttons sit together in groups, and the row always
//! stays on one line. When the pane gets narrow the words go first, one group at a
//! time, and in the end the less used buttons move behind "More".

use gpui::{Context, Pixels, Point, SharedString, TextRun, Window, div, px};
use std::time::Duration;

use super::*;

/// Sizes in pixels at Normal text size.
const ICON: f32 = 15.;
const PAD: f32 = 8.;
const GAP: f32 = 6.;
const HEIGHT: f32 = 26.;
const BETWEEN: f32 = 8.;
/// The line around a group and between two of its buttons.
const LINE: f32 = 1.;
/// The room left and right of the row in the reading pane.
const PANE_PAD: f32 = 28.;

/// What a button of the row does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Act {
    Reply,
    ReplyAll,
    Forward,
    ToggleRead,
    ToggleFlag,
    CopyText,
    /// Windows reads the open mail aloud, or stops.
    ReadAloud,
    /// A print window for the open mail (only where the web view is).
    Print,
    Archive,
    Spam,
    Snooze,
    Move,
    Delete,
    /// Opens the menu with everything that can be done.
    More,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Button {
    pub(super) act: Act,
    /// The name of the button in tests.
    pub(super) name: &'static str,
    pub(super) icon: Icon,
    pub(super) label: &'static str,
    /// The key that does the same, shown in the tip.
    key: &'static str,
    /// Drawn in the accent colour: the flag of a flagged mail.
    pub(super) lit: bool,
    /// Stays in the row when it is folded.
    main: bool,
}

impl Button {
    pub(super) fn new(act: Act, name: &'static str, icon: Icon, label: &'static str, key: &'static str) -> Self {
        Self { act, name, icon, label, key, lit: false, main: false }
    }

    pub(super) fn main(mut self) -> Self {
        self.main = true;
        self
    }

    pub(super) fn lit(mut self) -> Self {
        self.lit = true;
        self
    }
}

/// Buttons that belong together. `keeps_words` says how long the group shows its
/// words when the row has to shrink: 0 keeps them longest.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Group {
    keeps_words: usize,
    pub(super) buttons: Vec<Button>,
}

/// How much of the row fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Shape {
    /// All buttons. Groups with `keeps_words` below this number show their words.
    Words(usize),
    /// Icons only, and the less used buttons are behind "More".
    #[default]
    Folded,
}

/// The width of a row: per group its `keeps_words` and the width of each button's
/// words. `scale` is the text size compared to Normal.
fn row_width(groups: &[(usize, Vec<f32>)], worded: usize, scale: f32) -> f32 {
    // Every part is counted in whole pixels, rounded up: a row that is drawn a
    // fraction wider than the sum would lose the edge of its last button.
    let mut width = 0.;
    for (ix, (keeps_words, words)) in groups.iter().enumerate() {
        if ix > 0 {
            width += (BETWEEN * scale).ceil();
        }
        width += LINE * (words.len() as f32 + 1.);
        for word in words {
            let mut button = (2. * PAD + ICON) * scale;
            if *keeps_words < worded {
                button += GAP * scale + word;
            }
            width += button.ceil();
        }
    }
    width
}

/// The most that fits in `room` pixels.
pub(super) fn shape_for(groups: &[(usize, Vec<f32>)], room: f32, scale: f32) -> Shape {
    let all_words = groups.iter().map(|(keeps_words, _)| keeps_words + 1).max().unwrap_or(0);
    (0..=all_words)
        .rev()
        .find(|worded| row_width(groups, *worded, scale) <= room)
        .map(Shape::Words)
        .unwrap_or(Shape::Folded)
}

/// Every word a button can show. The row is fitted to the widest, so it keeps its
/// shape when a word changes (Mark read becomes Mark unread when the mail is read).
fn labels(b: &Button) -> &[&'static str] {
    match b.act {
        Act::ToggleRead => &["Mark read", "Mark unread"],
        Act::ToggleFlag => &["Flag", "Unflag"],
        Act::ReadAloud => &["Read aloud", "Stop reading"],
        Act::Spam => &["Spam", "Not spam"],
        _ => std::slice::from_ref(&b.label),
    }
}

/// The row as it is fitted: buttons that come once the mail's text is there (Read
/// aloud, Print) are counted already, so the row keeps its shape when the text loads.
pub(super) fn row_to_fit(mut row: Vec<Group>, read_aloud: bool, print: bool) -> Vec<Group> {
    let Some(mark) = row.iter_mut().find(|g| g.buttons.iter().any(|b| b.act == Act::CopyText)) else {
        return row;
    };
    let has = |mark: &Group, act| mark.buttons.iter().any(|b| b.act == act);
    if read_aloud && !has(mark, Act::ReadAloud) {
        mark.buttons.push(Button::new(Act::ReadAloud, "read-aloud", Icon::Speaker, "Read aloud", ""));
    }
    if print && !has(mark, Act::Print) {
        mark.buttons.push(Button::new(Act::Print, "print", Icon::Printer, "Print", ""));
    }
    row
}

/// The name of the button that opens the menu with everything.
const MORE: &str = "more-actions";

/// How long the mouse rests on a button before its tip shows.
const TIP_AFTER: Duration = Duration::from_millis(500);

/// The small box that names a button and its key.
pub(super) fn tip_box(label: &'static str, key: &'static str, font: SharedString) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(px(4.))
        .border_1()
        .border_color(Theme::input_border())
        .bg(Theme::bar())
        .text_xs()
        .font_family(font)
        .text_color(Theme::bright())
        .whitespace_nowrap()
        .child(label)
        .when(!key.is_empty(), |d| {
            d.child(div().font_family(Theme::mono_family()).text_color(Theme::muted()).child(key))
        })
}

impl MailView {
    /// The groups for one open mail, or for several selected mails.
    pub(super) fn action_groups(&self) -> Vec<Group> {
        let several = self.state.selection_len() > 1;
        if !several && self.state.selected().is_none() {
            return Vec::new();
        }
        let read = self.state.selection_all(|m| m.flags.seen);
        let flagged = self.state.selection_all(|m| m.flags.flagged);
        let mut groups = Vec::new();
        if !several {
            groups.push(Group {
                keeps_words: 0,
                buttons: vec![
                    Button::new(Act::Reply, "reply", Icon::Reply, "Reply", "Ctrl R").main(),
                    Button::new(Act::ReplyAll, "reply-all", Icon::ReplyAll, "Reply all", "").main(),
                    Button::new(Act::Forward, "forward", Icon::Forward, "Forward", "Ctrl F").main(),
                ],
            });
        }
        let mut mark = vec![
            if read {
                Button::new(Act::ToggleRead, "toggle-read", Icon::MailUnread, "Mark unread", "U")
            } else {
                Button::new(Act::ToggleRead, "toggle-read", Icon::MailOpen, "Mark read", "U")
            },
            Button {
                lit: flagged,
                ..Button::new(Act::ToggleFlag, "toggle-flag", Icon::Flag, if flagged { "Unflag" } else { "Flag" }, "F")
            },
        ];
        if !several {
            mark.push(Button::new(Act::CopyText, "copy-text", Icon::Copy, "Copy text", "Ctrl C"));
            mark.extend(self.read_aloud_button());
            mark.extend(self.print_button());
        }
        groups.push(Group { keeps_words: 2, buttons: mark });
        let mut file = Vec::new();
        if self.state.archive_target().is_some() {
            file.push(Button::new(Act::Archive, "archive", Icon::Archive, "Archive", "A"));
        }
        match self.state.spam_action() {
            Some(SpamAction::Spam(_)) => file.push(Button::new(Act::Spam, "spam", Icon::Spam, "Spam", "")),
            Some(SpamAction::NotSpam(_)) => file.push(Button::new(Act::Spam, "spam", Icon::NotSpam, "Not spam", "")),
            None => {}
        }
        file.push(Button::new(Act::Snooze, "snooze", Icon::Clock, "Snooze", "B"));
        file.push(Button::new(Act::Move, "move", Icon::MoveTo, "Move to…", "M"));
        file.push(Button::new(Act::Delete, "delete", Icon::Trash, "Delete", "Del").main());
        groups.push(Group { keeps_words: 1, buttons: file });
        groups
    }

    /// Is the pane with the open mail and its row of buttons on screen?
    pub(super) fn shows_actions(&self) -> bool {
        self.reader
            || (self.screen == Screen::Mail
                && self.compose.is_none()
                && !self.show_drafts
                && !self.show_outbox
                && !self.show_snoozed)
    }

    /// Once per frame, before drawing: build the row and see how much of it fits in
    /// the reading pane.
    pub(super) fn fit_actions(&mut self, window: &mut Window) {
        self.action_row = if self.shows_actions() { self.action_groups() } else { Vec::new() };
        let window_w = f32::from(window.viewport_size().width);
        let pane = if self.reader { window_w } else { window_w - self.fitted.0 - self.fitted.1 - 2. * HANDLE };
        let size = window.rem_size() * 0.75;
        let scale = f32::from(window.rem_size()) / 16.;
        let font = gpui::font(self.font_family());
        let measure = |label: &'static str| {
            let run = TextRun {
                len: label.len(),
                font: font.clone(),
                color: Theme::text(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            // One pixel more per word: a width that is rounded up when drawn still fits.
            f32::from(window.text_system().shape_line(label.into(), size, &[run], None).width) + 1.
        };
        let to_fit = row_to_fit(self.action_row.clone(), self.read_aloud_can_show(), self.web_maker().is_some());
        let groups: Vec<(usize, Vec<f32>)> = to_fit
            .iter()
            .map(|group| {
                let words = group
                    .buttons
                    .iter()
                    .map(|b| labels(b).iter().map(|label| measure(label)).fold(0., f32::max))
                    .collect();
                (group.keeps_words, words)
            })
            .collect();
        let shape = shape_for(&groups, pane - 2. * PANE_PAD, scale);
        if shape != self.action_shape {
            tracing::debug!(?shape, pane, "action row changes shape");
        }
        self.action_shape = shape;
        // A button can go away under the mouse (a key opens the writing window, the row
        // folds): no "mouse left" arrives then, so its tip is taken away here.
        let folded = self.action_shape == Shape::Folded;
        let drawn = |name: &'static str| {
            (folded && name == MORE)
                || self.action_row.iter().flat_map(|g| &g.buttons).any(|b| b.name == name && (b.main || !folded))
        };
        if self.action_hover.is_some_and(|name| !drawn(name)) || self.action_tip.is_some_and(|name| !drawn(name)) {
            self.forget_tip();
        }
    }

    /// The mouse came onto a button or left it. A tip shows after a short rest, above
    /// the button: under it lies the mail, and the web view of an HTML mail is drawn
    /// over everything else there.
    fn hover_action(&mut self, name: &'static str, hovered: bool, cx: &mut Context<Self>) {
        // Going from one button to the next, "on the new one" can arrive before "off the old one".
        if self.action_tip.is_some_and(|shown| shown != name || !hovered) {
            self.action_tip = None;
            cx.notify();
        }
        if hovered {
            self.action_hover = Some(name);
            // A new wait replaces the one before it: leaving and coming back starts again.
            self.action_tip_wait = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(TIP_AFTER).await;
                let _ = this.update(cx, |view, cx| {
                    if view.action_hover == Some(name) && view.action_tip != Some(name) {
                        view.action_tip = Some(name);
                        cx.notify();
                    }
                });
            }));
        } else if self.action_hover == Some(name) {
            self.action_hover = None;
            self.action_tip_wait = None;
        }
    }

    /// No tip, and none on its way.
    fn forget_tip(&mut self) {
        self.action_hover = None;
        self.action_tip = None;
        self.action_tip_wait = None;
    }

    fn run_act(&mut self, act: Act, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        // The tip is in the way of what the click opens; it comes back at the next visit.
        self.forget_tip();
        match act {
            Act::Reply => self.start_compose(ComposeKind::Reply, cx),
            Act::ReplyAll => self.start_compose(ComposeKind::ReplyAll, cx),
            Act::Forward => self.start_compose(ComposeKind::Forward, cx),
            Act::ToggleRead => self.toggle_read(&ToggleRead, window, cx),
            Act::ToggleFlag => self.toggle_flag(&ToggleFlag, window, cx),
            Act::CopyText => self.copy_text(&CopyText, window, cx),
            Act::ReadAloud => self.toggle_read_aloud(cx),
            Act::Print => self.print_open_mail(cx),
            Act::Archive => self.archive_message(&ArchiveMessage, window, cx),
            Act::Spam => self.toggle_spam(cx),
            Act::Snooze => self.open_snooze_menu(&OpenSnoozeMenu, window, cx),
            Act::Move => self.open_move_menu(&OpenMoveMenu, window, cx),
            Act::Delete => self.delete_message(&DeleteMessage, window, cx),
            Act::More => self.open_menu(at, MenuAbout::Messages, cx),
        }
    }

    /// The row of buttons, in the shape that fits (see `fit_actions`).
    pub(super) fn render_actions(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        // `fit_actions` built the row for this frame; without it the row is built here.
        let mut groups = if self.action_row.is_empty() { self.action_groups() } else { self.action_row.clone() };
        let worded = match self.action_shape {
            Shape::Words(worded) => worded,
            Shape::Folded => {
                for group in &mut groups {
                    group.buttons.retain(|b| b.main);
                }
                groups.retain(|group| !group.buttons.is_empty());
                groups.push(Group {
                    keeps_words: 0,
                    buttons: vec![Button::new(Act::More, MORE, Icon::More, "More", "")],
                });
                0
            }
        };
        let font = self.font_family();
        let mut row = div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .gap(scaled(BETWEEN))
            .text_xs()
            // Words and icons are counted to fit. A pane too narrow even for the folded
            // row (a very small window) may wrap, so that no button is out of reach.
            .map(|d| if self.action_shape == Shape::Folded { d.flex_wrap() } else { d.overflow_hidden() });
        for group in groups {
            let last = group.buttons.len() - 1;
            let mut together = div()
                .flex()
                // Only a folded row can be wider than its pane: there a group may break too.
                .map(|d| if self.action_shape == Shape::Folded { d.flex_wrap().min_w_0() } else { d.flex_none() })
                .rounded(px(5.))
                .border(px(LINE))
                .border_color(Theme::border())
                .bg(Theme::bar());
            for (ix, b) in group.buttons.into_iter().enumerate() {
                let words = group.keeps_words < worded;
                let font = font.clone();
                together = together.child(
                    div()
                        .id(b.name)
                        .debug_selector(move || b.name.into())
                        .relative()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(scaled(GAP))
                        .h(scaled(HEIGHT))
                        .px(scaled(PAD))
                        .when(ix > 0, |d| d.border_l(px(LINE)).border_color(Theme::border()))
                        .when(ix == 0, |d| d.rounded_l(px(4.)))
                        .when(ix == last, |d| d.rounded_r(px(4.)))
                        .text_color(Theme::text())
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .when(b.act == Act::Move && self.move_menu, |d| d.bg(Theme::selected()))
                        .when(b.act == Act::Snooze && self.snooze_menu, |d| d.bg(Theme::selected()))
                        .child(icon(b.icon, ICON, if b.lit { Theme::accent() } else { Theme::text() }))
                        .when(words, |d| {
                            d.child(
                                div()
                                    .debug_selector(move || format!("{}-words", b.name))
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .child(b.label),
                            )
                        })
                        .when(self.action_tip == Some(b.name), |d| {
                            d.child(
                                div().absolute().left_0().top(px(-5.)).child(gpui::deferred(
                                    gpui::anchored()
                                        .anchor(gpui::Anchor::BottomLeft)
                                        .snap_to_window_with_margin(px(4.))
                                        .child(tip_box(b.label, b.key, font).debug_selector(|| "action-tip".into())),
                                )),
                            )
                        })
                        .on_hover(
                            cx.listener(move |this, hovered: &bool, _, cx| this.hover_action(b.name, *hovered, cx)),
                        )
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                            this.run_act(b.act, ev.position(), window, cx)
                        })),
                );
            }
            row = row.child(together);
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three groups of two buttons, every word 40 wide.
    fn groups() -> Vec<(usize, Vec<f32>)> {
        vec![(0, vec![40., 40.]), (2, vec![40., 40.]), (1, vec![40., 40.])]
    }

    #[test]
    fn the_words_go_group_by_group_and_then_the_row_folds() {
        let icons_only = row_width(&groups(), 0, 1.);
        assert_eq!(icons_only, 6. * 31. + 3. * 3. + 2. * 8.);
        let one_group_of_words = 2. * (GAP + 40.);
        assert_eq!(row_width(&groups(), 3, 1.), icons_only + 3. * one_group_of_words);

        assert_eq!(shape_for(&groups(), 2000., 1.), Shape::Words(3));
        assert_eq!(shape_for(&groups(), icons_only + 3. * one_group_of_words, 1.), Shape::Words(3), "it just fits");
        assert_eq!(shape_for(&groups(), icons_only + 3. * one_group_of_words - 1., 1.), Shape::Words(2));
        assert_eq!(shape_for(&groups(), icons_only + one_group_of_words, 1.), Shape::Words(1));
        assert_eq!(shape_for(&groups(), icons_only, 1.), Shape::Words(0));
        assert_eq!(shape_for(&groups(), icons_only - 1., 1.), Shape::Folded);
    }

    fn mark_group() -> Vec<Group> {
        vec![Group {
            keeps_words: 2,
            buttons: vec![
                Button::new(Act::ToggleRead, "toggle-read", Icon::MailOpen, "Mark read", "U"),
                Button::new(Act::CopyText, "copy-text", Icon::Copy, "Copy text", "Ctrl C"),
            ],
        }]
    }

    fn acts(row: &[Group]) -> Vec<Act> {
        row.iter().flat_map(|g| g.buttons.iter().map(|b| b.act)).collect()
    }

    /// Jeroen: the buttons showed their words, then went to icons only. Read aloud and
    /// Print came once the mail's text loaded and made the row wider.
    #[test]
    fn buttons_that_come_with_the_text_are_counted_before_it_loads() {
        let row = row_to_fit(mark_group(), true, true);
        assert_eq!(acts(&row), [Act::ToggleRead, Act::CopyText, Act::ReadAloud, Act::Print]);
        assert_eq!(row_to_fit(row.clone(), true, true), row, "not counted twice once they are there");
        assert_eq!(acts(&row_to_fit(mark_group(), false, false)), [Act::ToggleRead, Act::CopyText]);
        let several = vec![Group { keeps_words: 2, buttons: vec![mark_group()[0].buttons[0]] }];
        assert_eq!(row_to_fit(several.clone(), true, true), several, "several mails: no Read aloud, no Print");
    }

    #[test]
    fn a_button_is_counted_with_its_widest_word() {
        let read = Button::new(Act::ToggleRead, "toggle-read", Icon::MailOpen, "Mark read", "U");
        assert_eq!(labels(&read), ["Mark read", "Mark unread"]);
        let reply = Button::new(Act::Reply, "reply", Icon::Reply, "Reply", "Ctrl R");
        assert_eq!(labels(&reply), ["Reply"]);
    }

    #[test]
    fn bigger_text_needs_more_room() {
        let normal = row_width(&groups(), 0, 1.);
        let large = row_width(&groups(), 0, 1.25);
        assert!(large > normal);
        assert_eq!(shape_for(&groups(), normal, 1.25), Shape::Folded);
    }
}
