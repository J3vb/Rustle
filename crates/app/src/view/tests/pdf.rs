//! PDF attachments: small pages in the mail, and one page big over the window.

use super::*;

/// The first mail, open, with a PDF of two pages attached.
fn open_pdf_mail(cx: &mut TestAppContext) -> (Entity<MailView>, &mut VisualTestContext, MessageId) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, &raw_with_pdf()).unwrap());
    click(cx, "message-0");
    (view, cx, id)
}

#[gpui::test]
fn two_pdf_previews_read_and_parse_the_message_only_once(cx: &mut TestAppContext) {
    use rustle_domain::{OutgoingAttachment, OutgoingDraft};

    use super::pdf_preview::{PDF_BODY_PARSES, PDF_BODY_READS};

    let pdf = |name: &str, sizes: &[(u32, u32)]| OutgoingAttachment {
        filename: name.into(),
        mime: "application/pdf".into(),
        data: crate::pdf::tests::pdf_with_sizes(sizes),
    };
    let files = [pdf("one.pdf", &[(400, 200)]), pdf("two.pdf", &[(400, 200); 2])];
    let draft = OutgoingDraft::default();
    let raw = rustle_protocol::smtp::compose_draft("Anna", "anna@example.be", &draft, &files, "plans").unwrap();
    let (view, cx) = open(cx);
    let counts = || (PDF_BODY_READS.get(), PDF_BODY_PARSES.get());
    let (reads, parses) = counts();
    let id = open_first_with_body(&view, cx, &raw);
    view.read_with(cx, |v, _| {
        assert!(matches!(v.pdfs.get(&(id, 0)), Some(PdfView::Ready { total: 1, .. })));
        assert!(matches!(v.pdfs.get(&(id, 1)), Some(PdfView::Ready { total: 2, .. })));
    });
    assert_eq!(counts(), (reads + 1, parses + 1));
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(counts(), (reads + 1, parses + 1), "redrawing reuses the finished previews");
}

/// Jeroen: "the PDF previews are full size. Can they be a tiny small preview that
/// if I want to check them out, I can click on them so they show up bigger?"
#[gpui::test]
fn pdf_pages_are_small_and_side_by_side(cx: &mut TestAppContext) {
    let (_view, cx, _) = open_pdf_mail(cx);
    let first = cx.debug_bounds("pdf-0-page-0").expect("first page drawn");
    let second = cx.debug_bounds("pdf-0-page-1").expect("second page drawn");
    assert_eq!(f32::from(first.size.width), PDF_THUMB_W + 2.);
    assert!(f32::from(first.size.height) < 260., "a small picture, not a full page: {first:?}");
    assert_eq!(first.top(), second.top(), "the pages are next to each other");
    assert!(second.left() > first.right());
    assert!(cx.debug_bounds("pdf-big").is_none(), "nothing is shown big before a click");
}

#[gpui::test]
fn a_click_on_a_page_shows_it_big_and_esc_closes_it(cx: &mut TestAppContext) {
    let (view, cx, id) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-1");
    assert_eq!(
        view.read_with(cx, |v, _| v.pdf_big),
        Some(pdf_big::PdfBig { message: id, attachment: 0, page: 1, zoom: Default::default() })
    );
    let page = cx.debug_bounds("pdf-big-page").expect("the page is drawn big");
    assert_eq!(f32::from(page.size.width), PDF_PAGE_W + 2.);
    assert!(page.size.height > page.size.width, "an upright page at its full size: {page:?}");
    assert_eq!(drawn(cx, &["pdf-big-previous", "pdf-big-next"]), ["pdf-big-previous"], "page 2 of 2 is the last");

    click(cx, "pdf-big-previous");
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big.unwrap().page), 0);
    assert_eq!(drawn(cx, &["pdf-big-previous", "pdf-big-next"]), ["pdf-big-next"]);
    click(cx, "pdf-big-next");
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big.unwrap().page), 1);

    // A click on the page itself keeps it open.
    click(cx, "pdf-big-page");
    assert!(cx.debug_bounds("pdf-big").is_some());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pdf-big").is_none(), "Esc closes the big page");
    assert_eq!(view.read_with(cx, |v, _| v.state.selected().map(|m| m.id)), Some(id), "and nothing else");
}

