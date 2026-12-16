//! The settings dialog: text size, line spacing, colours, zoom, saving, notifications.

use super::*;

#[gpui::test]
fn settings_open_with_the_button_or_ctrl_comma_and_close_with_esc(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    assert!(cx.debug_bounds("settings").is_none());
    open_settings_dialog(&view, cx);
    assert!(cx.debug_bounds("settings").is_some());
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("settings").is_none());

    cx.simulate_keystrokes("ctrl-,");
    assert!(cx.debug_bounds("settings").is_some());
    // Keys for the mail list do nothing while the dialog is open.
    let selected = view.read_with(cx, |v, _| v.state.selected_message);
    cx.simulate_keystrokes("down down");
    assert_eq!(view.read_with(cx, |v, _| v.state.selected_message), selected);
    let close = center(cx, "settings-close");
    cx.simulate_click(close, Modifiers::none());
    assert!(cx.debug_bounds("settings").is_none());
    cx.simulate_keystrokes("down");
    assert!(view.read_with(cx, |v, _| v.state.selected_message).is_some(), "the list has the keyboard again");
}

/// Review finding: text had one fixed size. Bigger text needs taller rows, or lines get cut off.
#[gpui::test]
fn text_size_makes_rows_and_bars_grow_with_the_text(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    assert_eq!(height(cx, "message-0"), 32.);
    let folder_row = height(cx, "folder-INBOX");
    open_settings_dialog(&view, cx);

    pick(cx, "text-size-ExtraLarge");
    assert_eq!(view.read_with(cx, |v, _| v.settings.text_size), crate::settings::TextSize::ExtraLarge);
    assert_eq!(height(cx, "message-0"), 40., "32 px at 16 px text is 40 px at 20 px text");
    assert_eq!(height(cx, "folder-INBOX"), folder_row * 1.25);
    let (first, second) = (cx.debug_bounds("message-0").unwrap(), cx.debug_bounds("message-1").unwrap());
    assert!(second.top() >= first.bottom(), "rows must not overlap");
    let dialog = cx.debug_bounds("settings").unwrap();
    let window = cx.update(|window, _| window.viewport_size());
    assert!(dialog.size.height <= window.height, "the dialog still fits in the window");

    pick(cx, "text-size-Small");
    assert_eq!(height(cx, "message-0"), 28.);
    pick(cx, "text-size-Normal");
    assert_eq!(height(cx, "message-0"), 32.);
    assert_eq!(height(cx, "folder-INBOX"), folder_row);
}

#[gpui::test]
fn line_spacing_widens_message_text_and_the_text_being_written(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    let line_height = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| f32::from(v.body_layouts.borrow()[0].1.line_height()))
    };
    let normal_text = height(cx, "body-text");
    assert_eq!(line_height(&view, cx), 20.);

    open_settings_dialog(&view, cx);
    pick(cx, "line-spacing-ExtraWide");
    assert_eq!(line_height(&view, cx), 30.);
    let wide_text = height(cx, "body-text");
    assert!(wide_text > normal_text * 1.3, "the whole text got taller: {normal_text} -> {wide_text}");
    pick(cx, "line-spacing-Wide");
    assert_eq!(line_height(&view, cx), 25.);
    // Both settings together: wide lines at extra large text.
    pick(cx, "text-size-ExtraLarge");
    assert_eq!(line_height(&view, cx), 31., "25 px times 1.25, on whole pixels");
    cx.simulate_keystrokes("escape");

    // A message being written uses the same spacing, also when it changes while writing.
    cx.simulate_keystrokes("ctrl-n");
    let writing = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, cx| v.compose.as_deref().expect("compose open").read(cx).body_line_px(cx))
    };
    assert_eq!(writing(&view, cx), 25.);
    view.update(cx, |v, cx| {
        let mut s = v.settings.clone();
        s.line_spacing = crate::settings::LineSpacing::Normal;
        v.apply_settings(s, cx);
    });
    cx.run_until_parked();
    assert_eq!(writing(&view, cx), 20.);
}

