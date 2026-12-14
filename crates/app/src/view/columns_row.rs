//! The row of column names above the mail list: From, Subject, Date and the ones the
//! user switched on. The button at its left (or a right-click on the row) chooses the
//! columns; the edge of a name column can be dragged to make it wider or narrower.

use gpui::{Context, MouseButton, SharedString, Window, div, px};

use super::actions::tip_box;
use super::*;
use crate::columns::{GAP, LEAD};

/// The tip of the button that chooses the columns. It lies on the mail list, never
/// on the mail, so the window's own tooltip can show it.
struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        tip_box("Choose columns", "", self.0.clone()).debug_selector(|| "columns-tip".into())
    }
}

impl MailView {
    pub(super) fn toggle_column(&mut self, column: Column) {
        self.layout.columns.toggle(column);
        self.layout_dirty = true;
        tracing::info!(column = column.name(), shown = self.layout.columns.shows(column), "mail list column switched");
    }

    /// Where a column starts, in window pixels.
    fn column_left(&self, column: Column) -> f32 {
        let scale = self.text_scale();
        let mut left = self.fitted.0 + HANDLE + (columns::ROW_PAD + LEAD) * scale + GAP;
        if column == Column::To
            && let Some(from) = self.list_fit.from
        {
            left += from + GAP;
        }
        left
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
                    .tooltip(move |_, cx| {
                        let font = font.clone();
                        cx.new(|_| Tip(font)).into()
                    })
                    .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _, cx| {
                        this.open_menu(ev.position(), MenuAbout::Columns, cx)
                    })),
            );
        for column in [Column::From, Column::To] {
            let Some(width) = fit.width(column) else { continue };
            let name = column.name();
            row = row.child(
                div()
                    .debug_selector(move || format!("column-{name}"))
                    .relative()
                    .flex_none()
                    .w(px(width))
                    .child(div().truncate().child(column.title()))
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
                    ),
            );
        }
        row = row.child(
            div()
                .debug_selector(|| "column-subject".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .child(Column::Subject.title()),
        );
        for column in [Column::Size, Column::Date] {
            let Some(width) = fit.width(column) else { continue };
            let name = column.name();
            row = row.child(
                div()
                    .debug_selector(move || format!("column-{name}"))
                    .flex()
                    .flex_none()
                    .justify_end()
                    .w(px(width))
                    .child(column.title()),
            );
        }
        row
    }
}