#[gpui::test]
fn a_click_beside_the_page_or_on_close_closes_it(cx: &mut TestAppContext) {
    let (view, cx, _) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-0");
    let (all, page) = (cx.debug_bounds("pdf-big").unwrap(), cx.debug_bounds("pdf-big-page").unwrap());
    assert!(page.left() - all.left() > px(40.), "there is room beside the page");
    cx.simulate_click(gpui::point(all.left() + px(20.), page.center().y), Modifiers::none());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);

    click(cx, "pdf-0-page-0");
    click(cx, "pdf-big-close");
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
    assert!(cx.debug_bounds("pdf-0-page-0").is_some(), "the small pages are still there");
}

#[gpui::test]
fn the_big_page_goes_away_with_its_mail(cx: &mut TestAppContext) {
    let (view, cx, _) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-0");
    assert!(view.read_with(cx, |v, _| v.pdf_big.is_some()));
    view.update(cx, |v, cx| {
        v.state.select_message(1);
        v.after_selection(None, cx);
    });
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
    assert!(cx.debug_bounds("pdf-big").is_none());
}

/// The web view of the original look lies on top of everything: it must be out of
/// sight while a PDF page is shown big.
#[gpui::test]
fn a_big_page_covers_the_mail(cx: &mut TestAppContext) {
    let (view, cx, id) = open_pdf_mail(cx);
    assert!(!view.read_with(cx, |v, _| v.page_is_covered(id)));
    click(cx, "pdf-0-page-0");
    assert!(view.read_with(cx, |v, _| v.page_is_covered(id)));
}

/// Review: with a page shown big, the keys still worked on the mail hidden under it.
#[gpui::test]
fn while_a_page_is_big_the_keys_are_for_the_page_only(cx: &mut TestAppContext) {
    let (view, cx, id) = open_pdf_mail(cx);
    let rec_before = view.read_with(cx, |v, _| v.state.messages.len());
    click(cx, "pdf-0-page-0");

    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big.unwrap().page), 1, "→ is the next page");
    cx.simulate_keystrokes("right");
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big.unwrap().page), 1, "the last page stays");
    cx.simulate_keystrokes("left");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big.unwrap().page), 0, "← is the page before");

    // Delete, archive, flag, read, reply, another mail, another screen: nothing happens.
    cx.simulate_keystrokes("delete a f u ctrl-r down ctrl-2 m");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), rec_before, "no mail was deleted");
        let open = v.state.selected().unwrap();
        assert_eq!(open.id, id, "the same mail is open");
        assert!(!open.flags.flagged && v.compose.is_none() && !v.move_menu && v.screen == Screen::Mail);
        assert_eq!(v.pdf_big.map(|big| big.page), Some(0), "and the page is still shown");
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    assert_ne!(view.read_with(cx, |v, _| v.state.selected().unwrap().id), id, "the keys are back with the mail list");
}

