//! Every picture passes a virus check before it is drawn.

use gpui::TestAppContext;

use super::super::picture_check::Check;
use super::*;

/// A mail with one attached "picture" that is the EICAR test file.
fn flagged_picture_mail() -> Vec<u8> {
    let mut raw = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe photo.\r\n--b\r\nContent-Type: image/png; name=\"photo.png\"\r\nContent-Disposition: attachment; filename=\"photo.png\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
    raw.extend(crate::scan::tests::eicar());
    raw.extend_from_slice(b"\r\n--b--\r\n");
    raw
}

/// Coordinator, after PR 102: picture previews get the virus check too. A
/// flagged picture is never drawn, and its chip refuses to save or open it.
#[gpui::test]
fn a_flagged_picture_is_not_drawn_and_its_chip_refuses(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, &flagged_picture_mail()).unwrap());
    click(cx, "message-0");
    let key = crate::state::attachment_key(0);
    view.read_with(cx, |v, _| {
        assert!(v.state.pictures.contains_key(&key), "the mail has the picture");
        // Windows Security or Rustle's own EICAR check, whichever answers first.
        assert!(matches!(v.picture_checks.get(&key), Some((_, Check::Refused(Some(_))))), "flagged");
        assert!(!v.pictures.contains_key(&key), "not drawn");
        assert!(v.flagged_by(id, 0).is_some());
    });
    assert!(cx.debug_bounds("attachment-preview-0").is_none(), "no preview");
    click(cx, "attachment-0");
    view.read_with(cx, |v, _| {
        assert!(
            matches!(&v.state.status, Status::Error(m) if m.contains("\"photo.png\" is dangerous")),
            "{:?}",
            v.state.status
        )
    });
}

/// A check answers only for the bytes it looked at: another mail's picture
/// under the same key is not allowed by it.
#[gpui::test]
fn a_check_answers_only_for_the_bytes_it_checked(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, &flagged_picture_mail()).unwrap());
    click(cx, "message-0");
    let key = crate::state::attachment_key(0);
    view.update(cx, |v, _| {
        assert!(!v.picture_allowed(&key));
        v.picture_checks.insert(key.clone(), (Arc::new(b"other bytes".to_vec()), Check::Allowed));
        assert!(!v.picture_allowed(&key), "a check of other bytes does not count");
        assert_eq!(v.flagged_by(id, 0), None);
    });
}

/// The picture of an attachment is checked and then drawn when it is clean.
#[gpui::test]
fn a_clean_picture_is_drawn_after_its_check(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_PHOTO).unwrap());
    click(cx, "message-0");
    let key = crate::state::attachment_key(0);
    view.read_with(cx, |v, _| {
        assert_eq!(v.picture_checks.get(&key).map(|(_, c)| c.clone()), Some(Check::Allowed));
        assert!(v.pictures.contains_key(&key));
    });
    assert!(cx.debug_bounds("attachment-preview-0").is_some());
}

/// Review finding: a check the scanner did not answer hid the picture for good.
/// It is checked again a little later.
#[gpui::test]
fn a_picture_whose_check_did_not_finish_is_checked_again(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_PHOTO).unwrap());
    click(cx, "message-0");
    let key = crate::state::attachment_key(0);
    view.update(cx, |v, cx| {
        let data = v.state.pictures[&key].data.clone();
        v.picture_checks.insert(key.clone(), (data.clone(), Check::Refused(None)));
        v.pictures.clear();
        v.retry_picture_later(key.clone(), data, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert!(!v.picture_allowed(&key), "not before the wait"));
    cx.executor().advance_clock(std::time::Duration::from_secs(11));
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.picture_allowed(&key), "checked again");
        assert!(v.pictures.contains_key(&key), "and drawn");
    });
}

/// Review finding: a picture skipped because its mail was left stayed "being
/// checked" for good when the next mail showed the same picture.
#[gpui::test]
fn a_skipped_picture_is_checked_again(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_PHOTO).unwrap());
    click(cx, "message-0");
    let key = crate::state::attachment_key(0);
    view.update(cx, |v, cx| {
        let data = v.state.pictures[&key].data.clone();
        v.picture_checks.insert(key.clone(), (data.clone(), Check::Running));
        v.pictures.clear();
        v.picture_answered((key.clone(), data, None), cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.picture_allowed(&key), "queued and checked again");
        assert!(v.pictures.contains_key(&key));
    });
}
