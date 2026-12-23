//! Colour tags: keys 1 to 9 put a tag on the selected mail or take it off again.
//! The tags live on the server (keywords, or labels on Gmail), or on this PC when the
//! server cannot keep them; see `rustle_domain::TAGS`.

use gpui::{
    Context, Div, InteractiveElement, IntoElement, KeyBinding, ParentElement, Styled, Window, actions, div, px,
};
use rustle_domain::Flags;

use super::MailView;

actions!(mail_tags, [Tag1, Tag2, Tag3, Tag4, Tag5, Tag6, Tag7, Tag8, Tag9]);

/// Keys 1 to 9, only when no text field has the keyboard.
pub fn key_bindings(letters: Option<&'static str>) -> Vec<KeyBinding> {
    vec![
        KeyBinding::new("1", Tag1, letters),
        KeyBinding::new("2", Tag2, letters),
        KeyBinding::new("3", Tag3, letters),
        KeyBinding::new("4", Tag4, letters),
        KeyBinding::new("5", Tag5, letters),
        KeyBinding::new("6", Tag6, letters),
        KeyBinding::new("7", Tag7, letters),
        KeyBinding::new("8", Tag8, letters),
        KeyBinding::new("9", Tag9, letters),
    ]
}

impl MailView {
    /// Listen for keys 1 to 9 on `d`.
    pub(super) fn tag_actions(d: Div, cx: &mut Context<Self>) -> Div {
        d.on_action(cx.listener(|v, _: &Tag1, w, cx| v.toggle_tag(0, w, cx)))
            .on_action(cx.listener(|v, _: &Tag2, w, cx| v.toggle_tag(1, w, cx)))
            .on_action(cx.listener(|v, _: &Tag3, w, cx| v.toggle_tag(2, w, cx)))
            .on_action(cx.listener(|v, _: &Tag4, w, cx| v.toggle_tag(3, w, cx)))
            .on_action(cx.listener(|v, _: &Tag5, w, cx| v.toggle_tag(4, w, cx)))
            .on_action(cx.listener(|v, _: &Tag6, w, cx| v.toggle_tag(5, w, cx)))
            .on_action(cx.listener(|v, _: &Tag7, w, cx| v.toggle_tag(6, w, cx)))
            .on_action(cx.listener(|v, _: &Tag8, w, cx| v.toggle_tag(7, w, cx)))
            .on_action(cx.listener(|v, _: &Tag9, w, cx| v.toggle_tag(8, w, cx)))
    }

    fn toggle_tag(&mut self, ix: usize, _: &mut Window, cx: &mut Context<Self>) {
        let cmds = self.state.toggle_tag(ix);
        self.send_all(cmds);
        cx.notify();
    }
}

/// A small coloured dot per tag of the mail, for its row in the list.
pub(super) fn tag_dots(flags: Flags, row: usize) -> Option<Div> {
    if flags.tags == 0 {
        return None;
    }
    Some(div().flex_none().flex().gap(px(3.)).children(flags.tag_list().map(|(i, tag)| {
        div()
            .debug_selector(move || format!("tag-{row}-{i}"))
            .size(px(8.))
            .rounded_full()
            .bg(gpui::rgb(tag.color))
            .into_any_element()
    })))
}
