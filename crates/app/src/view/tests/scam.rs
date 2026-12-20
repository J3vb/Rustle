//! The scam warning: shown for a mail the checks flag, hidden by "Not a scam",
//! and Move to Junk moves only that mail.

use super::*;

fn scam_mail() -> String {
    "From: Bank <alerts@bank.example>\r\nSubject: Subject 30\r\n\
     Authentication-Results: mx.example.org; spf=fail smtp.mailfrom=evil.example; dkim=none; dmarc=fail header.from=bank.example\r\n\
     Content-Type: text/html\r\n\r\n\
     <p>Confirm at <a href=\"https://bank-login.example/x\">www.bank.example</a></p>\r\n"
        .into()
}

fn moves(rec: &crate::link::Recorder) -> Vec<Command> {
    rec.take().into_iter().filter(|c| matches!(c, Command::Move { .. })).collect()
}

#[gpui::test]
fn a_flagged_mail_shows_every_reason_until_not_a_scam(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = open_first_with_body(&view, cx, scam_mail().as_bytes());
    assert!(cx.debug_bounds("scam-banner").is_some());
    let signs = view.read_with(cx, |v, _| match &v.state.body {
        BodyView::Ready(_, body) => body.scam.len(),
        _ => 0,
    });
    assert_eq!(signs, 2, "the failed sender check and the link");
    assert!(cx.debug_bounds("scam-junk").is_none(), "this account has no Junk folder");

    let at = center(cx, "scam-not");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("scam-banner").is_none());
    assert!(moves(&rec).is_empty());
    view.read_with(cx, |v, _| assert!(v.scam_dismissed.borrow().contains(&id)));
    double_click(cx, "message-0");
    let mut windows = own_windows(&view, cx);
    let (_, reader, own) = &mut windows[0];
    reader.read_with(own, |v, _| assert!(v.scam_dismissed.borrow().contains(&id)));
    assert!(own.debug_bounds("scam-banner").is_none());
}

#[gpui::test]
fn move_to_junk_moves_only_this_mail(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    let id = open_first_with_body(&view, cx, scam_mail().as_bytes());
    let at = center(cx, "scam-junk");
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(moves(&rec), vec![Command::Move { messages: vec![id], to: junk }]);
    view.read_with(cx, |v, _| assert!(v.state.messages.iter().all(|m| m.id != id), "it left the list"));
}

#[gpui::test]
fn a_clean_mail_gets_no_banner(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let raw = "From: Bank <alerts@bank.example>\r\nSubject: Subject 30\r\nContent-Type: text/html\r\n\r\n\
               <p>See <a href=\"https://www.bank.example/x\">www.bank.example</a></p>\r\n";
    open_first_with_body(&view, cx, raw.as_bytes());
    assert!(cx.debug_bounds("body").is_some());
    assert!(cx.debug_bounds("scam-banner").is_none());
}

#[test]
fn own_mail_never_gets_the_warning() {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    store.upsert_messages(sent, &[sent_headers()]).unwrap();
    let mut s = crate::state::MailState::new(store);
    s.select_folder(sent);
    let id = s.messages[0].id;
    assert!(!s.warns_about_scam(id));
    assert_eq!(s.scam_junk_target(id), None);
    assert!(s.scam_to_junk(id).is_empty());
}

fn sent_headers() -> MessageHeaders {
    MessageHeaders {
        uid: 1,
        subject: "Mine".into(),
        from: Some(Address { name: None, email: "me@telenet.be".into() }),
        to: vec![Address { name: None, email: "anna@example.be".into() }],
        cc: Vec::new(),
        date: 1_797_000_000,
        flags: Flags::default(),
        size: 100,
        message_id_header: None,
        has_attachments: false,
        references: Vec::new(),
    }
}
