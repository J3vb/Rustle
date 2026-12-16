//! The window frame: title bar, status bar, pane edges and their buttons.

use super::*;

pub(super) const STATUS_BAR_H: f32 = 24.0;
/// The window's title: the unread mail of all inboxes comes first, so it also shows on a narrow taskbar button.
pub fn window_title(unread: u32) -> String {
    if unread == 0 { "Rustle".into() } else { format!("({unread}) Rustle") }
}

/// Which pane edge is being dragged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Sidebar,
    List,
    Activity,
    /// The right edge of a name column of the mail list.
    Column(Column),
}

/// A thin draggable edge between panes.
pub(super) fn resize_handle(id: &'static str, handle: ResizeHandle) -> impl IntoElement {
    let vertical = handle != ResizeHandle::Activity;
    let line = div().bg(Theme::border());
    let line = if vertical { line.w(px(1.)).h_full() } else { line.h(px(1.)).w_full() };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .when(vertical, |d| d.w(px(HANDLE)).h_full().cursor_col_resize())
        .when(!vertical, |d| d.h(px(HANDLE)).w_full().cursor_row_resize())
        .hover(|s| s.bg(Theme::selected()))
        .child(line)
        .on_drag(handle, |_, _, _, cx| cx.new(|_| DragGhost))
}

pub(super) fn hint_button(
    id: impl Into<gpui::ElementId>,
    label: &'static str,
    key: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .h(scaled(24.))
        .px_2()
        .rounded(px(3.))
        .text_color(Theme::text())
        .cursor_pointer()
        .hover(|s| s.bg(Theme::hover()))
        .child(label)
        .child(div().font_family(Theme::mono_family()).text_color(Theme::muted()).child(key))
}

impl MailView {
    pub(super) fn on_resize(&mut self, e: &DragMoveEvent<ResizeHandle>, window: &mut Window, cx: &mut Context<Self>) {
        let pos = e.event.position;
        let size = window.viewport_size();
        let before = self.layout.clone();
        match e.drag(cx) {
            ResizeHandle::Sidebar => self.layout.drag_sidebar(pos.x.into(), size.width.into()),
            ResizeHandle::List => self.layout.drag_list(pos.x.into(), size.width.into()),
            ResizeHandle::Activity => {
                let k = self.text_scale();
                let bottom: f32 = f32::from(size.height) - STATUS_BAR_H * k;
                self.layout.drag_activity(pos.y.into(), bottom, top_bar::TITLE_BAR_H * k)
            }
            ResizeHandle::Column(column) => self.drag_column(*column, pos.x.into()),
        }
        if self.layout != before {
            self.layout_dirty = true;
            cx.notify();
        }
    }

    pub(super) fn folder_title(&self) -> String {
        if self.state.search.is_some() {
            return "Search results".into();
        }
        if self.state.all_inboxes {
            return "All inboxes".into();
        }
        self.state
            .selected_folder
            .and_then(|id| self.state.folder(id))
            .map(|f| f.display_name())
            .unwrap_or_else(|| "No folder".into())
    }

    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (dot, text): (Hsla, String) = match &self.state.status {
            Status::Idle => (Theme::muted(), "Starting".into()),
            Status::Syncing(n) => (Theme::accent(), format!("Syncing {n} account(s)")),
            Status::Ok(m) => (Theme::ok(), m.clone()),
            Status::Error(m) => (Theme::error(), m.clone()),
        };
        let last = self.state.last_sync.map(|t| format!("last check {}", t.format("%H:%M"))).unwrap_or_default();
        let kinds = self
            .state
            .accounts
            .iter()
            .map(|t| {
                let kind = match t.account.config.auth {
                    AuthKind::Password => "IMAP",
                    AuthKind::OAuth2 => "OAuth",
                };
                format!("{} {kind}", t.account.config.display_name)
            })
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_4()
            .h(scaled(STATUS_BAR_H))
            .px_3()
            .bg(Theme::bar())
            .border_t_1()
            .border_color(Theme::border())
            .font_family(Theme::mono_family())
            .text_xs()
            .text_color(Theme::muted())
            .child(div().flex().gap_1().child(div().text_color(dot).child("●")).child(div().truncate().child(text)))
            .when(matches!(self.state.status, Status::Error(_)) && self.state.syncing_accounts() > 0, |bar| {
                bar.child(format!("syncing {} account(s)", self.state.syncing_accounts()))
            })
            .children(self.render_notices_chip(cx))
            .children(self.render_undo_button(cx))
            .child(last)
            .child(div().flex_1())
            .children(self.render_update(cx))
            .child(format!("{} unread", self.state.total_unread()))
            .child(kinds)
    }
}
