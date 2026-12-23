//! One row of the mail list: the dot or arrow, then the columns the user chose (flag,
//! paperclip, From, To, Correspondents, Subject, read dot, Junk, Size, Date) at the
//! widths the list has room for. A click on the flag, the read dot or the Junk mark
//! is for that row alone: the selection stays as it is.

use super::*;
use crate::click::once;

/// How much further right an older mail of an open conversation starts. Its first
/// name column is that much narrower (see `Fit::stepped`), so the columns after it
/// stay in line with the other rows and with their names above the list.
pub(super) const MEMBER_STEP: f32 = 22.;

pub(super) use rustle_protocol::headers::one_line;

/// The subject as a row, a dragged mail or the line above an open mail shows it.
pub(super) fn shown_subject(subject: &str) -> String {
    let subject = one_line(subject);
    if subject.is_empty() { "(no subject)".to_string() } else { subject }
}

/// Who a mail is with: the sender, or for mail that goes out the people it is to.
fn correspondents(m: &MessageSummary, outgoing: bool) -> String {
    let names = |list: &[rustle_domain::Address]| list.iter().map(|a| a.display().to_string()).collect::<Vec<_>>();
    one_line(&if outgoing { names(&m.to).join(", ") } else { names(m.from.as_slice()).join(", ") })
}

/// A mark that is not set: there to click, but out of the way.
fn faint() -> gpui::Hsla {
    Theme::muted().opacity(0.45)
}

impl MailView {
    /// A click on the flag, the read dot or the Junk mark of a row. Like a click on the
    /// row it brings the keyboard to the list, but it selects nothing.
    fn click_mark(&mut self, column: Column, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let shown = |v: &Self| (v.state.selected().map(|m| m.id), v.state.selection_len());
        let before = shown(self);
        let cmds = match column {
            Column::Flag => self.state.toggle_flag_at(ix),
            Column::Read => self.state.toggle_read_at(ix),
            Column::Junk => self.state.toggle_spam_at(ix),
            _ => return,
        };
        self.send_all(cmds);
        if shown(self) != before {
            // The open mail went to Junk, or one of several selected rows did and one is
            // left: show the mail that is selected now. The list is not scrolled: the
            // click was on a row that is in sight.
            self.move_menu = false;
            self.after_selection(None, cx);
        }
        cx.notify();
    }
}

/// The place of a mark that can be clicked.
fn mark_cell(column: Column, ix: usize, width: f32, cx: &mut Context<MailView>) -> gpui::Stateful<gpui::Div> {
    let name = column.name();
    div()
        .id((name, ix))
        .debug_selector(move || format!("{name}-{ix}"))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .w(px(width))
        .h(scaled(20.))
        .rounded(px(3.))
        .hover(|s| s.bg(Theme::hover()))
        .on_click(once(cx.listener(move |this, _, window, cx| {
            // Not a click on the row: it does not select or open the mail.
            cx.stop_propagation();
            this.click_mark(column, ix, window, cx);
        })))
}

impl MailView {
    /// In All inboxes each mail has a soft fill in the colour of its account.
    pub(super) fn row_fill(&self, m: &MessageSummary) -> Option<Hsla> {
        let folder = self.state.all_inboxes.then(|| self.state.folder(m.folder_id)).flatten()?;
        Some(Theme::account_row(self.account_colour(folder.account_id)))
    }
}

