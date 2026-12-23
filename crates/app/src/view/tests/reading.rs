//! Reading a mail: text, attachments, previews, downloads, read marks.

use super::*;

#[gpui::test]
fn opening_a_cached_message_shows_text_and_attachments(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    view.read_with(cx, |v, _| match &v.state.body {
        BodyView::Ready(i, b) => {
            assert_eq!(*i, id);
            assert!(b.text.contains("See attached."));
            assert_eq!(b.attachments[0].filename, "factuur.pdf");
        }
        other => panic!("{other:?}"),
    });
    assert!(cx.debug_bounds("body").is_some());
    assert!(cx.debug_bounds("attachment-0").is_some());
    // Subject 30 was unread (even uids are read); opening marks it read.
    view.read_with(cx, |v, _| assert!(v.state.messages[0].flags.seen));
}

#[gpui::test]
fn the_reading_pane_shows_cc_even_without_a_to_header(cx: &mut TestAppContext) {
    let store = Store::open_in_memory().unwrap();
    let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let inbox = store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_messages(inbox, &store_headers(1)).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    open_first_with_body(&view, cx, b"Cc: alias@example.org\r\n\r\nHello");
    assert!(cx.debug_bounds("mail-recipients-cc alias@example.org").is_some());
    assert!(cx.debug_bounds("mail-recipients-no visible recipients").is_none());
}

/// Asked for: attachments should show a preview in the app.
#[gpui::test]
fn attached_pictures_show_a_preview(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_PHOTO).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    let preview = cx.debug_bounds("attachment-preview-0").expect("picture preview drawn");
    assert_eq!(f32::from(preview.size.width), 40.0, "small pictures keep their size");
    assert!(cx.debug_bounds("attachment-1").is_some(), "the PDF chip is there");
    assert!(cx.debug_bounds("attachment-preview-1").is_none(), "no picture preview for a PDF");
}

/// Asked for: PDFs preview in the app, with a button to open them in the PDF app.
#[gpui::test]
fn pdf_attachments_preview_with_an_open_button(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, &raw_with_pdf()).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("pdf-preview-0").is_some(), "preview block drawn");
    assert!(cx.debug_bounds("open-pdf-0").is_some(), "open-in-PDF-app button is there");
    let page = cx.debug_bounds("pdf-0-page-0").expect("first page drawn");
    assert!((f32::from(page.size.width) - (PDF_THUMB_W + 2.)).abs() < 1., "a small picture: {page:?}");
    assert!(cx.debug_bounds("pdf-0-page-1").is_some(), "second page drawn");
    view.read_with(cx, |v, _| match v.pdfs.get(&(id, 0)) {
        Some(PdfView::Ready { total, .. }) => assert_eq!(*total, 2),
        _ => panic!("preview not ready"),
    });
}

#[gpui::test]
fn u_and_f_keys_toggle_read_and_flag(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down");
    view.read_with(cx, |v, _| assert!(v.state.selected().unwrap().flags.seen));
    cx.simulate_keystrokes("u");
    view.read_with(cx, |v, _| assert!(!v.state.selected().unwrap().flags.seen));
    cx.simulate_keystrokes("f");
    view.read_with(cx, |v, _| assert!(v.state.selected().unwrap().flags.flagged));
    let button = center(cx, "toggle-flag");
    cx.simulate_click(button, Modifiers::none());
    view.read_with(cx, |v, _| assert!(!v.state.selected().unwrap().flags.flagged));
}

#[gpui::test]
fn uncached_message_is_downloaded_from_the_server(cx: &mut TestAppContext) {
    let store = Store::open_in_memory().unwrap();
    let acc = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let secrets = Arc::new(MemorySecrets::default());
    rustle_accounts::SecretStore::set(secrets.as_ref(), acc, rustle_accounts::SecretKind::Password, "pw").unwrap();
    let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
    let server = FakeBackend::new();
    server.add_folder("INBOX", Some(FolderRole::Inbox));
    server.deliver("INBOX", "From the server", "bob@example.be", 1_797_000_000);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let account = store.get_account(acc).unwrap();
    rt.block_on(rustle_engine::sync_account(&store, &server, creds.as_ref(), &account, &SyncOptions::default()))
        .unwrap();
    let pool = rustle_engine::SessionPool::new(store.clone(), Arc::new(server.clone()), creds);

    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    assert!(cx.debug_bounds("body-loading").is_some());
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();

    // Only the download is requested while the message cannot be read.
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    assert_eq!(rec.take(), vec![Command::FetchBody(id)]);
    rt.block_on(pool.fetch_body(id)).unwrap();
    rec.events.try_send(Event::BodyReady { message: id }).unwrap();
    cx.run_until_parked();
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    for cmd in rec.take() {
        let Command::SetFlags { message, change } = cmd else { panic!("unexpected command {cmd:?}") };
        let flags = rt.block_on(pool.set_flags(message, change)).unwrap();
        rec.events.try_send(Event::FlagsUpdated { message, flags }).unwrap();
    }
    cx.run_until_parked();
    view.read_with(cx, |v, _| match &v.state.body {
        BodyView::Ready(_, b) => assert!(b.text.contains("Body of From the server"), "{:?}", b.text),
        other => panic!("{other:?}"),
    });
    assert!(cx.debug_bounds("body").is_some());
    assert_eq!(server.raw_fetch_count(), 1);
    assert!(server.flags("INBOX", 1).unwrap().seen);
    view.read_with(cx, |v, _| assert_eq!(v.state.total_unread(), 0));
}

