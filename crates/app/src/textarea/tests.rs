//! Tests for [`TextArea`].

use gpui::{Entity, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext, VisualTestContext, div, point, px};

use super::*;

struct Host {
    area: Entity<TextArea>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(400.)).child(self.area.clone())
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<TextArea>, &mut VisualTestContext) {
    cx.update(|cx| cx.bind_keys(key_bindings()));
    let (host, cx) = cx.add_window_view(|_, cx| Host { area: cx.new(|cx| TextArea::new("Write here", 0, cx)) });
    let area = host.read_with(cx, |h, _| h.area.clone());
    cx.update(|window, cx| window.focus(&area.read(cx).focus_handle.clone(), cx));
    cx.run_until_parked();
    (area, cx)
}

#[test]
fn hard_lines() {
    assert_eq!(line_ranges("a\nbc\n"), vec![0..1, 2..4, 5..5]);
    assert_eq!(line_ranges(""), vec![0..0]);
}

#[gpui::test]
fn enter_makes_new_lines_and_home_end_stay_on_the_line(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("Hallo");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("wereld");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Hallo\nwereld"));
    cx.simulate_keystrokes("home");
    cx.simulate_input("> ");
    cx.simulate_keystrokes("end");
    cx.simulate_input("!");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Hallo\n> wereld!"));
}

#[gpui::test]
fn up_and_down_move_between_lines(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("first line");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second");
    cx.run_until_parked();
    cx.simulate_keystrokes("up");
    area.read_with(cx, |a, _| {
        assert!(a.cursor_offset() <= "first line".len(), "cursor went up: {}", a.cursor_offset())
    });
    cx.simulate_keystrokes("down");
    area.read_with(cx, |a, _| assert!(a.cursor_offset() > "first line".len()));
    cx.simulate_keystrokes("ctrl-a backspace");
    area.read_with(cx, |a, _| assert_eq!(a.text(), ""));
}

/// Review: "Rich text compose".
#[gpui::test]
fn ctrl_b_makes_the_selection_bold_and_typing_behind_it_stays_bold(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("Hello world");
    cx.simulate_keystrokes("shift-left shift-left shift-left shift-left shift-left ctrl-b");
    area.read_with(cx, |a, _| {
        assert_eq!(a.spans().to_saved(), vec![(6, 11, 1)]);
        assert!(a.marks_now().bold, "the B button shows the selection is bold");
    });
    // Typing right behind bold text is bold too, like in Outlook.
    cx.simulate_keystrokes("end");
    cx.simulate_input("!");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(6, 12, 1)]));
    // Ctrl+B with nothing selected: what comes next is plain again.
    cx.simulate_keystrokes("ctrl-b");
    area.read_with(cx, |a, _| assert!(!a.marks_now().bold));
    cx.simulate_input(" ok");
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "Hello world! ok");
        assert_eq!(a.spans().to_saved(), vec![(6, 12, 1)]);
    });
    // Text typed in front moves the bold part along.
    cx.simulate_keystrokes("home");
    cx.simulate_input(">> ");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(9, 15, 1)]));
    // Italic and underline go on top; Ctrl+B on bold text takes bold off.
    cx.simulate_keystrokes("ctrl-a ctrl-i ctrl-u ctrl-b");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(0, 18, 7)]));
    cx.simulate_keystrokes("ctrl-b");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(0, 18, 6)]));
    cx.run_until_parked();
}

