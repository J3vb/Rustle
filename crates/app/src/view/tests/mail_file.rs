//! Mail as a file: save as .eml, view source, open an .eml file.

use super::*;

fn window_texts(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<String> {
    let windows = view.read_with(cx, |v, _| v.text_windows.clone());
    windows.iter().map(|w| w.read_with(cx, |t, cx| t.text(cx)).unwrap()).collect()
}

/// Feature list: ".eml save / open, view source".
#[gpui::test]
fn the_source_of_a_downloaded_mail_opens_in_a_window(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    // Not downloaded yet: it says so.
    cx.simulate_keystrokes("down");
    cx.simulate_keystrokes("ctrl-u");
    cx.run_until_parked();
    assert!(window_texts(&view, cx).is_empty());
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.state.status, Status::Error(m) if m.contains("Open the mail first")))
    });

    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    cx.simulate_keystrokes("ctrl-u");
    cx.run_until_parked();
    let texts = window_texts(&view, cx);
    assert_eq!(texts, [crate::view::mail_file::source_text(RAW_WITH_ATTACHMENT)]);
}

#[gpui::test]
fn save_as_eml_writes_the_whole_mail(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    right_click(cx, "message-0");
    pick(cx, "menu-save-eml");
    assert!(cx.did_prompt_for_new_path());
    let target = dir.path().join("mail.eml");
    cx.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read(&target).unwrap(), RAW_WITH_ATTACHMENT);
}

#[gpui::test]
fn a_mail_file_opens_as_text_and_other_files_are_left_alone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (eml, txt) = (dir.path().join("Order.EML"), dir.path().join("notes.txt"));
    std::fs::write(&eml, RAW_WITH_ATTACHMENT).unwrap();
    std::fs::write(&txt, b"hello").unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    assert!(!view.update(cx, |v, cx| v.open_mail_files(vec![txt.clone()], cx)));
    assert!(view.update(cx, |v, cx| v.open_mail_files(vec![txt, eml], cx)));
    cx.run_until_parked();
    assert_eq!(window_texts(&view, cx), [rustle_protocol::mime::eml_as_text(RAW_WITH_ATTACHMENT)]);

    // A file that is gone says so.
    view.update(cx, |v, cx| v.open_mail_files(vec![dir.path().join("gone.eml")], cx));
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(&v.state.status, Status::Error(m) if m.contains("gone.eml"))));
}

#[gpui::test]
fn locking_while_save_as_eml_dialog_is_open_writes_nothing(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    right_click(cx, "message-0");
    pick(cx, "menu-save-eml");
    assert!(cx.did_prompt_for_new_path());

    // Lock before the user finishes choosing the path.
    view.update(cx, |v, cx| {
        v.away.away.locking = true;
        cx.notify();
    });
    let target = dir.path().join("after_lock.eml");
    cx.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    cx.run_until_parked();
    assert!(!target.exists(), "must not read or write mail body after lock started");
}

#[gpui::test]
fn text_window_is_read_only(cx: &mut TestAppContext) {
    let (win, cx) =
        cx.add_window_view(|_, cx| super::super::mail_file::TextWindow::new("Source".into(), "Subject: hi".into(), cx));
    cx.update(|window, cx| {
        let focus = win.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_input("injected");
    cx.simulate_keystrokes("backspace delete ctrl-x");
    cx.run_until_parked();
    assert_eq!(win.read_with(cx, |w, cx| w.text(cx)), "Subject: hi");
}

#[gpui::test]
fn saved_file_status_is_visible_in_a_separate_reader(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("reader.eml");
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];

    // A narrow reader puts Save as .eml behind More.
    own.simulate_resize(gpui::size(px(300.), px(750.)));
    own.run_until_parked();
    click(own, "more-actions");
    click(own, "menu-save-eml");
    assert!(own.did_prompt_for_new_path());
    assert!(!target.exists());
    own.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    own.run_until_parked();

    assert_eq!(std::fs::read(&target).unwrap(), RAW_WITH_ATTACHMENT);
    let status = reader.read_with(own, |v, _| match &v.state.status {
        Status::Ok(text) => text.clone(),
        other => panic!("expected a successful save, got {other:?}"),
    });
    // Windows may add a note when no virus scanner answered.
    let saved = format!("Saved {}", target.display());
    let unchecked = format!("{saved} (not checked for viruses: no virus scanner answered)");
    assert!(status == saved || (cfg!(windows) && status == unchecked), "{status}");
    own.simulate_resize(gpui::size(px(1400.), px(750.)));
    own.run_until_parked();
    assert!(height(own, "reader-status") > 0.);
    let label = format!("reader-status-{status}");
    assert!(height(own, Box::leak(label.into_boxed_str())) > 0.);
}

/// Jeroen: saving a mail was only in the right-click menu and nobody found it.
#[gpui::test]
fn the_button_above_a_mail_saves_it_as_a_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    click(cx, "save-file");
    assert!(cx.did_prompt_for_new_path());
    let target = dir.path().join("button.eml");
    cx.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read(&target).unwrap(), RAW_WITH_ATTACHMENT);
}
