//! One row of the mail list: the dot or arrow, then the columns the user chose
//! (From, To, Subject, Size, Date) at the widths the list has room for.

use super::*;

/// How much further right an older mail of an open conversation starts. Its first
/// name column is that much narrower (see `Fit::stepped`), so the columns after it
/// stay in line with the other rows and with their names above the list.
pub(super) const MEMBER_STEP: f32 = 22.;

pub(super) fn message_row(
    m: &MessageSummary,
    ix: usize,
    selected: bool,
    folder: Option<String>,
    thread: ThreadRow,
    arrow: Option<gpui::AnyElement>,
    columns: columns::Fit,
) -> gpui::Stateful<gpui::Div> {
    // A closed conversation speaks for all its mail: unread, flag and paperclip of any of them.
    let (unread, flagged, files, count) = match thread {
        ThreadRow::Lead { count, unread, flagged, files, .. } => (unread > 0, flagged, files, Some(count)),
        _ => (!m.flags.seen, m.flags.flagged, m.has_attachments, None),
    };
    let bytes = match thread {
        ThreadRow::Lead { size, .. } => size,
        _ => m.size as usize,
    };
    let member = thread == ThreadRow::Member;
    let fg = if unread || selected { Theme::bright() } else { Theme::text_read() };
    let from = m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default();
    let subject = if m.subject.is_empty() { "(no subject)".to_string() } else { m.subject.clone() };
    let to = m.to.iter().map(|a| a.display().to_string()).collect::<Vec<_>>().join(", ");
    let size = human_size(bytes);
    div()
        .id(ix)
        .debug_selector(move || format!("message-{ix}"))
        .w_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(10.))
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
        .when(!selected, |d| d.hover(|s| s.bg(Theme::hover())))
        // An older mail of an opened conversation sits a step to the right.
        .when(member, |d| d.pl(scaled(columns::ROW_PAD + MEMBER_STEP)))
        // The first column: the arrow of a conversation, or the dot of an unread mail.
        // An unread conversation has its arrow in the accent colour.
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(scaled(16.))
                .text_color(if unread { Theme::accent() } else { Theme::muted() })
                .map(|d| match arrow {
                    Some(arrow) => d.child(arrow),
                    None => d.child(div().size(px(6.)).rounded_full().when(unread, |d| d.bg(Theme::accent()))),
                }),
        )
        .when_some(columns.from, |d, width| {
            d.child(
                div()
                    .debug_selector(move || format!("from-{ix}"))
                    .flex_none()
                    .w(px(width))
                    .truncate()
                    .text_color(fg)
                    .when(unread, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(from),
            )
        })
        .when_some(columns.to, |d, width| {
            d.child(
                div()
                    .debug_selector(move || format!("to-{ix}"))
                    .flex_none()
                    .w(px(width))
                    .truncate()
                    .text_color(fg)
                    .child(to),
            )
        })
        .child(div().flex_1().min_w_0().truncate().text_color(fg).child(subject))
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
            d.child(div().flex_none().max_w(scaled(90.)).truncate().text_xs().text_color(Theme::muted()).child(f))
        })
        .when(files, |d| {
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
        .when(flagged, |d| d.child(div().flex_none().text_xs().text_color(Theme::accent()).child("⚑")))
        .when_some(columns.size, |d, width| {
            d.child(
                div()
                    .debug_selector(move || format!("size-{ix}"))
                    .flex_none()
                    .w(px(width))
                    .flex()
                    .justify_end()
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(size),
            )
        })
        .when_some(columns.date, |d, width| {
            d.child(
                div()
                    .debug_selector(move || format!("date-{ix}"))
                    .flex_none()
                    .w(px(width))
                    .flex()
                    .justify_end()
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(format_date(m.date)),
            )
        })
}