/// Settings > Colours: dark, light or like Windows; the window redraws at once.
#[gpui::test]
fn the_colours_follow_the_choice_and_windows(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.run_until_parked();
    assert!(!crate::theme::is_light(), "dark unless chosen");
    let dark_bg = Theme::bg();
    open_settings_dialog(&view, cx);
    pick(cx, "colours-Light");
    assert!(crate::theme::is_light());
    assert_ne!(Theme::bg(), dark_bg);
    view.read_with(cx, |v, _| assert_eq!(v.settings.appearance, crate::settings::Appearance::Light));

    pick(cx, "colours-FollowWindows");
    let windows_light = cx.update(|window, _| {
        matches!(window.appearance(), gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight)
    });
    assert_eq!(crate::theme::is_light(), windows_light);
    pick(cx, "colours-Dark");
    assert!(!crate::theme::is_light());
}

/// Ctrl and + / - / 0 (or Ctrl and the wheel over the text) zoom the open mail only.
#[gpui::test]
fn zoom_keys_and_ctrl_wheel_make_only_the_mail_bigger(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    let line_height = |view: &gpui::Entity<MailView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |v, _| f32::from(v.body_layouts.borrow()[0].1.line_height()))
    };
    let row = height(cx, "message-0");
    assert_eq!(line_height(&view, cx), 20.);

    cx.simulate_keystrokes("ctrl-=");
    assert_eq!(line_height(&view, cx), 22.);
    cx.simulate_keystrokes("ctrl-+");
    assert_eq!(line_height(&view, cx), 24.);
    assert_eq!(height(cx, "message-0"), row, "the list stays as it was");
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("Mail zoom 120%. Ctrl+0 sets it back.".into())));
    cx.simulate_keystrokes("ctrl-- ctrl-- ctrl--");
    assert_eq!(line_height(&view, cx), 18.);
    cx.simulate_keystrokes("ctrl-0");
    assert_eq!(line_height(&view, cx), 20.);

    let body = cx.debug_bounds("body").expect("mail text drawn");
    let wheel = |cx: &mut VisualTestContext, control: bool| {
        cx.simulate_event(gpui::ScrollEvent {
            position: body.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0., 1.)),
            modifiers: gpui::Modifiers { control, ..Default::default() },
            ..Default::default()
        });
        cx.run_until_parked();
    };
    wheel(cx, false);
    assert_eq!(line_height(&view, cx), 20., "the wheel alone only scrolls");
    wheel(cx, true);
    assert_eq!(line_height(&view, cx), 22.);
    // The zoom stays for the next mail.
    cx.simulate_keystrokes("j");
    view.read_with(cx, |v, _| assert_eq!(v.zoom.percent(), 110));
}

#[gpui::test]
fn settings_are_saved_and_used_again_next_time(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = crate::settings::SettingsFile(Some(dir.path().join("settings.json")));
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| v.use_settings(file.clone(), cx));
    open_settings_dialog(&view, cx);
    rec.take();

    pick(cx, "font-OpenDyslexic");
    pick(cx, "text-size-Large");
    pick(cx, "sync-15");
    pick(cx, "notify-off");
    let wanted = Settings {
        text_size: crate::settings::TextSize::Large,
        font: "OpenDyslexic".into(),
        sync_minutes: 15,
        notify_new_mail: false,
        ..Settings::default()
    };
    assert_eq!(view.read_with(cx, |v, _| v.settings.clone()), wanted);
    assert_eq!(file.load(), wanted, "saved at once, there is no Save button");
    assert_eq!(view.read_with(cx, |v, _| v.font_family().to_string()), "OpenDyslexic");
    assert_eq!(
        rec.take(),
        vec![Command::SetSyncInterval(Some(Duration::from_secs(15 * 60)))],
        "only the sync choice concerns the engine, and only once"
    );

    pick(cx, "sync-0");
    assert_eq!(rec.take(), vec![Command::SetSyncInterval(None)]);
    pick(cx, "font-standard");
    assert_eq!(view.read_with(cx, |v, _| v.font_family().to_string()), Theme::font_family());

    // The next start reads the file.
    let again = file.load();
    assert_eq!((again.text_size, again.sync_minutes, again.font.as_str()), (wanted.text_size, 0, ""));
}

#[gpui::test]
fn with_notifications_off_new_mail_only_shows_in_the_window(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    open_settings_dialog(&view, cx);
    pick(cx, "notify-off");
    cx.simulate_keystrokes("escape");

    let mail = deliver_new(&store, 31, "Bart", "Quiet please");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail] }).unwrap();
    cx.run_until_parked();
    assert!(cx.shown_system_notifications().is_empty());
    assert_eq!(cx.window_title().as_deref(), Some("(16) Rustle"), "the count still follows");
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("New mail from Bart".into())));
}