/// Review: the big page stayed on top of the calendar or of a reply being written.
#[gpui::test]
fn the_big_page_closes_when_the_window_shows_something_else(cx: &mut TestAppContext) {
    let (view, cx, _) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-0");
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
    assert!(cx.debug_bounds("pdf-big").is_none());

    view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
    cx.run_until_parked();
    click(cx, "pdf-0-page-0");
    view.update(cx, |v, cx| v.start_compose(ComposeKind::Reply, cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
    assert!(view.read_with(cx, |v, _| v.compose.is_some()));
    assert!(cx.debug_bounds("pdf-big").is_none(), "nothing lies over the reply");
}

/// Review: when the calendar or a reply took the place of the mail, the keyboard went
/// to the mail list hidden behind it, and typing there ran mail keys.
#[gpui::test]
fn when_the_big_page_gives_way_the_keyboard_goes_to_what_is_shown(cx: &mut TestAppContext) {
    let (view, cx, id) = open_pdf_mail(cx);
    let mails = view.read_with(cx, |v, _| v.state.messages.len());
    let mail_keys = view.read_with(cx, |v, _| v.focus.clone());

    click(cx, "pdf-0-page-0");
    view.update(cx, |v, cx| v.show_screen(Screen::Calendar, cx));
    cx.run_until_parked();
    let calendar = view.read_with(cx, |v, cx| v.calendar.read(cx).focus_handle(cx));
    assert!(cx.update(|window, _| calendar.is_focused(window)), "the calendar has the keyboard");
    assert!(!cx.update(|window, _| mail_keys.is_focused(window)));

    view.update(cx, |v, cx| v.show_screen(Screen::Mail, cx));
    cx.run_until_parked();
    click(cx, "pdf-0-page-0");
    view.update(cx, |v, cx| v.start_compose(ComposeKind::Reply, cx));
    cx.run_until_parked();
    assert!(!cx.update(|window, _| mail_keys.is_focused(window)), "the reply has the keyboard");
    cx.simulate_keystrokes("delete a f");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), mails, "typing in the reply deletes no mail");
        assert!(v.compose.is_some());
        assert!(!v.state.messages.iter().find(|m| m.id == id).unwrap().flags.flagged);
    });
}

/// When the mail itself goes away under the big page, the keyboard is back with the list.
#[gpui::test]
fn when_the_mail_of_the_big_page_goes_the_keyboard_is_back_with_the_list(cx: &mut TestAppContext) {
    let (view, cx, _) = open_pdf_mail(cx);
    let mail_keys = view.read_with(cx, |v, _| v.focus.clone());
    click(cx, "pdf-0-page-0");
    assert!(!cx.update(|window, _| mail_keys.is_focused(window)), "the page has the keyboard");
    view.update(cx, |v, cx| {
        v.state.body = BodyView::Nothing;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
    assert!(cx.update(|window, _| mail_keys.is_focused(window)));
}

/// Review: if something hands the keyboard back to the mail while the page is still
/// big (a dialog that closes), the mail keys must not work under the page.
#[gpui::test]
fn the_keyboard_stays_with_the_big_page_when_a_dialog_closes(cx: &mut TestAppContext) {
    let (view, cx, id) = open_pdf_mail(cx);
    let mails = view.read_with(cx, |v, _| v.state.messages.len());
    click(cx, "pdf-0-page-0");
    view.update(cx, |v, cx| v.close_folder_dialog(cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("delete a f");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), mails, "no mail was deleted");
        assert_eq!(v.state.selected().unwrap().id, id);
        assert!(v.pdf_big.is_some(), "the page is still shown");
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None, "and Esc still closes it");
}

/// Review: in a narrow window the edges of the page fell outside it.
#[gpui::test]
fn in_a_narrow_window_the_big_page_is_made_to_fit(cx: &mut TestAppContext) {
    let (_view, cx, _) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-0");
    let full = cx.debug_bounds("pdf-big-page").unwrap();
    cx.simulate_resize(gpui::size(px(420.), px(600.)));
    cx.run_until_parked();
    let all = cx.debug_bounds("pdf-big").unwrap();
    let page = cx.debug_bounds("pdf-big-page").expect("still shown");
    assert!(page.left() >= all.left() && page.right() <= all.right(), "{page:?} in {all:?}");
    assert!(page.size.width < full.size.width);
    let ratio = |b: gpui::Bounds<gpui::Pixels>| f32::from(b.size.height) / f32::from(b.size.width);
    assert!((ratio(page) - ratio(full)).abs() < 0.02, "the page keeps its shape");
    for name in ["pdf-big-open", "pdf-big-close"] {
        let b = cx.debug_bounds(name).unwrap();
        assert!(b.right() <= all.right(), "{name} stays in the window");
    }
}

fn wheel_over_page(cx: &mut VisualTestContext, control: bool, shift: bool, lines: (f32, f32)) {
    let all = cx.debug_bounds("pdf-big").unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: all.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(lines.0, lines.1)),
        modifiers: gpui::Modifiers { control, shift, ..Default::default() },
        ..Default::default()
    });
    cx.run_until_parked();
}