#[gpui::test]
fn bold_chosen_first_counts_for_what_is_typed_until_the_cursor_moves(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("a ");
    cx.simulate_keystrokes("ctrl-b");
    cx.simulate_input("big");
    cx.simulate_keystrokes("ctrl-b");
    cx.simulate_input(" deal");
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "a big deal");
        assert_eq!(a.spans().to_saved(), vec![(2, 5, 1)]);
    });
    // Chosen but not used: moving the cursor forgets it.
    cx.simulate_keystrokes("ctrl-i left right");
    cx.simulate_input("!");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(2, 5, 1)]));
    // Enter in the middle: what is typed at the start of the new line looks like the text behind it.
    cx.simulate_keystrokes("left left left left left left enter");
    cx.simulate_input("x");
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "a big\nx deal!");
        assert_eq!(a.spans().to_saved(), vec![(2, 6, 1)]);
    });
    // Deleting the bold letters leaves no mark behind.
    cx.simulate_keystrokes("ctrl-a backspace");
    area.read_with(cx, |a, _| assert!(a.spans().is_empty()));
    // Enter at the end of a bold line: the new line goes on in bold, like in Word.
    cx.simulate_keystrokes("ctrl-b");
    cx.simulate_input("Title");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("more");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(0, 10, 1)]));
}

#[gpui::test]
fn a_list_goes_on_with_enter_and_ends_on_an_empty_line(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("milk");
    cx.simulate_keystrokes("ctrl-shift-l");
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "• milk");
        assert_eq!(a.cursor_offset(), a.text().len(), "the cursor stays behind the word");
    });
    cx.simulate_keystrokes("enter");
    cx.simulate_input("bread");
    cx.simulate_keystrokes("enter");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "• milk\n• bread\n• "));
    // Enter on the empty bullet ends the list.
    cx.simulate_keystrokes("enter");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "• milk\n• bread\n"));
    // A numbered line counts on.
    cx.simulate_input("1. first");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("second");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "• milk\n• bread\n1. first\n2. second"));
}

#[gpui::test]
fn the_list_button_works_on_all_selected_lines_and_keeps_marks_in_place(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    area.update(cx, |a, cx| {
        a.set_text("one\ntwo\nthree", 0, cx);
        a.spans.set(4..7, Mark::Bold, true);
    });
    // Select from inside "one" to inside "two".
    cx.simulate_keystrokes("right shift-down");
    area.update(cx, |a, cx| a.toggle_list(cx));
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "• one\n• two\nthree");
        assert_eq!(&a.text()[a.spans().to_saved()[0].0..a.spans().to_saved()[0].1], "two", "bold moved along");
        assert_eq!(&a.text()[a.selected_range.clone()], "ne\n• t", "the same letters are still selected");
    });
    // All selected lines are list lines: the button takes the bullets off.
    area.update(cx, |a, cx| a.toggle_list(cx));
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "one\ntwo\nthree");
        assert_eq!(a.spans().to_saved(), vec![(4, 7, 1)]);
        assert_eq!(&a.text()[a.selected_range.clone()], "ne\nt");
    });
    // One line has a bullet, one not: both get one.
    area.update(cx, |a, cx| a.set_text("• one\ntwo", 0, cx));
    cx.simulate_keystrokes("ctrl-a");
    area.update(cx, |a, cx| a.toggle_list(cx));
    area.read_with(cx, |a, _| assert_eq!(a.text(), "• one\n• two"));
}

#[gpui::test]
fn replacing_a_part_from_outside_keeps_the_marks_on_the_rest(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    area.update(cx, |a, cx| {
        a.set_text("Hi there\n\n-- \nOld name", 0, cx);
        a.spans.set(3..8, Mark::Italic, true);
        a.replace_part(14..22, "Somebody else", 2, cx);
    });
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "Hi there\n\n-- \nSomebody else");
        assert_eq!(a.spans().to_saved(), vec![(3, 8, 2)]);
        assert_eq!(a.cursor_offset(), 2);
    });
    // New text from outside is plain: marks of the text before are gone.
    area.update(cx, |a, cx| a.set_text("fresh", 0, cx));
    area.read_with(cx, |a, _| assert!(a.spans().is_empty()));
    cx.run_until_parked();
}