#[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
pub(super) fn message_row(view: &MailView, ix: usize, cx: &mut Context<MailView>) -> gpui::Stateful<gpui::Div> {
    let state = &view.state;
    let m = &state.messages[ix];
    let selected = state.is_selected(ix);
    let thread = state.thread_row(ix);
    // A closed conversation speaks for all its mail: unread, flag and paperclip of any of them.
    let (unread, flagged, files, count) = match thread {
        ThreadRow::Lead { count, unread, flagged, files, .. } => (unread > 0, flagged, files, Some(count)),
        _ => (!m.flags.seen, m.flags.flagged, m.has_attachments, None),
    };
    let bytes = match thread {
        ThreadRow::Lead { size, .. } => size,
        _ => m.size as usize,
    };
    // An older mail of an opened conversation sits a step to the right. With a mark
    // column in front, the marks stay in line and only the first text steps in.
    let member = thread == ThreadRow::Member;
    let step = MEMBER_STEP * view.text_scale();
    let marks_first = view.list_fit.flag.is_some() || view.list_fit.files.is_some();
    let columns = if member && !marks_first { view.list_fit.stepped(step) } else { view.list_fit };
    let mut indent = if member && marks_first { step } else { 0. };

    let fg = if unread || selected { Theme::bright() } else { Theme::text_read() };
    let (from, to) = (correspondents(m, false), correspondents(m, true));
    let who = correspondents(m, state.is_outgoing(m));
    let subject = shown_subject(&m.subject);
    // Search results and sent answers in a conversation say where they live. On top of
    // All inboxes every Inbox has the same name: there the account tells them apart.
    let account = state.all_inboxes.then(|| state.labels.get(&m.folder_id)).flatten();
    let (folder, tint) = if state.search.is_some() || state.lives_elsewhere(m) {
        let place = state.folder(m.folder_id).map(|f| match account {
            Some(account) if f.role == Some(FolderRole::Inbox) => format!("{} · {account}", f.display_name()),
            _ => f.display_name(),
        });
        (place, None)
    } else {
        // In All inboxes the account name has the colour of its envelope in the folder list.
        let tint = account.and_then(|_| state.folder(m.folder_id)).map(|f| view.account_tint(f.account_id));
        (account.cloned(), tint)
    };
    let fill = view.row_fill(m);
    let arrow = matches!(thread, ThreadRow::Lead { .. }).then(|| {
        let open = matches!(thread, ThreadRow::Lead { open: true, .. });
        div()
            .id(("thread-arrow", ix))
            .debug_selector(move || format!("thread-arrow-{ix}"))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size_full()
            .rounded(px(3.))
            .text_xs()
            .hover(|s| s.bg(Theme::hover()).text_color(Theme::bright()))
            .child(if open { "▾" } else { "▸" })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_thread(ix, cx);
            }))
    });

    let mut row = div()
        .id(ix)
        .debug_selector(move || format!("message-{ix}"))
        .w_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(columns::GAP))
        .h(scaled(32.))
        .px_3()
        .text_sm()
        .border_b_1()
        .border_color(Theme::row_border())
        .cursor_pointer()
        .relative()
        .when(selected, |d| {
            d.bg(Theme::selected()).child(div().absolute().left_0().top_0().bottom_0().w(px(2.)).bg(Theme::accent()))
        })
        .when(!selected, |d| d.when_some(fill, |d, c| d.bg(c)).hover(|s| s.bg(Theme::hover())))
        .when(member && !marks_first, |d| d.pl(scaled(columns::ROW_PAD + MEMBER_STEP)))
        // The first place: the arrow of a conversation, or the dot of an unread mail.
        // An unread conversation has its arrow in the accent colour.
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(scaled(columns::LEAD))
                .text_color(if unread { Theme::accent() } else { Theme::muted() })
                .map(|d| match arrow {
                    Some(arrow) => d.child(arrow),
                    None => d.child(div().size(px(6.)).rounded_full().when(unread, |d| d.bg(Theme::accent()))),
                }),
        );
    if let Some(width) = columns.flag {
        let color = if flagged { Theme::accent() } else { faint() };
        row = row.child(mark_cell(Column::Flag, ix, width, cx).child(icon(Icon::Flag, 12., color)));
    }
    if let Some(width) = columns.files {
        row = row.child(div().flex().flex_none().items_center().justify_center().w(px(width)).when(files, |d| {
            d.debug_selector(move || format!("files-{ix}")).child(icon(Icon::Clip, 12., Theme::muted()))
        }));
    }
    for (column, text, bold) in [(Column::From, from, unread), (Column::To, to, false), (Column::Who, who, unread)] {
        let Some(width) = columns.width(column) else { continue };
        let name = column.name();
        row = row.child(
            div()
                .debug_selector(move || format!("{name}-{ix}"))
                .flex_none()
                .w(px(width))
                .pl(px(std::mem::take(&mut indent)))
                .truncate()
                .text_color(fg)
                .when(bold, |d| d.font_weight(FontWeight::SEMIBOLD))
                .child(text),
        );
    }
    row = row
        .child(
            div()
                .debug_selector(move || format!("subject-{ix}"))
                .flex_1()
                .min_w_0()
                .pl(px(indent))
                .truncate()
                .text_color(fg)
                .child(subject),
        )
        .when_some(count, |d, count| {
            d.child(
                div()
                    .debug_selector(move || format!("thread-count-{ix}"))
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(3.))
                    .bg(Theme::hover())
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::text())
                    .child(count.to_string()),
            )
        })
        .when_some(folder, |d, f| {
            d.child(
                div()
                    .debug_selector(move || format!("place-{ix}"))
                    .flex_none()
                    .max_w(scaled(90.))
                    .truncate()
                    .text_xs()
                    .text_color(Theme::muted())
                    // The account's name sits on a label in its colour.
                    .when_some(tint, |d, c| {
                        d.px(px(7.)).rounded_full().bg(c).text_color(Theme::bg()).font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(f),
            )
        })
        // Without their own column the paperclip and the flag follow the subject.
        .when(files && columns.files.is_none(), |d| {
            d.child(
                div()
                    .debug_selector(move || format!("clip-{ix}"))
                    .flex_none()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("📎"),
            )
        })
        .children(tags::tag_dots(m.flags, ix))
        .when(flagged && columns.flag.is_none(), |d| {
            d.child(div().flex_none().text_xs().text_color(Theme::accent()).child("⚑"))
        });
    if let Some(width) = columns.read {
        let dot = div().size(px(7.)).rounded_full();
        let dot = if unread { dot.bg(Theme::accent()) } else { dot.border_1().border_color(faint()) };
        row = row.child(mark_cell(Column::Read, ix, width, cx).child(dot));
    }
    if let Some(width) = columns.junk {
        // No Junk folder in this account: the place stays empty and takes no click.
        row = row.child(match state.spam_action_at(ix) {
            Some(action) => {
                let color = if matches!(action, SpamAction::NotSpam(_)) { Theme::warn() } else { faint() };
                mark_cell(Column::Junk, ix, width, cx).child(icon(Icon::Spam, 12., color)).into_any_element()
            }
            None => div().flex_none().w(px(width)).into_any_element(),
        });
    }
    for (column, text) in [(Column::Size, human_size(bytes)), (Column::Date, format_date(m.date))] {
        let Some(width) = columns.width(column) else { continue };
        let name = column.name();
        row = row.child(
            div()
                .debug_selector(move || format!("{name}-{ix}"))
                .flex_none()
                .w(px(width))
                .flex()
                .justify_end()
                .font_family(Theme::mono_family())
                .text_xs()
                .text_color(Theme::muted())
                .child(text),
        );
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustle_domain::Address;

    #[test]
    fn a_shown_subject_is_one_line_and_never_empty() {
        assert_eq!(shown_subject("Plain subject"), "Plain subject");
        assert_eq!(shown_subject("Plans\nfor\tSaturday"), "Plans for Saturday");
        assert_eq!(shown_subject("\u{2028}Hello\r\n"), "Hello", "no stray space in front");
        for nothing in ["", "  ", "\u{2028}", "\t\r\n", "\u{202e}"] {
            assert_eq!(shown_subject(nothing), "(no subject)", "{nothing:?}");
        }
    }

    #[test]
    fn correspondents_are_the_sender_or_for_sent_mail_the_people_it_is_to() {
        let person = |name: &str, email: &str| Address { name: Some(name.into()), email: email.into() };
        let m = MessageSummary {
            id: rustle_domain::MessageId(1),
            folder_id: rustle_domain::FolderId(1),
            uid: 1,
            subject: "Plans".into(),
            from: Some(person("Anna", "anna@example.be")),
            to: vec![person("Bert\nBaker", "bert@example.be"), Address { name: None, email: "c@example.be".into() }],
            date: 1_797_000_000,
            flags: Default::default(),
            size: 1,
            message_id_header: None,
            has_attachments: false,
            thread: 0,
        };
        assert_eq!(correspondents(&m, false), "Anna");
        assert_eq!(correspondents(&m, true), "Bert Baker, c@example.be", "on one line");
        let nobody = MessageSummary { from: None, to: Vec::new(), ..m };
        assert_eq!((correspondents(&nobody, false), correspondents(&nobody, true)), (String::new(), String::new()));
    }
}
