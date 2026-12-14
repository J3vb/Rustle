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
    assert_eq!(view.read_with(cx, |v, _| v.pdf_big), Some(PdfBig { message: id, attachment: 0, page: 1 }));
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