/// Overview 14 Dec: Ctrl+Z / Ctrl+Y when writing mail, with bold and lists.
#[gpui::test]
fn ctrl_z_undoes_words_bold_and_lists_and_ctrl_y_redoes_them(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("Hello there");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("bye");
    cx.simulate_keystrokes("ctrl-z");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Hello there\n"));
    cx.simulate_keystrokes("ctrl-z");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Hello there", "Enter is a step of its own"));
    cx.simulate_keystrokes("ctrl-z");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Hello"));
    cx.simulate_keystrokes("ctrl-shift-left ctrl-b");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(0, 5, 1)]));
    cx.simulate_keystrokes("ctrl-z");
    area.read_with(cx, |a, _| {
        assert!(a.spans().is_empty(), "bold is taken back");
        assert_eq!(&a.text()[a.selected_range.clone()], "Hello", "with the selection it had");
    });
    cx.simulate_keystrokes("ctrl-y");
    area.read_with(cx, |a, _| assert_eq!(a.spans().to_saved(), vec![(0, 5, 1)]));
    cx.simulate_keystrokes("ctrl-shift-l");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "• Hello"));
    cx.simulate_keystrokes("ctrl-z");
    area.read_with(cx, |a, _| {
        assert_eq!(a.text(), "Hello");
        assert_eq!(a.spans().to_saved(), vec![(0, 5, 1)], "bold stays on the word");
    });
    // A signature swapped in from outside is a step too.
    area.update(cx, |a, cx| a.replace_part(5..5, "\n-- \nJeroen", 0, cx));
    cx.simulate_keystrokes("ctrl-z");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Hello"));
}

/// Overview 14 Dec: word jumps, Ctrl+Home/End and Shift+Home/End in the mail editor.
#[gpui::test]
fn ctrl_keys_move_and_delete_by_word_and_line(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("Dag Jan,");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("hoe gaat het?");
    cx.simulate_keystrokes("ctrl-home");
    area.read_with(cx, |a, _| assert_eq!(a.cursor_offset(), 0));
    cx.simulate_keystrokes("ctrl-right ctrl-right");
    area.read_with(cx, |a, _| assert_eq!(a.cursor_offset(), "Dag Jan".len()));
    cx.simulate_keystrokes("shift-home");
    area.read_with(cx, |a, _| assert_eq!(&a.text()[a.selected_range.clone()], "Dag Jan"));
    cx.simulate_keystrokes("ctrl-end shift-home");
    area.read_with(cx, |a, _| assert_eq!(&a.text()[a.selected_range.clone()], "hoe gaat het?"));
    cx.simulate_keystrokes("end ctrl-backspace ctrl-backspace");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Dag Jan,\nhoe gaat "));
    cx.simulate_keystrokes("ctrl-shift-home");
    area.read_with(cx, |a, _| assert_eq!(a.selected_range, 0..a.text().len()));
    cx.simulate_keystrokes("ctrl-home ctrl-delete");
    area.read_with(cx, |a, _| assert_eq!(a.text(), "Jan,\nhoe gaat "));
}

#[gpui::test]
fn double_click_selects_a_word_and_triple_click_the_line(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("Dag Jan");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("tot morgen");
    cx.run_until_parked();
    let at = area.read_with(cx, |a, _| a.last_bounds.expect("painted").origin) + point(px(2.), px(4.));
    let click = |cx: &mut VisualTestContext, count: usize| {
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count: count,
            first_mouse: false,
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count: count,
        });
    };
    click(cx, 1);
    click(cx, 2);
    area.read_with(cx, |a, _| assert_eq!(&a.text()[a.selected_range.clone()], "Dag"));
    click(cx, 3);
    area.read_with(cx, |a, _| assert_eq!(&a.text()[a.selected_range.clone()], "Dag Jan"));
}

#[gpui::test]
fn toggle_list_clears_marked_range(cx: &mut TestAppContext) {
    let (area, cx) = open(cx);
    cx.simulate_input("hello");
    area.update(cx, |a, cx| {
        a.marked_range = Some(0..5);
        a.toggle_list(cx);
    });
    area.read_with(cx, |a, _| {
        assert_eq!(a.marked_range, None);
        assert_eq!(a.text(), "• hello");
    });
}
