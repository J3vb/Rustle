//! The subject above an open mail. It takes one line: a long one is cut with "…", so
//! it cannot push the sender, the buttons and the mail down. A click shows it whole,
//! a second click folds it again. Whole, it still has no line breaks of its own: it only
//! wraps where the pane ends.

use super::message_row::shown_subject;
use super::*;

impl MailView {
    pub(super) fn render_subject(&self, m: &MessageSummary, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let id = m.id;
        let whole = self.whole_subject == Some(id);
        div()
            .id("mail-subject")
            .debug_selector(|| "mail-subject".into())
            .min_w_0()
            .text_xl()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(Theme::bright())
            .cursor_pointer()
            .when(!whole, |d| d.truncate())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.whole_subject = (this.whole_subject != Some(id)).then_some(id);
                cx.notify();
            }))
            .child(shown_subject(m.subject.trim()))
    }
}
