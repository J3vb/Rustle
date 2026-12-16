//! Colour tags with keys 1 to 9 (see `view/tags.rs`).

use super::*;

fn tag_change(cmds: &[Command]) -> Vec<(usize, Option<(u8, bool)>)> {
    cmds.iter()
        .filter_map(|c| match c {
            Command::SetFlags { change, .. } => Some((1, change.tag)),
            Command::SetFlagsMany { messages, change } => Some((messages.len(), change.tag)),
            _ => None,
        })
        .collect()
}

#[gpui::test]
fn key_two_puts_the_work_tag_on_the_mail_and_takes_it_off_again(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("2");
    assert_eq!(tag_change(&rec.take()), vec![(1, Some((1, true)))]);
    view.read_with(cx, |v, _| assert!(v.state.messages[0].flags.has_tag(1)));
    assert!(cx.debug_bounds("tag-0-1").is_some(), "a dot shows the tag in the list");

    cx.simulate_keystrokes("2");
    assert_eq!(tag_change(&rec.take()), vec![(1, Some((1, false)))]);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages[0].flags.tags, 0));
    assert!(cx.debug_bounds("tag-0-1").is_none());
}

#[gpui::test]
fn a_tag_goes_on_every_selected_mail(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down shift-down shift-down");
    rec.take();
    cx.simulate_keystrokes("9");
    assert_eq!(tag_change(&rec.take()), vec![(3, Some((8, true)))]);
    view.read_with(cx, |v, _| assert_eq!(v.state.messages.iter().filter(|m| m.flags.has_tag(8)).count(), 3));
}

#[gpui::test]
fn typing_a_number_in_the_search_box_tags_nothing(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("ctrl-e");
    rec.take();
    cx.simulate_input("2026");
    assert!(tag_change(&rec.take()).is_empty());
    assert_eq!(search_text(&view, cx), "2026", "the digits went into the box");
}