/// Test report: browsing with the arrow keys marked every message read.
#[gpui::test]
fn messages_become_read_only_after_staying_open(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let unread = |v: &MailView, ix: usize| !v.state.messages[ix].flags.seen;
    view.read_with(cx, |v, _| {
        for ix in [1, 3] {
            v.state.store().save_body(v.state.messages[ix].id, b"Subject: test\r\n\r\nHello").unwrap();
        }
    });
    // Rows 1 and 3 are unread (odd UIDs, newest first). Arrow past 1, stop on 3.
    cx.simulate_keystrokes("down down down down");
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(unread(v, 1) && unread(v, 3)));
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(unread(v, 1), "passed by quickly: still unread");
        assert!(!unread(v, 3), "stayed open: read");
    });
    let reads: Vec<_> = rec.take().into_iter().filter(|c| matches!(c, Command::SetFlags { .. })).collect();
    assert_eq!(reads.len(), 1);
}

#[gpui::test]
fn failed_download_offers_retry(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    rec.take();
    rec.events.try_send(Event::BodyFailed { message: id, error: "offline".into() }).unwrap();
    cx.run_until_parked();
    let retry = center(cx, "retry-body");
    cx.simulate_click(retry, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::FetchBody(id)]);
}

#[test]
fn sizes_are_human_readable() {
    assert_eq!(human_size(512), "512 B");
    assert_eq!(human_size(2048), "2 KB");
    assert_eq!(human_size(3 * 1_048_576), "3.0 MB");
}

#[gpui::test]
fn reading_requires_one_continuous_interval_with_the_message_visible(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[1].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, b"Subject: test\r\n\r\nHello").unwrap());
    cx.simulate_keystrokes("down down");
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.simulate_keystrokes("up down");
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.state.messages[1].flags.seen));
    cx.simulate_keystrokes("ctrl-2");
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    assert!(rec.take().iter().all(|cmd| !matches!(cmd, Command::SetFlags { .. })));
    cx.simulate_keystrokes("ctrl-1");
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.state.messages[1].flags.seen));
}

#[gpui::test]
fn hiding_to_the_tray_interrupts_reading_even_before_the_next_frame(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.update(|_, cx| set_main_window(&view, cx));
    cache_for_reading(&view, cx, 1);
    click(cx, "message-1");
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.update(|_, cx| crate::tray::set_hidden(true, cx));
    view.read_with(cx, |v, _| assert!(v.read_timer.is_none()));
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    cx.update(|_, cx| crate::tray::set_hidden(false, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    assert!(rec.take().iter().all(|cmd| !matches!(cmd, Command::SetFlags { .. })));
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.state.messages[1].flags.seen));
}

pub(super) fn acknowledge_read(view: &Entity<MailView>, rec: &crate::link::Recorder, cx: &mut VisualTestContext) {
    let message = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    let flags = Flags { seen: true, ..Default::default() };
    view.read_with(cx, |v, _| {
        assert!(v.state.selected().unwrap().flags.seen);
        v.state.store().set_message_flags(message, flags).unwrap();
    });
    rec.events.try_send(Event::FlagsUpdated { message, flags }).unwrap();
    cx.run_until_parked();

    assert!(cx.debug_bounds("body").is_some());
    assert!(cx.debug_bounds("delete").is_none());
    view.read_with(cx, |v, _| {
        assert!(v.state.messages.iter().all(|m| m.id != message));
        assert!(v.state.selection().is_empty());
        assert_eq!(v.state.reading().unwrap().id, message);
    });
}

