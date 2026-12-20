//! Tests for [`TextInput`].

use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext, div, point, px};

use super::*;

struct Host {
    input: Entity<TextInput>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(300.)).child(self.input.clone())
    }
}

fn open(cx: &mut TestAppContext, masked: bool) -> (Entity<TextInput>, &mut VisualTestContext) {
    cx.update(|cx| cx.bind_keys(key_bindings()));
    let (host, cx) = cx.add_window_view(move |_, cx| {
        let input = cx.new(|cx| {
            let i = TextInput::new("type here", 0, cx);
            if masked { i.password() } else { i }
        });
        Host { input }
    });
    let input = host.read_with(cx, |h, _| h.input.clone());
    cx.update(|window, cx| window.focus(&input.read(cx).focus_handle.clone(), cx));
    cx.run_until_parked();
    (input, cx)
}

#[gpui::test]
fn typing_and_editing(cx: &mut TestAppContext) {
    let (input, cx) = open(cx, false);
    cx.simulate_input("héllo");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "héllo"));
    cx.simulate_keystrokes("backspace left left backspace");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "hll", "deleted the é before the cursor"));
    cx.simulate_keystrokes("home");
    cx.simulate_input("X");
    cx.simulate_keystrokes("end");
    cx.simulate_input("Y");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "XhllY"));
    cx.simulate_keystrokes("ctrl-a backspace");
    input.read_with(cx, |i, _| assert_eq!(i.text(), ""));
}

#[gpui::test]
fn password_mode_hides_text_but_keeps_it(cx: &mut TestAppContext) {
    let (input, cx) = open(cx, true);
    cx.simulate_input("sécret");
    input.read_with(cx, |i, _| {
        assert_eq!(i.text(), "sécret");
        assert_eq!(i.display_text().as_ref(), "••••••");
        assert_eq!(i.display_offset(i.text().len()), 6 * MASK.len_utf8());
        assert_eq!(i.content_offset(MASK.len_utf8()), 1);
        assert_eq!(i.content_offset(2 * MASK.len_utf8()), 3, "after the 2-byte é");
    });
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    let clip = cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_ne!(clip.as_deref(), Some("sécret"), "passwords are never copied");
    // A jump by word goes over the whole password: it tells nothing about it.
    cx.simulate_keystrokes("end ctrl-left");
    input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 0));
}

/// Overview 14 Dec: text editing basics (Ctrl+arrows, Ctrl+Backspace, Shift+Home/End).
#[gpui::test]
fn ctrl_keys_jump_select_and_delete_by_word(cx: &mut TestAppContext) {
    let (input, cx) = open(cx, false);
    cx.simulate_input("Dag Jan, hoe gaat het");
    cx.simulate_keystrokes("ctrl-left ctrl-left");
    input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), "Dag Jan, hoe ".len()));
    cx.simulate_keystrokes("ctrl-backspace");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "Dag Jan, gaat het"));
    cx.simulate_keystrokes("ctrl-delete");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "Dag Jan, het"));
    cx.simulate_keystrokes("ctrl-shift-right");
    input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "het"));
    cx.simulate_keystrokes("shift-home");
    input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "Dag Jan, "));
    cx.simulate_keystrokes("shift-end");
    input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "het"));
    cx.simulate_keystrokes("ctrl-right ctrl-shift-left");
    input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "het"));
}

/// Overview 14 Dec: Ctrl+Z / Ctrl+Y in every text field.
#[gpui::test]
fn ctrl_z_takes_back_a_word_at_a_time_and_ctrl_y_brings_it_again(cx: &mut TestAppContext) {
    let (input, cx) = open(cx, false);
    cx.simulate_input("hi you");
    cx.simulate_keystrokes("ctrl-z");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "hi"));
    cx.simulate_keystrokes("ctrl-z");
    input.read_with(cx, |i, _| assert_eq!(i.text(), ""));
    cx.simulate_keystrokes("ctrl-z");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "", "nothing more to take back"));
    cx.simulate_keystrokes("ctrl-y ctrl-shift-z");
    input.read_with(cx, |i, _| {
        assert_eq!(i.text(), "hi you");
        assert_eq!(i.cursor_offset(), 6);
    });
    // A deleted selection comes back selected.
    cx.simulate_keystrokes("shift-home backspace");
    input.read_with(cx, |i, _| assert_eq!(i.text(), ""));
    cx.simulate_keystrokes("ctrl-z");
    input.read_with(cx, |i, _| {
        assert_eq!(i.text(), "hi you");
        assert_eq!(i.selected_range, 0..6);
    });
    // Text put in from outside is not undone.
    input.update(cx, |i, cx| i.set_text("from outside", cx));
    cx.simulate_keystrokes("ctrl-z");
    input.read_with(cx, |i, _| assert_eq!(i.text(), "from outside"));
}

#[gpui::test]
fn a_double_click_selects_the_word(cx: &mut TestAppContext) {
    let (input, cx) = open(cx, false);
    cx.simulate_input("Dag Jan");
    cx.run_until_parked();
    let at = input.read_with(cx, |i, _| i.last_bounds.expect("painted").origin) + point(px(2.), px(4.));
    for click_count in [1, 2] {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count,
        });
    }
    input.read_with(cx, |i, _| assert_eq!(&i.text()[i.selected_range.clone()], "Dag"));
}

#[gpui::test]
fn long_fields_scroll_to_the_caret_and_clicks_follow_the_text(cx: &mut TestAppContext) {
    let (input, cx) = open(cx, false);
    cx.simulate_input(&"someone@example.org, ".repeat(10));
    input.read_with(cx, |i, _| {
        assert!(i.scroll_x > px(0.));
        let bounds = i.last_bounds.unwrap();
        assert!(i.index_for_mouse_position(bounds.center()) > 0);
    });
    cx.simulate_keystrokes("home");
    input.read_with(cx, |i, _| assert_eq!(i.scroll_x, px(0.)));
    cx.simulate_keystrokes("end");
    input.read_with(cx, |i, _| assert!(i.scroll_x > px(0.)));
}
