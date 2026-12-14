//! The row of buttons above a mail: Reply, Forward, Delete and the others.
//!
//! Every button has an icon, the buttons sit together in groups, and the row always
//! stays on one line. When the pane gets narrow the words go first, one group at a
//! time, and in the end the less used buttons move behind "More".

use gpui::{Context, Pixels, Point, SharedString, TextRun, Window, div, px};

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
    Archive,
    Spam,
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
    fn new(act: Act, name: &'static str, icon: Icon, label: &'static str, key: &'static str) -> Self {
        Self { act, name, icon, label, key, lit: false, main: false }
    }

    fn main(mut self) -> Self {
        self.main = true;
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
    let mut width = 0.;
    for (ix, (keeps_words, words)) in groups.iter().enumerate() {
        if ix > 0 {
            width += BETWEEN * scale;
        }
        width += LINE * (words.len() as f32 + 1.);
        for word in words {
            width += (2. * PAD + ICON) * scale;
            if *keeps_words < worded {
                width += GAP * scale + word;
            }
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

/// The small text under the mouse that names a button and its key.
struct Tip {
    pub(super) label: &'static str,
    key: &'static str,
    font: SharedString,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(px(4.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .text_xs()
            .font_family(self.font.clone())
            .text_color(Theme::bright())
            .child(self.label)
            .when(!self.key.is_empty(), |d| {
                d.child(div().font_family(Theme::mono_family()).text_color(Theme::muted()).child(self.key))
            })
    }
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
        file.push(Button::new(Act::Move, "move", Icon::MoveTo, "Move to…", "M"));
        file.push(Button::new(Act::Delete, "delete", Icon::Trash, "Delete", "Del").main());
        groups.push(Group { keeps_words: 1, buttons: file });
        groups
    }

    /// Once per frame, before drawing: see how much of the row fits in the reading pane.
    pub(super) fn fit_actions(&mut self, window: &mut Window) {
        let window_w = f32::from(window.viewport_size().width);
        let pane = if self.reader { window_w } else { window_w - self.fitted.0 - self.fitted.1 - 2. * HANDLE };
        let size = window.rem_size() * 0.75;
        let scale = f32::from(window.rem_size()) / 16.;
        let font = gpui::font(self.font_family());
        let groups: Vec<(usize, Vec<f32>)> = self
            .action_groups()
            .iter()
            .map(|group| {
                let words = group
                    .buttons
                    .iter()
                    .map(|b| {
                        let run = TextRun {
                            len: b.label.len(),
                            font: font.clone(),
                            color: Theme::text(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        // One pixel more per word: a width that is rounded up when drawn still fits.
                        f32::from(window.text_system().shape_line(b.label.into(), size, &[run], None).width) + 1.
                    })
                    .collect();
                (group.keeps_words, words)
            })
            .collect();
        self.action_shape = shape_for(&groups, pane - 2. * PANE_PAD, scale);
    }

    fn run_act(&mut self, act: Act, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        match act {
            Act::Reply => self.start_compose(ComposeKind::Reply, cx),
            Act::ReplyAll => self.start_compose(ComposeKind::ReplyAll, cx),
            Act::Forward => self.start_compose(ComposeKind::Forward, cx),
            Act::ToggleRead => self.toggle_read(&ToggleRead, window, cx),
            Act::ToggleFlag => self.toggle_flag(&ToggleFlag, window, cx),
            Act::CopyText => self.copy_text(&CopyText, window, cx),
            Act::Archive => self.archive_message(&ArchiveMessage, window, cx),
            Act::Spam => self.toggle_spam(cx),
            Act::Move => self.open_move_menu(&OpenMoveMenu, window, cx),
            Act::Delete => self.delete_message(&DeleteMessage, window, cx),
            Act::More => self.open_menu(at, MenuAbout::Messages, cx),
        }
    }

    /// The row of buttons, in the shape that fits (see `fit_actions`).
    pub(super) fn render_actions(&self, id: &'static str, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut groups = self.action_groups();
        let worded = match self.action_shape {
            Shape::Words(worded) => worded,
            Shape::Folded => {
                for group in &mut groups {
                    group.buttons.retain(|b| b.main);
                }
                groups.retain(|group| !group.buttons.is_empty());
                groups.push(Group {
                    keeps_words: 0,
                    buttons: vec![Button::new(Act::More, "more-actions", Icon::More, "More", "")],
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
            .overflow_hidden()
            .text_xs();
        for group in groups {
            let last = group.buttons.len() - 1;
            let mut together = div()
                .flex()
                .flex_none()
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
                        .tooltip(move |_, cx| {
                            let font = font.clone();
                            cx.new(|_| Tip { label: b.label, key: b.key, font }).into()
                        })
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

    #[test]
    fn bigger_text_needs_more_room() {
        let normal = row_width(&groups(), 0, 1.);
        let large = row_width(&groups(), 0, 1.25);
        assert!(large > normal);
        assert_eq!(shape_for(&groups(), normal, 1.25), Shape::Folded);
    }
}