#[gpui::test]
fn the_unread_filter_drops_the_row_but_keeps_the_mail_on_screen(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, cx| {
        v.set_quick_filter(rustle_storage::QuickFilter { unread: true, ..Default::default() }, cx);
    });
    cx.run_until_parked();
    let message = open_first_with_body(&view, cx, b"Subject: Test\r\n\r\nKeep this text");
    acknowledge_read(&view, &rec, cx);
    click(cx, "open-filtered-mail");
    let windows = own_windows(&view, cx);
    assert_eq!(windows[0].0, message);
    click(cx, "message-0");
    view.read_with(cx, |v, _| assert_eq!(v.state.reading().unwrap().id, v.state.messages[0].id));
}

#[gpui::test]
fn copy_and_source_follow_the_open_mail_after_the_unread_row_disappears(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    click(cx, "quick-unread");
    open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
    acknowledge_read(&view, &rec, cx);
    let from = letter(&view, cx, 0, 6);
    let to = letter(&view, cx, 2, 3);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    cx.simulate_keystrokes("ctrl-c");
    assert_eq!(clipboard(cx).as_deref(), Some("Jeroen,\n\nSee"));
    cx.simulate_keystrokes("ctrl-u");
    cx.run_until_parked();
    let source = view.read_with(cx, |v, _| v.text_windows[0]);
    let text = source.read_with(cx, |t, cx| t.text(cx)).unwrap();
    assert_eq!(text, crate::view::mail_file::source_text(RAW_WITH_ATTACHMENT));
}

#[gpui::test]
fn read_aloud_follows_the_open_mail_after_the_unread_row_disappears(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    click(cx, "quick-unread");
    let message = open_first_with_body(&view, cx, b"Subject: Test\r\n\r\nKeep reading this text");
    let text = view.read_with(cx, |v, _| v.voice_text().unwrap());
    assert!(text.contains("Keep reading this text"));
    view.update(cx, MailView::toggle_read_aloud);
    cx.run_until_parked();
    read_aloud::assert_reading(message, &text);
    acknowledge_read(&view, &rec, cx);
    read_aloud::assert_reading(message, &text);
    view.read_with(cx, |v, _| {
        assert!(v.voice_can_read(message));
        assert_eq!(v.voice_text().unwrap(), text);
        assert!(!v.voice_can_read(v.state.messages[0].id));
    });
    assert_eq!(cx.debug_bounds("read-aloud").is_some(), rustle_winshell::speech::AVAILABLE);
    click(cx, "message-0");
    assert!(!view.read_with(cx, |v, _| v.voice_can_read(message)));
    read_aloud::assert_stopped(&text);
}

#[gpui::test]
fn row_shortcuts_leave_filtered_mail_and_its_neighbours_alone(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (view, rec, cx) = open_with(cx, store);
    click(cx, "quick-unread");
    let message = open_first_with_body(&view, cx, b"Subject: Test\r\n\r\nStay open");
    acknowledge_read(&view, &rec, cx);
    let next = view.read_with(cx, |v, _| v.state.messages[0].id);
    for key in ["delete", "a"] {
        cx.simulate_keystrokes(key);
        undo_time_passes(cx);
        assert!(moves_and_deletes(&rec).is_empty());
        assert!(cx.debug_bounds("body").is_some());
        view.read_with(cx, |v, _| {
            assert!(v.state.selection().is_empty());
            assert!(v.state.delete_question().is_none());
            assert_eq!(v.state.reading().unwrap().id, message);
            assert_eq!(v.state.messages[0].id, next);
        });
    }
}

#[gpui::test]
fn junk_stays_blocked_after_the_unread_row_disappears(cx: &mut TestAppContext) {
    let (store, _, _, junk) = store_with_archive_and_junk();
    let mut mail = store_headers(3).pop().unwrap();
    mail.flags.seen = false;
    mail.from = Some(Address { name: None, email: "sender@example.be".into() });
    store.upsert_messages(junk, &[mail]).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| {
        v.state.select_folder(junk);
        v.state.ask_before_web_pictures = false;
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "quick-unread");
    let raw = b"Subject: Files\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
        --b\r\nContent-Type: text/html\r\n\r\n<p>Hello</p><img src=\"https://img.example.be/banner.png\">\r\n\
        --b\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=test.pdf\r\n\r\n%PDF-1.4\r\n\
        --b\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=test.docx\r\n\r\n\
        document\r\n--b--\r\n";
    let message = open_first_with_body(&view, cx, raw);
    acknowledge_read(&view, &rec, cx);
    assert!(cx.debug_bounds("attachment-0").is_some());
    assert!(cx.debug_bounds("attachment-1").is_some());
    assert!(cx.debug_bounds("pictures-bar").is_some());
    assert!(cx.debug_bounds("always-show-pictures").is_none());
    assert!(fetches(&rec).is_empty());
    view.read_with(cx, |v, _| {
        assert!(v.state.reading_in_junk(message));
        assert!(v.pdfs.is_empty());
        assert!(v.office.is_empty());
    });
}

