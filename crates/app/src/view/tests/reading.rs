//! Reading a mail: text, attachments, previews, downloads, read marks, updates.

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
fn title_bar_shows_the_app_icon(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    let icon = cx.debug_bounds("app-icon").expect("icon drawn");
    assert_eq!(f32::from(icon.size.width), 18.0);
    let size = imagesize::blob_size(include_bytes!("../../../../../assets/icons/rustle-icon-32.png")).unwrap();
    assert_eq!((size.width, size.height), (32, 32));
}

/// Asked for: auto-update that asks before downloading.
#[gpui::test]
fn update_downloads_only_when_clicked_then_offers_restart(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    assert!(cx.debug_bounds("update").is_none(), "nothing shown while up to date");
    rec.events.try_send(Event::UpdateAvailable { version: "0.2.0".into() }).unwrap();
    cx.run_until_parked();
    assert!(rec.take().is_empty(), "nothing downloads by itself");
    let button = center(cx, "update");
    cx.simulate_click(button, Modifiers::none());
    assert_eq!(rec.take(), vec![Command::DownloadUpdate]);
    view.read_with(cx, |v, _| assert_eq!(v.state.update, crate::state::Update::Downloading("0.2.0".into())));
    cx.simulate_click(button, Modifiers::none());
    assert!(rec.take().is_empty(), "no second download while one runs");
    rec.events.try_send(Event::UpdateFailed { error: "HTTP 503".into() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.update, crate::state::Update::Available("0.2.0".into()), "can try again");
        assert!(matches!(&v.state.status, Status::Error(e) if e.contains("503")));
    });
    let path = std::path::PathBuf::from("rustle-0.2.0.exe");
    rec.events.try_send(Event::UpdateReady { version: "0.2.0".into(), path: path.clone() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.update, crate::state::Update::Ready { version: "0.2.0".into(), path })
    });
    // A later check must not take the restart button away.
    rec.events.try_send(Event::UpdateAvailable { version: "0.2.0".into() }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(matches!(v.state.update, crate::state::Update::Ready { .. })));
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

    // Play the engine's part on this thread.
    for cmd in rec.take() {
        match cmd {
            Command::FetchBody(id) => {
                rt.block_on(pool.fetch_body(id)).unwrap();
                rec.events.try_send(Event::BodyReady { message: id }).unwrap();
            }
            Command::SetFlags { message, change } => {
                let flags = rt.block_on(pool.set_flags(message, change)).unwrap();
                rec.events.try_send(Event::FlagsUpdated { message, flags }).unwrap();
            }
            other => panic!("unexpected command {other:?}"),
        }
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
