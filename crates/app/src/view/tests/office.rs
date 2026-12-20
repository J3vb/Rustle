//! Word and Excel attachments preview under the mail.

use super::*;
use crate::office::Preview;
use crate::office::tests::{sample_docx, sample_xlsx};
use crate::view::office::OfficeView;

fn raw_with_office() -> Vec<u8> {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let b64 = |d: &[u8]| {
        let mut out = String::new();
        for chunk in d.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
            for i in 0..4 {
                out.push(if i <= chunk.len() { ABC[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
            }
        }
        out
    };
    format!(
        "From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe offer.\r\n--b\r\nContent-Type: application/vnd.openxmlformats-officedocument.wordprocessingml.document; name=\"offer.docx\"\r\nContent-Disposition: attachment; filename=\"offer.docx\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--b\r\nContent-Type: application/octet-stream; name=\"budget.xlsx\"\r\nContent-Disposition: attachment; filename=\"budget.xlsx\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--b\r\nContent-Type: application/octet-stream; name=\"broken.docx\"\r\nContent-Disposition: attachment; filename=\"broken.docx\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--b--\r\n",
        b64(&sample_docx()),
        b64(&sample_xlsx()),
        b64(b"not a zip"),
    )
    .into_bytes()
}

/// Asked for: Word and Excel attachments show a preview in the app.
#[gpui::test]
fn word_and_excel_attachments_show_a_preview(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, &raw_with_office()).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("office-preview-0").is_some(), "Word preview drawn");
    assert!(cx.debug_bounds("open-office-0").is_some(), "open-in-Word button is there");
    assert!(cx.debug_bounds("office-preview-1").is_some(), "Excel preview drawn");
    assert!(cx.debug_bounds("office-sheet-1").is_some(), "the sheet has its own horizontal scroll area");
    assert!(cx.debug_bounds("office-preview-2").is_some(), "a broken file still gets its bar");
    view.read_with(cx, |v, _| {
        match v.office.get(&(id, 0)) {
            Some(OfficeView::Ready(Preview::Document { paragraphs, .. }, _)) => {
                assert_eq!(paragraphs[0], "Offer for shelves")
            }
            _ => panic!("Word preview not ready"),
        }
        match v.office.get(&(id, 1)) {
            Some(OfficeView::Ready(Preview::Sheet { name, .. }, _)) => assert_eq!(name, "Budget"),
            _ => panic!("Excel preview not ready"),
        }
        assert!(matches!(v.office.get(&(id, 2)), Some(OfficeView::Failed(_))));
    });
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(v.office.keys().all(|(m, _)| *m != id), "other mail forgets them"));
}

#[gpui::test]
fn scrolling_a_wide_excel_preview_brings_the_last_column_into_view(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = open_first_with_body(&view, cx, &raw_with_office());
    view.update(cx, |v, cx| {
        let Some(OfficeView::Ready(Preview::Sheet { rows, .. }, _)) = v.office.get_mut(&(id, 1)) else {
            panic!("Excel preview not ready");
        };
        *rows = vec![vec!["Value".into(); crate::office::MAX_COLS]];
        cx.notify();
    });
    cx.run_until_parked();
    let pane = cx.debug_bounds("reading").unwrap();
    let sheet = cx.debug_bounds("office-sheet-1").unwrap();
    if sheet.bottom() > pane.bottom() {
        cx.simulate_event(gpui::ScrollEvent {
            position: pane.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), pane.bottom() - sheet.bottom() - px(20.))),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    let sheet = cx.debug_bounds("office-sheet-1").unwrap();
    let row = cx.debug_bounds("office-row-1-0").unwrap();
    assert!(row.right() > sheet.right());
    cx.simulate_event(gpui::ScrollEvent {
        position: sheet.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(-row.size.width, px(0.))),
        ..Default::default()
    });
    cx.run_until_parked();
    let moved = cx.debug_bounds("office-row-1-0").unwrap();
    assert!(moved.left() < row.left());
    assert!(moved.right() <= sheet.right() + px(1.), "{moved:?} in {sheet:?}");
}

/// Review: mail in Junk is not read by itself, so its files get no preview either.
#[gpui::test]
fn no_preview_for_mail_in_junk(cx: &mut TestAppContext) {
    let (store, _, _, junk) = store_with_archive_and_junk();
    let (view, _rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| {
        v.state.select_folder(junk);
        cx.notify();
    });
    cx.run_until_parked();
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    store.save_body(id, &raw_with_office()).unwrap();
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("attachment-0").is_some(), "the file is there to open");
    assert!(cx.debug_bounds("office-preview-0").is_none());
    view.read_with(cx, |v, _| assert!(v.office.is_empty()));
}

/// Security first: a Word file the virus check flags is not read, has no open button
/// and its chip refuses to open it, as for PDFs.
#[gpui::test]
fn a_flagged_office_file_shows_a_warning_instead_of_text(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    let mut raw = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe offer.\r\n--b\r\nContent-Type: application/octet-stream; name=\"offer.docx\"\r\nContent-Disposition: attachment; filename=\"offer.docx\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
    raw.extend(crate::scan::tests::eicar());
    raw.extend_from_slice(b"\r\n--b--\r\n");
    view.read_with(cx, |v, _| v.state.store().save_body(id, &raw).unwrap());
    click(cx, "message-0");
    cx.run_until_parked();
    assert!(cx.debug_bounds("pdf-flagged-0").is_some(), "the warning is shown");
    assert!(cx.debug_bounds("open-office-0").is_none(), "no button to open it");
    view.read_with(cx, |v, _| assert!(matches!(v.office.get(&(id, 0)), Some(OfficeView::Flagged(_)))));
    click(cx, "attachment-0");
    view.read_with(cx, |v, _| {
        assert!(
            matches!(&v.state.status, Status::Error(m) if m.contains("\"offer.docx\" is dangerous")),
            "{:?}",
            v.state.status
        )
    });
}