fn page_bounds(cx: &mut VisualTestContext) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds("pdf-big-page").expect("the big page is drawn")
}

/// The width of the picture, without the border around it.
fn page_width(cx: &mut VisualTestContext) -> f32 {
    f32::from(page_bounds(cx).size.width) - 2.
}

/// Jeroen: with the PDF open in the app, scrolling should also zoom it.
#[gpui::test]
fn ctrl_and_the_wheel_zoom_the_big_page(cx: &mut TestAppContext) {
    let (view, cx, _) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-0");
    let full = page_width(cx);
    let top = page_bounds(cx).top();

    wheel_over_page(cx, true, false, (0., 3.));
    assert!((page_width(cx) - full * 1.1).abs() < 1., "one notch up is one step bigger");
    wheel_over_page(cx, true, false, (0., -3.));
    wheel_over_page(cx, true, false, (0., -3.));
    assert!((page_width(cx) - full * 0.9).abs() < 1.);
    cx.simulate_keystrokes("ctrl-0");
    assert_eq!(page_width(cx), full);

    wheel_over_page(cx, false, false, (0., -3.));
    assert_eq!(page_width(cx), full, "the wheel alone does not zoom");
    assert!(page_bounds(cx).top() < top, "it scrolls");

    cx.simulate_keystrokes("ctrl-= ctrl-+");
    assert!((page_width(cx) - full * 1.2).abs() < 1., "the keys zoom too");
    view.read_with(cx, |v, _| assert_eq!(v.zoom.percent(), 100, "the mail under it is left alone"));
    click(cx, "pdf-big-next");
    assert!((page_width(cx) - full * 1.2).abs() < 1., "the next page keeps the zoom");
    assert_eq!(page_bounds(cx).top(), top, "and starts at its top");
    cx.simulate_keystrokes("escape");
    click(cx, "pdf-0-page-0");
    assert_eq!(page_width(cx), full, "opened again, it is back to normal");
}

#[gpui::test]
fn a_page_zoomed_wider_than_the_window_can_be_scrolled_sideways(cx: &mut TestAppContext) {
    let (_view, cx, _) = open_pdf_mail(cx);
    click(cx, "pdf-0-page-0");
    for _ in 0..20 {
        cx.simulate_keystrokes("ctrl-=");
    }
    let all = cx.debug_bounds("pdf-big").unwrap();
    assert!(page_bounds(cx).size.width > all.size.width, "wider than the window");

    // Shift and the wheel arrive from Windows as a sideways scroll.
    wheel_over_page(cx, false, true, (1000., 0.));
    assert_eq!(page_bounds(cx).left(), all.left() + px(16.), "the left edge can be reached");
    wheel_over_page(cx, false, true, (-1000., 0.));
    assert_eq!(page_bounds(cx).right(), all.right() - px(16.), "and the right edge");
}

/// Found by CI on Windows, where Rustle draws its own title bar: the strip that
/// moves the window lay over the Previous and Close buttons of the big page.
#[gpui::test]
fn the_big_page_buttons_work_under_rustles_own_title_bar(cx: &mut TestAppContext) {
    let (view, cx, id) = open_pdf_mail(cx);
    view.update(cx, |v, cx| {
        v.own_title_bar = true;
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "pdf-0-page-1");
    let bar = cx.debug_bounds("title-bar").unwrap();
    let all = cx.debug_bounds("pdf-big").unwrap();
    assert!(all.top() >= bar.bottom(), "the big page starts under the top row: {all:?}");
    click(cx, "pdf-big-previous");
    assert_eq!(
        view.read_with(cx, |v, _| v.pdf_big),
        Some(pdf_big::PdfBig { message: id, attachment: 0, page: 0, zoom: Default::default() })
    );
    click(cx, "pdf-big-close");
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), None);
}