#[gpui::test]
fn mailto_keeps_the_work_account_after_the_unread_row_disappears(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let work = store.insert_account(&preset(Provider::Custom, "work@example.com", "Work")).unwrap();
    let inbox = store.upsert_folder(work, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let mut mail = store_headers(1).pop().unwrap();
    mail.flags.seen = false;
    mail.date = 1_798_000_000;
    store.upsert_messages(inbox, &[mail]).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    click(cx, "all-inboxes");
    click(cx, "quick-unread");
    open_first_with_body(&view, cx, b"Subject: Work\r\n\r\nmailto:help@example.org");
    view.read_with(cx, |v, _| {
        assert_ne!(v.state.accounts[0].account.id, work);
        assert_eq!(v.state.selected().unwrap().folder_id, inbox);
    });
    acknowledge_read(&view, &rec, cx);
    view.update(cx, |v, cx| v.open_link("mailto:help@example.org?subject=Work", cx));
    let compose = compose_of(&view, cx).unwrap();
    compose.read_with(cx, |c, cx| {
        assert_eq!(c.sender().unwrap().account, work);
        assert_eq!(c.to_text(cx), "help@example.org");
        assert_eq!(c.typed(cx).subject, "Work");
    });
}

#[gpui::test]
fn a_link_in_a_removed_message_cannot_pick_another_sender(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    click(cx, "quick-unread");
    let message = open_first_with_body(&view, cx, b"Subject: Work\r\n\r\nmailto:help@example.org");
    acknowledge_read(&view, &rec, cx);
    let at = store.message_location(message).unwrap();
    store.delete_uids(at.folder, &[at.uid]).unwrap();
    view.update(cx, |v, cx| v.open_link("mailto:help@example.org", cx));
    assert!(compose_of(&view, cx).is_none());
}

#[gpui::test]
fn down_at_the_last_row_keeps_the_original_read_deadline(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cache_for_reading(&view, cx, 29);
    cx.simulate_keystrokes("end");
    let id = view.read_with(cx, |v, _| v.state.selected().unwrap().id);
    assert!(cx.debug_bounds("body").is_some());
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.simulate_keystrokes("down down");
    assert!(rec.take().is_empty());
    cx.executor().advance_clock(READ_DELAY / 2);
    cx.run_until_parked();
    assert!(matches!(&rec.take()[..], [Command::SetFlags { message, .. }] if *message == id));
    view.read_with(cx, |v, _| assert!(v.state.selected().unwrap().flags.seen));
    cx.simulate_keystrokes("down");
    cx.executor().advance_clock(READ_DELAY);
    cx.run_until_parked();
    assert!(rec.take().is_empty());
}

fn scroll_up_by(cx: &mut VisualTestContext, selector: &'static str, pixels: f32) {
    let position = center(cx, selector);
    let delta = gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-pixels)));
    cx.simulate_event(gpui::ScrollEvent { position, delta, ..Default::default() });
    cx.run_until_parked();
}

/// APPFLOWS-4: the folder list and snooze times sit above the text, so after scrolling
/// down they were drawn far above the screen.
#[gpui::test]
fn move_and_snooze_scroll_a_long_mail_back_up_to_their_list(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_resize(gpui::size(px(1200.), px(700.)));
    let mut long = b"From: Anna <anna@example.be>\r\nSubject: Long\r\n\r\n".to_vec();
    long.extend((0..200).flat_map(|i| format!("line {i}\r\n").into_bytes()));
    open_first_with_body(&view, cx, &long);
    for (open, list) in [("m", "move-to-Archive/2026"), ("b", "snooze-menu"), ("menu", "move-to-Archive/2026")] {
        scroll_up_by(cx, "reading", 2000.);
        if open == "menu" {
            right_click(cx, "message-0");
            pick(cx, "menu-move");
        } else {
            cx.simulate_keystrokes(open);
            cx.run_until_parked();
        }
        let pane = cx.debug_bounds("reading").unwrap();
        let shown = cx.debug_bounds(list).expect("drawn");
        assert!(shown.top() >= pane.top() && shown.top() < pane.bottom(), "{open}: {shown:?} in {pane:?}");
        cx.simulate_keystrokes("escape");
    }
}
