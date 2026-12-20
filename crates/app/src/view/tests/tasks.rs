//! The task list under the calendars.

use super::*;

#[gpui::test]
fn a_task_is_added_ticked_off_and_removed(cx: &mut TestAppContext) {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    let (view, _rec, cx) = open_with(cx, store.clone());
    cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.update(cx, |c, cx| {
        c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        c.state.go_today();
        cx.notify();
    });
    let tab = center(cx, "screen-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    let before = calendar.read_with(cx, |c, _| (c.state.selected, c.state.month, c.state.mode));
    assert!(cx.debug_bounds("tasks").is_some(), "the list sits under the calendars");
    assert!(cx.debug_bounds("task-0").is_none());

    let input = center(cx, "task-input");
    cx.simulate_click(input, Modifiers::none());
    // Letters are typed, not taken as calendar shortcuts.
    cx.simulate_input("Buy milk");
    // Picking a day after typing keeps the keys in the box.
    let tomorrow = center(cx, "task-due-tomorrow");
    cx.simulate_click(tomorrow, Modifiers::none());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    let saved = store.tasks().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].title, "Buy milk");
    assert_eq!(saved[0].due, chrono::NaiveDate::from_ymd_opt(2026, 12, 13), "tomorrow from the 12th");
    assert!(cx.debug_bounds("task-0").is_some());
    calendar.read_with(cx, |c, _| {
        assert_eq!(c.tasks.due, crate::tasks_view::Due::NoDay, "the day choice resets");
        assert_eq!((c.state.selected, c.state.month, c.state.mode), before, "no shortcut fired while typing");
    });

    // An empty line adds nothing.
    cx.simulate_keystrokes("enter");
    assert_eq!(store.tasks().unwrap().len(), 1);

    let done = center(cx, "task-done-0");
    cx.simulate_click(done, Modifiers::none());
    assert!(store.tasks().unwrap()[0].done_at.is_some());
    let done = center(cx, "task-done-0");
    cx.simulate_click(done, Modifiers::none());
    assert!(store.tasks().unwrap()[0].done_at.is_none(), "a second click opens it again");

    let remove = center(cx, "task-remove-0");
    cx.simulate_click(remove, Modifiers::none());
    assert!(store.tasks().unwrap().is_empty());
    assert!(cx.debug_bounds("task-0").is_none());
}

#[gpui::test]
fn the_calendar_gets_its_keys_back_and_a_double_click_hits_one_task(cx: &mut TestAppContext) {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    for title in ["one", "two"] {
        store.add_task(title, None, 1).unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store.clone());
    cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    let tab = center(cx, "screen-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();

    // Typing in the task box, then a click on the month title: the arrow keys move the day again.
    let input = center(cx, "task-input");
    cx.simulate_click(input, Modifiers::none());
    cx.simulate_input("x");
    let selected = calendar.read_with(cx, |c, _| c.state.selected);
    let title = center(cx, "month-title");
    cx.simulate_click(title, Modifiers::none());
    cx.simulate_keystrokes("right");
    assert_eq!(calendar.read_with(cx, |c, _| c.state.selected), selected.succ_opt().unwrap());

    // Esc in the box does the same.
    let input = center(cx, "task-input");
    cx.simulate_click(input, Modifiers::none());
    cx.simulate_keystrokes("escape right");
    assert_eq!(calendar.read_with(cx, |c, _| c.state.selected), selected + chrono::Duration::days(2));

    // A double-click on ✕ removes one task, not also the one that moves up.
    let remove = center(cx, "task-remove-0");
    cx.simulate_event(gpui::MouseDownEvent {
        position: remove,
        button: gpui::MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: remove,
        button: gpui::MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: remove,
        button: gpui::MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: remove,
        button: gpui::MouseButton::Left,
        modifiers: Modifiers::none(),
        click_count: 2,
    });
    let left: Vec<String> = store.tasks().unwrap().into_iter().map(|t| t.title).collect();
    assert_eq!(left, vec!["two".to_string()]);
}

#[gpui::test]
fn a_long_task_stays_in_the_box_until_shortened(cx: &mut TestAppContext) {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    let (_view, _rec, cx) = open_with(cx, store.clone());
    cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
    let tab = center(cx, "screen-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    let input = center(cx, "task-input");
    cx.simulate_click(input, Modifiers::none());
    cx.simulate_input(&"x".repeat(301));
    cx.simulate_keystrokes("enter");
    assert!(store.tasks().unwrap().is_empty());
    assert!(cx.debug_bounds("task-error").is_some());
    cx.simulate_keystrokes("backspace enter");
    assert_eq!(store.tasks().unwrap()[0].title, "x".repeat(300));
    assert!(cx.debug_bounds("task-error").is_none());
}
