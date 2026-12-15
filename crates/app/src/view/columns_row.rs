//! The row of column names above the mail list: From, Subject, Date and the ones the
//! user switched on. A column that holds one mark (flag, paperclip, read dot, Junk) has
//! a picture for a name. The button at its left (or a right-click on the row) chooses
//! the columns; the edge of a name column can be dragged to make it wider or narrower.
//! A click on a name sorts the list on that column, a second click turns the order around.

use gpui::{Context, MouseButton, SharedString, Window, div, px};

use super::actions::tip_box;
use super::*;
use crate::columns::{GAP, LEAD};

/// The tip of the button that chooses the columns, or of a column that has a picture
/// for a name. It lies on the mail list, never on the mail, so the window's own
/// tooltip can show it.
struct Tip {
    says: &'static str,
    name: &'static str,
    font: SharedString,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let name = self.name;
        tip_box(self.says, "", self.font.clone()).debug_selector(move || name.into())
    }
}

/// The name in tests of what shows that the list is sorted on a column.
fn sorted_name(up: bool) -> &'static str {
    if up { "column-sorted-up" } else { "column-sorted-down" }
}

/// The picture that stands for the name of a mark column. It lights up when the list
/// is sorted on the column (`sorted`: is the order A to Z, unset first?).
fn mark_name(column: Column, sorted: Option<bool>) -> gpui::AnyElement {
    let color = if sorted.is_some() { Theme::accent() } else { Theme::muted() };
    let picture = match column {
        Column::Flag => icon(Icon::Flag, 11., color).into_any_element(),
        Column::Files => icon(Icon::Clip, 11., color).into_any_element(),
        Column::Junk => icon(Icon::Spam, 11., color).into_any_element(),
        _ => div().size(px(6.)).rounded_full().bg(color).into_any_element(),
    };
    match sorted {
        Some(up) => div().debug_selector(move || sorted_name(up).into()).child(picture).into_any_element(),
        None => picture,
    }
}

impl MailView {
    pub(super) fn toggle_column(&mut self, column: Column) {
        self.layout.columns.toggle(column);
        self.layout_dirty = true;
        tracing::info!(column = column.name(), shown = self.layout.columns.shows(column), "mail list column switched");
    }

    pub(super) fn default_columns(&mut self) {
        self.layout.columns = columns::ListColumns::default();
        self.layout_dirty = true;
        tracing::info!("mail list columns back to the default");
    }

    /// Where a column starts, in window pixels.
    fn column_left(&self, column: Column) -> f32 {
        let lead = (columns::ROW_PAD + LEAD) * self.text_scale();
        self.fitted.0 + HANDLE + lead + self.list_fit.left_of(column)
    }

    /// The right edge of a name column is dragged to window x position `x`. In a list
    /// too narrow for the chosen widths the names are drawn narrower than chosen: a drag
    /// there would save the narrow width for good, so it does nothing. A drag never
    /// makes a column wider than the list has room for, so it cannot bring that about.
    pub(super) fn drag_column(&mut self, column: Column, x: f32) {
        let scale = self.text_scale();
        let columns = &self.layout.columns;
        if columns.names_are_shrunk(&self.list_fit, scale) {
            return;
        }
        // The edge that is held sits in the middle of the gap after the column.
        let asked = (x - GAP / 2. - self.column_left(column)) / scale;
        let widest = columns.widest(column, &self.list_fit, self.fitted.1, scale);
        self.layout.columns.set_width(column, asked.min(widest));
    }

    pub(super) fn render_columns_row(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let fit = self.list_fit;
        let font = self.font_family();
        let mut row = div()
            .id("list-columns")
            .debug_selector(|| "list-columns".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .h(scaled(24.))
            .px_3()
            .border_b_1()
            .border_color(Theme::row_border())
            .text_xs()
            .text_color(Theme::muted())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    this.open_menu(ev.position, MenuAbout::Columns, cx)
                }),
            )
            .child(
                div()
                    .id("choose-columns")
                    .debug_selector(|| "choose-columns".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(scaled(LEAD))
                    .rounded(px(3.))
                    .cursor_pointer()
                    .hover(|s| s.bg(Theme::hover()))
                    .child(icon(Icon::Columns, 12., Theme::muted()))
                    .tooltip({
                        let font = font.clone();
                        move |_, cx| {
                            let font = font.clone();
                            cx.new(|_| Tip { says: "Choose columns", name: "columns-tip", font }).into()
                        }
                    })
                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                        this.open_menu(ev.position(), MenuAbout::Columns, cx)
                    })),
            );
        // A click on a name sorts the folder on that column; a second click turns the
        // order around. Search results and "All inboxes" always come newest first.
        let plain = self.state.search.is_some() || self.state.all_inboxes;
        let order = (!plain).then(|| self.state.list_order());
        for column in columns::ALL {
            let width = fit.width(column);
            if width.is_none() && column != Column::Subject {
                continue;
            }
            let name = column.name();
            let sort = column.sorts_by().filter(|_| order.is_some());
            let sorted = order.filter(|o| Some(o.by) == column.sorts_by()).map(|o| o.ascending);
            // The arrow is its own piece: a name cut with "…" keeps it.
            let title = div()
                .flex()
                .gap_1()
                .min_w_0()
                .when(sorted.is_some(), |d| d.text_color(Theme::bright()))
                .child(div().truncate().child(column.title()))
                .when_some(sorted, |d, up| {
                    d.child(div().debug_selector(move || sorted_name(up).into()).flex_none().child(if up {
                        "↑"
                    } else {
                        "↓"
                    }))
                });
            let place = div()
                .id(("column", column as usize))
                .debug_selector(move || format!("column-{name}"))
                .map(|d| match width {
                    Some(width) => d.flex_none().w(px(width)),
                    None => d.flex_1().min_w_0(),
                })
                .when_some(sort, |d, by| {
                    // A name lights up under the mouse; a picture gets a ground.
                    let mark = column.is_mark();
                    d.cursor_pointer()
                        .hover(move |s| if mark { s.bg(Theme::hover()) } else { s.text_color(Theme::bright()) })
                        .on_click(cx.listener(move |this, _, _, cx| this.sort_list(by, cx)))
                });
            row = row.child(if column.is_name() {
                place
                    .relative()
                    .child(title)
                    // The edge to drag sits in the gap after the column.
                    .child(
                        div()
                            .id(("column-edge", column as usize))
                            .debug_selector(move || format!("column-edge-{name}"))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(px(-GAP + 1.))
                            .w(px(GAP - 2.))
                            .flex()
                            .justify_center()
                            .cursor_col_resize()
                            .hover(|s| s.bg(Theme::selected()))
                            .child(div().w(px(1.)).h_full().bg(Theme::border()))
                            .on_drag(ResizeHandle::Column(column), |_, _, _, cx| cx.new(|_| DragGhost)),
                    )
            } else if column.is_mark() {
                let font = font.clone();
                place
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(scaled(18.))
                    .rounded(px(3.))
                    .child(mark_name(column, sorted))
                    .tooltip(move |_, cx| {
                        let font = font.clone();
                        cx.new(|_| Tip { says: column.title(), name: "column-tip", font }).into()
                    })
            } else if column == Column::Subject {
                place.child(title)
            } else {
                place.flex().justify_end().child(title)
            });
        }
        row
    }
}
