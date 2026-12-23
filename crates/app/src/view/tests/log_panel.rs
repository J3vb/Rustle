//! The Activity panel: the level filter, the text box and Copy.

use rustle_telemetry::LogEntry;
use tracing::Level;

use super::super::log_panel::{COPIED_FOR, ShowLevel};
use super::*;

fn log(view: &Entity<MailView>, cx: &mut VisualTestContext, level: Level, message: &str) {
    view.update(cx, |v, cx| {
        v.logs.push(LogEntry {
            seq: 0,
            time: chrono::Local::now(),
            level,
            target: "rustle_engine".into(),
            spans: "sync{account=1}".into(),
            message: message.into(),
            fields: String::new(),
        });
        cx.notify();
    });
    cx.run_until_parked();
}

fn open_panel(cx: &mut TestAppContext) -> (Entity<MailView>, &mut VisualTestContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-`");
    log(&view, cx, Level::ERROR, "sign-in failed");
    log(&view, cx, Level::WARN, "connection lost");
    log(&view, cx, Level::INFO, "sync finished");
    log(&view, cx, Level::DEBUG, "fetched headers");
    log(&view, cx, Level::TRACE, "polled");
    (view, cx)
}

fn shown(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    view.update(cx, |v, cx| v.filtered_log(usize::MAX, cx).0.into_iter().map(|e| e.message).collect())
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn copied(cx: &mut VisualTestContext) -> String {
    click(cx, "log-copy");
    cx.read_from_clipboard().and_then(|item| item.text()).unwrap_or_default()
}

#[gpui::test]
fn a_level_shows_itself_and_everything_worse(cx: &mut TestAppContext) {
    let (view, cx) = open_panel(cx);
    let all = ["sign-in failed", "connection lost", "sync finished", "fetched headers", "polled"];
    assert_eq!(shown(&view, cx), all);
    for (button, lines) in [("log-errors", 1), ("log-warnings", 2), ("log-info", 3), ("log-all", 5)] {
        click(cx, button);
        assert_eq!(shown(&view, cx), all[..lines], "{button}");
    }
}

#[gpui::test]
fn the_text_box_and_the_level_filter_together(cx: &mut TestAppContext) {
    let (view, cx) = open_panel(cx);
    click(cx, "log-search");
    // Plain letters are text here, not mail keys.
    cx.simulate_input("LOST");
    cx.run_until_parked();
    assert_eq!(shown(&view, cx), ["connection lost"]);
    click(cx, "log-errors");
    assert!(shown(&view, cx).is_empty());
    assert!(cx.debug_bounds("log-no-match").is_some());
}

#[gpui::test]
fn copy_takes_the_filtered_lines_oldest_first_and_blanks_server_names(cx: &mut TestAppContext) {
    let (view, cx) = open_panel(cx);
    log(&view, cx, Level::WARN, "no answer from mail.secret-shop.be");
    click(cx, "log-warnings");
    let text = copied(cx);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(lines[0].contains("ERROR rustle_engine sync{account=1} sign-in failed"), "{text}");
    assert!(lines[1].contains("connection lost"), "{text}");
    assert!(lines[2].contains("[server 1]") && !text.contains("secret-shop"), "{text}");
    view.read_with(cx, |v, _| assert!(v.log_filter.copied));
    cx.executor().advance_clock(COPIED_FOR);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.log_filter.copied));
}

#[gpui::test]
fn copy_takes_more_lines_than_the_panel_draws(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |v, _| v.logs = rustle_telemetry::LogBuffer::new(2000));
    cx.simulate_keystrokes("ctrl-`");
    for i in 0..450 {
        view.update(cx, |v, _| {
            v.logs.push(LogEntry {
                seq: 0,
                time: chrono::Local::now(),
                level: Level::INFO,
                target: "rustle_engine".into(),
                spans: String::new(),
                message: format!("line {i}"),
                fields: String::new(),
            })
        });
    }
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(copied(cx).lines().count(), 450);
}

#[gpui::test]
fn escape_empties_the_box_and_gives_the_keys_back(cx: &mut TestAppContext) {
    let (view, cx) = open_panel(cx);
    click(cx, "log-search");
    cx.simulate_input("sync");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(shown(&view, cx).len(), 5);
    cx.update(|window, cx| assert!(view.read(cx).focus.is_focused(window)));
}

#[gpui::test]
fn closing_the_panel_from_its_box_keeps_the_mail_keys(cx: &mut TestAppContext) {
    let (view, cx) = open_panel(cx);
    click(cx, "log-search");
    cx.simulate_keystrokes("ctrl-`");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.layout.show_activity));
    cx.update(|window, cx| assert!(view.read(cx).focus.is_focused(window)));
    view.read_with(cx, |v, _| assert_eq!(v.log_filter.level, ShowLevel::All));
}