/// Jeroen: "need to also make sure the .pdf are not virusses". A PDF the virus
/// check flags is not drawn and has no open button: only a red warning.
#[gpui::test]
fn a_flagged_pdf_shows_a_warning_instead_of_pages(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    let mut raw = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe invoice.\r\n--b\r\nContent-Type: application/pdf; name=\"invoice.pdf\"\r\nContent-Disposition: attachment; filename=\"invoice.pdf\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
    raw.extend(crate::scan::tests::eicar());
    raw.extend_from_slice(b"\r\n--b--\r\n");
    view.read_with(cx, |v, _| v.state.store().save_body(id, &raw).unwrap());
    click(cx, "message-0");
    assert!(cx.debug_bounds("pdf-flagged-0").is_some(), "the warning is shown");
    assert!(cx.debug_bounds("pdf-0-page-0").is_none(), "nothing is drawn");
    assert!(cx.debug_bounds("open-pdf-0").is_none(), "no button to open it");
    view.read_with(cx, |v, _| assert!(matches!(v.pdfs.get(&(id, 0)), Some(PdfView::Flagged(_)))));

    // Its chip is refused straight away, before anything is saved.
    click(cx, "attachment-0");
    view.read_with(cx, |v, _| {
        assert!(
            matches!(&v.state.status, Status::Error(m) if m.contains("\"invoice.pdf\" is dangerous")),
            "{:?}",
            v.state.status
        )
    });
}

#[gpui::test]
fn no_pdf_preview_for_mail_in_junk(cx: &mut TestAppContext) {
    let (store, _, _, junk) = store_with_archive_and_junk();
    let (view, _rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        v.state.select_folder(junk);
        cx.notify();
    });
    cx.run_until_parked();
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(id, &raw_with_pdf()).unwrap();
    click(cx, "message-0");
    assert!(cx.debug_bounds("attachment-0").is_some(), "attachment chip is still offered");
    assert!(cx.debug_bounds("pdf-0-page-0").is_none(), "Junk PDF is not auto-rendered");
    view.read_with(cx, |v, _| assert!(v.pdfs.is_empty()));
}

/// Review finding: with a page left out, the note named pages that were not shown.
#[test]
fn the_note_names_the_pages_that_are_shown() {
    let shown = |numbers: &[usize]| -> Vec<PdfShown> {
        numbers
            .iter()
            .map(|&number| PdfShown {
                image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, Vec::new())),
                width: 640.,
                height: 900.,
                number,
            })
            .collect()
    };
    use super::pdf_preview::pages_shown;
    assert_eq!(pages_shown(&shown(&[1, 2]), 2), None, "all pages");
    assert_eq!(pages_shown(&shown(&[1, 2, 3, 4, 5]), 9).as_deref(), Some("Pages 1–5"));
    assert_eq!(pages_shown(&shown(&[2, 3, 4, 5, 6]), 7).as_deref(), Some("Pages 2, 3, 4, 5 and 6"));
    assert_eq!(pages_shown(&shown(&[1, 3]), 3).as_deref(), Some("Pages 1 and 3"));
    assert_eq!(pages_shown(&shown(&[2]), 2).as_deref(), Some("Page 2"));
}

/// Review finding: a stopped preview from an earlier visit to a mail replaced the
/// new one. Only the run a slot waits for may fill it.
#[test]
fn only_the_run_a_slot_waits_for_may_fill_it() {
    let old = crate::pdf::worker::Cancel::new();
    let old_flag = old.0.clone();
    drop(old);
    let new = crate::pdf::worker::Cancel::new();
    let new_flag = new.0.clone();
    let slot = PdfView::Loading(new);
    assert!(!slot.waits_for(&old_flag), "the stopped run is turned away");
    assert!(slot.waits_for(&new_flag));
    assert!(!PdfView::Failed("x".into()).waits_for(&new_flag), "a finished slot takes nothing more");
}
