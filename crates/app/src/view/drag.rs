//! What is drawn under the mouse while mail is dragged onto a folder or a pane edge is resized.

use super::*;

/// One or more message rows being dragged onto a folder.
#[derive(Clone)]
pub struct DraggedMessage {
    pub(super) ids: Vec<MessageId>,
    /// The subject, or "3 messages".
    pub(super) subject: SharedString,
}

impl Render for DraggedMessage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .max_w(scaled(260.))
            .truncate()
            .rounded(px(3.))
            .bg(Theme::selected())
            .border_1()
            .border_color(Theme::accent())
            .text_xs()
            .text_color(Theme::bright())
            .font_family(Theme::font_family())
            .child(self.subject.clone())
    }
}

/// Nothing is drawn under the cursor while resizing.
pub(super) struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
