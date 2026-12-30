//! Writing mail: send, suggestions, attachments, reply, forward, failed sends.

use super::*;

#[gpui::test]
fn write_and_send_a_new_message(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let new = center(cx, "new-message");
    cx.simulate_click(new, Modifiers::none());
    assert!(compose_of(&view, cx).is_some());
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Hi");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Hello");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("there, see you");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.to, vec!["anna@example.be"]);
            assert_eq!(draft.subject, "Hi");
            assert_eq!(draft.body, "Hello\nthere, see you");
            assert_eq!(draft.replying_to, None);
        }
        other => panic!("{other:?}"),
    }
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    assert!(compose_of(&view, cx).is_none(), "compose closes once the mail is in the outbox");
}

#[gpui::test]
fn recipients_are_suggested_from_contacts_and_mail(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    store.upsert_contact(acc, "card-1", "e", "Bart Peeters", &["bart@example.net".into()]).unwrap();
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("ctrl-n");
    let compose = compose_of(&view, cx).unwrap();
    cx.simulate_input("b");
    assert!(cx.debug_bounds("suggestions").is_none(), "one letter is not enough");
    cx.simulate_input("ar");
    assert!(cx.debug_bounds("suggestion-0").is_some());
    cx.simulate_keystrokes("enter");
    assert_eq!(compose.read_with(cx, |c, cx| c.fields(cx).0), "Bart Peeters <bart@example.net>, ");
    assert!(cx.debug_bounds("suggestions").is_none());

    cx.simulate_input("ann");
    assert_eq!(compose.read_with(cx, |c, _| c.suggestions.len()), 1, "Anna, from received mail");
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("suggestions").is_none());
    assert!(compose_of(&view, cx).is_some(), "escape only closed the list");
    cx.simulate_input("a");
    let at = center(cx, "suggestion-0");
    cx.simulate_click(at, Modifiers::none());
    cx.simulate_keystrokes("tab tab");
    cx.simulate_input("Plans");
    cx.simulate_keystrokes("ctrl-enter");
    let state = compose.read_with(cx, |c, cx| (c.fields(cx), c.error.clone()));
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.to, vec!["Bart Peeters <bart@example.net>", "Anna <anna@example.be>"]);
            assert_eq!(draft.subject, "Plans");
        }
        other => panic!("{other:?} {state:?}"),
    }
}

/// Test report: compose had no way to attach a file.
#[gpui::test]
fn attached_files_go_out_with_the_message(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("plan.pdf"), dir.path().join("photo.jpg"));
    std::fs::write(&a, b"%PDF").unwrap();
    std::fs::write(&b, vec![0u8; 3000]).unwrap();
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let new = center(cx, "new-message");
    cx.simulate_click(new, Modifiers::none());
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.add_files([a.clone(), b.clone(), a.clone(), dir.path().to_path_buf()], cx));
    cx.run_until_parked();
    assert_eq!(compose.read_with(cx, |c, _| c.files()), [a.clone(), b.clone()], "no doubles, no folders");
    assert!(cx.debug_bounds("compose-file-1").is_some(), "chips are shown");
    assert!(cx.debug_bounds("compose-attach").is_some(), "attach button is shown");
    let remove = center(cx, "compose-remove-file-1");
    cx.simulate_click(remove, Modifiers::none());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.files, [a]),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn typing_in_compose_does_not_trigger_mail_shortcuts(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    rec.take();
    let before = view.read_with(cx, |v, _| (v.state.selected_message, v.state.selected().unwrap().flags));
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("ufjk");
    cx.simulate_keystrokes("tab tab tab");
    cx.simulate_input("ufjk");
    let after = view.read_with(cx, |v, _| (v.state.selected_message, v.state.selected().unwrap().flags));
    assert_eq!(before, after);
    assert!(rec.take().is_empty());
    let (to, _, _, body) = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.fields(cx));
    assert_eq!((to.as_str(), body.as_str()), ("ufjk", "ufjk"));
}

#[gpui::test]
fn reply_quotes_and_threads(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    cx.simulate_keystrokes("down");
    rec.take();
    cx.simulate_keystrokes("ctrl-r");
    let compose = compose_of(&view, cx).expect("reply opened");
    let (to, _, subject, body) = compose.read_with(cx, |c, cx| c.fields(cx));
    assert_eq!(to, "Anna <anna@example.be>");
    assert_eq!(subject, "Re: Subject 30");
    assert!(body.contains("> See attached."), "{body}");
    cx.simulate_input("Thanks!");
    let body = compose.read_with(cx, |c, cx| c.fields(cx).3);
    assert!(body.starts_with("Thanks!\n\nOn "), "cursor starts above the quote: {body:?}");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.replying_to, Some(id)),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn forward_sends_attachments_along(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, RAW_WITH_ATTACHMENT).unwrap());
    cx.simulate_keystrokes("down");
    rec.take();
    let fwd = center(cx, "forward");
    cx.simulate_click(fwd, Modifiers::none());
    cx.simulate_input("bookkeeper@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert_eq!(draft.subject, "Fwd: Subject 30");
            assert_eq!(draft.attachments_from, Some(id));
            assert!(draft.body.contains("Forwarded message"));
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn failed_send_keeps_the_message_and_discard_asks_first(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_keystrokes("ctrl-enter");
    assert!(cx.debug_bounds("compose-error").is_some(), "no recipient is caught locally");
    assert!(rec.take().is_empty());
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("ctrl-enter");
    assert_eq!(rec.take().len(), 1);
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    let kept = rustle_engine::Kept::No;
    rec.events.try_send(Event::SendFailed { account, error: "smtp said no".into(), kept }).unwrap();
    cx.run_until_parked();
    let compose = compose_of(&view, cx).expect("still open");
    compose.read_with(cx, |c, _| {
        assert!(!c.busy);
        assert_eq!(c.error.as_deref(), Some("smtp said no"));
    });
    // The Discard button asks first, because there is text to lose.
    let discard = center(cx, "compose-discard");
    cx.simulate_click(discard, Modifiers::none());
    assert!(compose_of(&view, cx).is_some(), "the first click only asks");
    cx.simulate_click(discard, Modifiers::none());
    assert!(compose_of(&view, cx).is_none());
    view.read_with(cx, |v, _| assert!(v.state.store().list_drafts().unwrap().is_empty(), "nothing stays behind"));
}

/// Jeroen's ask of 16 Dec 2026: the write window's buttons sit in its top row
/// (design C), the writing tools above the text, and keys show on hover only.
#[gpui::test]
fn send_and_its_buttons_sit_in_the_top_row(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("See you.", cx));

    let top = |name: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(name).expect(name).origin.y;
    let subject_row = top("compose-from", cx);
    for name in ["compose-send", "compose-later", "compose-discard", "compose-close", "compose-pop-out"] {
        assert!(top(name, cx) < subject_row, "{name} is in the top row");
    }
    let tools = top("format-bar", cx);
    assert!(top("compose-attach", cx) >= tools && top("compose-templates", cx) >= tools, "with B, I, U above the text");

    // No key printed next to Send: it shows when the mouse is on the button.
    assert!(cx.debug_bounds("compose-tip").is_none());
    let send = center(cx, "compose-send");
    cx.simulate_mouse_move(send, None, Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cx.debug_bounds("compose-tip").is_some(), "Send and Ctrl+Enter show under the button");

    // The arrow beside Send opens Send later; Send itself sends.
    click(cx, "compose-later");
    assert!(cx.debug_bounds("compose-later-row").is_some());
    click(cx, "compose-later");
    assert!(cx.debug_bounds("compose-later-row").is_none());
    click(cx, "compose-send");
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));
}

#[gpui::test]
fn reply_and_forward_wait_for_the_original(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("down");
    for kind in [ComposeKind::Reply, ComposeKind::ReplyAll, ComposeKind::Forward] {
        view.update(cx, |v, cx| v.start_compose(kind, cx));
        assert!(compose_of(&view, cx).is_none());
    }
    let raw = b"From: Anna <anna@example.be>\r\nReply-To: team@example.be\r\nCc: b@example.be\r\n\r\nHi";
    view.update(cx, |v, cx| {
        v.state.store().save_body(v.state.selected().unwrap().id, raw).unwrap();
        v.start_compose(ComposeKind::ReplyAll, cx);
    });
    let editor = compose_of(&view, cx).unwrap();
    let (to, cc, _, body) = editor.read_with(cx, |c, cx| c.fields(cx));
    assert!(to.contains("team@example.be"));
    assert!(cc.contains("b@example.be"));
    assert!(body.contains("> Hi"));
}

#[gpui::test]
fn reply_keeps_an_external_senders_reply_to_even_when_it_is_my_alias(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let alias = Address { name: None, email: "team@example.org".into() };
    store.set_aliases(account, &[alias]).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    view.update(cx, |v, cx| {
        let row = v.state.selected_message.unwrap();
        v.state.messages[row].to.push(Address { name: None, email: "other@example.org".into() });
        let raw = b"From: Anna <anna@example.be>\r\nReply-To: team@example.org\r\n\
                    To: me@telenet.be, other@example.org\r\n\r\nHi";
        v.state.store().save_body(v.state.messages[row].id, raw).unwrap();
        v.start_compose(ComposeKind::Reply, cx);
    });
    let editor = compose_of(&view, cx).unwrap();
    let (to, cc, _, _) = editor.read_with(cx, |c, cx| c.fields(cx));
    assert_eq!(to, "team@example.org");
    assert!(cc.is_empty());
}

#[gpui::test]
fn pasted_recipient_lines_stay_separate(cx: &mut TestAppContext) {
    let (_view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    let list = "Ann <a@example.org>\r\nBart <b@example.org>\n";
    cx.update(|_, cx| crate::view::write_clipboard(list.into(), cx));
    cx.simulate_keystrokes("ctrl-v ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.to, ["Ann <a@example.org>", "Bart <b@example.org>"]),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn partially_quoted_name_survives_local_draft_server_copy_and_send(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let recipients = [r#"Team "Support @ HQ" <help@example.org>"#, "other@example.org"];
    let to = recipients.join(", ");
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input(&to);
    cx.simulate_keystrokes("escape");
    let draft = stored_drafts(&view, cx).remove(0);
    assert_eq!(draft.content.to, to);
    match &rec.take()[..] {
        [Command::SaveDraftOnServer { draft, .. }] => assert_eq!(draft.to, recipients),
        other => panic!("{other:?}"),
    }

    view.update(cx, |v, cx| v.resume_draft(draft.id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => assert_eq!(draft.to, recipients),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn tab_and_enter_cannot_replace_an_address_from_another_field(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    store.upsert_contact(account, "1", "e", "Joann", &["joann@example.net".into()]).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("ctrl-n");
    let editor = compose_of(&view, cx).unwrap();
    cx.simulate_input("ann@example.net");
    cx.simulate_keystrokes("tab");
    cx.simulate_input("joa");
    assert!(cx.debug_bounds("suggestion-0").is_some());
    click(cx, "compose-later");
    cx.simulate_keystrokes("enter tab");
    let (to, cc, _, _) = editor.read_with(cx, |c, cx| c.fields(cx));
    assert_eq!(to, "ann@example.net");
    assert_eq!(cc, "joa");
}

#[gpui::test]
fn reply_uses_the_unicode_alias_in_to_or_cc(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let aliases = crate::compose_logic::parse_aliases("info@MÜLLER.de", "me@telenet.be").unwrap();
    store.set_aliases(account, &aliases).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    view.update(cx, |v, cx| {
        let id = v.state.selected().unwrap().id;
        let raw = "From: Anna <anna@example.be>\r\nTo: info@MÜLLER.de\r\n\r\nHi";
        v.state.store().save_body(id, raw.as_bytes()).unwrap();
        let row = v.state.selected_message.unwrap();
        v.state.messages[row].to[0].email = "info@MÜLLER.de".into();
        v.start_compose(ComposeKind::Reply, cx);
    });
    let editor = compose_of(&view, cx).unwrap();
    editor.read_with(cx, |c, _| assert_eq!(c.sender().unwrap().email, "info@müller.de"));

    // An older alias can itself still have uppercase Unicode characters.
    view.update(cx, |v, cx| {
        v.close_compose(cx);
        let id = v.state.selected().unwrap().id;
        let alias = Address { name: None, email: "info@MÜLLER.de".into() };
        v.state.store().set_aliases(account, &[alias]).unwrap();
        let row = v.state.selected_message.unwrap();
        v.state.messages[row].to[0].email = "me@telenet.be".into();
        let raw = "From: Anna <anna@example.be>\r\nCc: Info <info@müller.de>\r\n\r\nHi";
        v.state.store().save_body(id, raw.as_bytes()).unwrap();
        v.start_compose(ComposeKind::ReplyAll, cx);
    });
    let editor = compose_of(&view, cx).unwrap();
    editor.read_with(cx, |c, _| assert_eq!(c.sender().unwrap().email, "info@MÜLLER.de"));
}

#[gpui::test]
fn shared_alias_uses_the_selected_account(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let first = store.list_accounts().unwrap()[0].id;
    let second = store.insert_account(&preset(Provider::Telenet, "second@telenet.be", "Second")).unwrap();
    let alias = Address { name: None, email: "shared@example.org".into() };
    for account in [first, second] {
        store.set_aliases(account, std::slice::from_ref(&alias)).unwrap();
    }
    let (view, _rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| {
        let mut senders = v.senders();
        senders.sort_by_key(|s| s.account != first);
        let editor = cx.new(|cx| {
            ComposeView::new(ComposeKind::Reply, Default::default(), senders, second, cx)
                .prefer_sender(Some(&alias.email))
        });
        let sender = editor.read(cx).sender().unwrap();
        assert_eq!(sender.account, second);
        assert_eq!(sender.email, alias.email);
    });
}

#[gpui::test]
fn unavailable_alias_and_files_survive_reopening(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let dir = tempfile::tempdir().unwrap();
    let content = rustle_domain::DraftContent {
        to: "team@example.org".into(),
        from: Some(Address { name: None, email: "removed@example.org".into() }),
        files: vec![dir.path().join("offline.pdf")],
        ..Default::default()
    };
    let id = store.save_draft(None, account, &content).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    assert!(compose_of(&view, cx).unwrap().read_with(cx, |c, _| c.sender().is_none()));
    click(cx, "compose-close");
    assert!(rec.take().is_empty(), "the server copy was left alone");
    let kept = store.get_draft(id).unwrap().unwrap().content;
    assert_eq!(kept.from, content.from);
    assert_eq!(kept.files, content.files);
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    click(cx, "compose-from");
    assert!(compose_of(&view, cx).unwrap().read_with(cx, |c, _| c.sender().is_some()));
}

#[gpui::test]
fn a_reader_owns_its_draft_until_it_closes(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    let first = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(first, RAW_WITH_ATTACHMENT).unwrap());
    double_click(cx, "message-0");
    let (_, reader, mut own) = own_windows(&view, cx).remove(0);
    own.simulate_keystrokes("ctrl-r");
    own.simulate_input("Latest version");
    let editor = compose_of(&reader, &mut own).unwrap();
    assert!(editor.update(&mut own, |c, cx| c.save_draft(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("drafts-button").is_some());
    let id = stored_drafts(&view, cx)[0].id;
    view.update(cx, |v, cx| {
        v.resume_draft(id, cx);
        v.delete_draft(id, cx);
        v.delete_draft(id, cx);
    });
    assert!(compose_of(&view, cx).is_none());
    assert_eq!(stored_drafts(&view, cx).len(), 1);
}

#[gpui::test]
fn a_follow_up_on_your_own_mail_goes_from_the_alias_it_was_sent_from(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let alias = Address { name: None, email: "info@shop.example".into() };
    store.set_aliases(account, &[alias]).unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down");
    view.update(cx, |v, cx| {
        let row = v.state.selected_message.unwrap();
        v.state.messages[row].from = Some(Address { name: None, email: "Info@Shop.example".into() });
        let raw = b"From: info@shop.example\r\nTo: customer@example.org\r\n\r\nHi";
        v.state.store().save_body(v.state.messages[row].id, raw).unwrap();
        v.start_compose(ComposeKind::Reply, cx);
    });
    let editor = compose_of(&view, cx).unwrap();
    editor.read_with(cx, |c, _| assert_eq!(c.sender().unwrap().email, "info@shop.example"));
}

/// Send and its arrow are whole, between `left` and `right`.
fn send_is_whole(cx: &mut VisualTestContext, left: f32, right: f32) {
    let shown = |name: &'static str, cx: &mut VisualTestContext| cx.debug_bounds(name).expect(name);
    let (send, later) = (shown("compose-send", cx), shown("compose-later", cx));
    assert!(send.left() >= px(left) && later.right() <= px(right), "{send:?} {later:?} in {left}..{right}");
    assert!(f32::from(send.size.width) > 60. && f32::from(later.size.width) >= 28., "not squeezed: {send:?} {later:?}");
}

/// "Draft saved" is drawn whole in the title's part of the row, or not at all.
fn saved_shows(cx: &mut VisualTestContext) -> bool {
    let room = cx.debug_bounds("compose-title-row").expect("the title's part");
    let saved = cx.debug_bounds("compose-draft-saved").expect("saved");
    let whole = saved.top() >= room.top() && saved.bottom() <= room.bottom() && saved.right() <= room.right();
    assert!(whole || saved.top() >= room.bottom(), "never half: {saved:?} in {room:?}");
    whole
}

/// APP-2 (pick 5A): in a narrow window Send slid off the right edge once "Draft saved"
/// showed. Send comes first now, and "Draft saved" is what gives way.
#[gpui::test]
fn app2_send_comes_first_and_stays_in_a_narrow_window(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| {
        c.set_body_for_test("See you.", cx);
        assert!(c.save_draft(cx));
    });
    cx.run_until_parked();

    cx.simulate_resize(gpui::size(px(1600.), px(700.)));
    cx.run_until_parked();
    let order = ["compose-send", "compose-later", "compose-discard", "compose-pop-out", "compose-close"];
    let bounds: Vec<_> = order.iter().map(|name| cx.debug_bounds(name).expect(name)).collect();
    assert!(bounds.windows(2).all(|p| p[0].right() <= p[1].left()), "Send first, then the rest: {bounds:?}");
    assert!(saved_shows(cx), "there is room for it");
    assert!(cx.debug_bounds("compose-draft-saved").unwrap().left() > bounds[4].right(), "and it comes last");

    // The smallest main window.
    let (w, h) = (crate::window_place::MIN_W, crate::window_place::MIN_H);
    cx.simulate_resize(gpui::size(px(w), px(h)));
    cx.run_until_parked();
    let pane = f32::from(cx.debug_bounds("compose-send").unwrap().left()) - 20.;
    send_is_whole(cx, pane, w);
    assert!(!saved_shows(cx), "no room: it gives way");
    let close = cx.debug_bounds("compose-close").expect("close");
    assert!(close.right() <= px(w), "the other buttons fit too: {close:?}");

    // Send later, from its new place, shows its whole row.
    click(cx, "compose-later");
    for name in ["compose-later-0", "compose-later-1", "compose-later-2", "compose-later-go"] {
        let b = cx.debug_bounds(name).expect(name);
        assert!(b.left() >= px(pane) && b.right() <= px(w) && b.bottom() <= px(h), "{name} on screen: {b:?}");
    }
    click(cx, "compose-later");
    click(cx, "compose-send");
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));
}

/// Reply keeps the original's formatting only while its quote is left as it was.
#[gpui::test]
fn a_reply_asks_to_keep_the_originals_formatting_until_the_quote_is_edited(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let inbox = store.list_folders(store.list_accounts().unwrap()[0].id).unwrap()[0].id;
    for m in store.list_messages(inbox, 50, 0).unwrap() {
        store.save_body(m.id, b"Subject: x\r\nContent-Type: text/html\r\n\r\n<p><b>Bold</b></p>\r\n").unwrap();
    }
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_keystrokes("down ctrl-r");
    cx.run_until_parked();
    cx.simulate_input("Fine by me");
    cx.simulate_keystrokes("ctrl-enter");
    let account = view.read_with(cx, |v, _| v.state.accounts[0].account.id);
    match &rec.take()[..] {
        [.., Command::Send { draft, .. }] => {
            let quoted = draft.quoted.as_ref().expect("the quote is untouched");
            assert!(quoted.reply && quoted.heading.ends_with("wrote:"), "{quoted:?}");
            assert!(quoted.own_html.contains("Fine by me") && !quoted.own_html.contains("Bold"));
        }
        other => panic!("{other:?}"),
    }
    rec.events.try_send(Event::SendFailed { account, error: "no".into(), kept: rustle_engine::Kept::No }).unwrap();
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| {
        let body = c.fields(cx).3;
        c.set_body_for_test(&body.replace("> Bold", "> Changed"), cx);
    });
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [.., Command::Send { draft, .. }] => assert_eq!(draft.quoted, None, "an edited quote goes as it reads"),
        other => panic!("{other:?}"),
    }
}

/// A mail link from Windows becomes a new message; a second one does not overwrite it.
#[gpui::test]
fn a_mail_link_from_windows_opens_a_new_message(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    for subject in ["Hi", "Other"] {
        let link = format!("mailto:bart@example.net?subject={subject}&body=Hello");
        crate::open_request::leave(dir.path(), &crate::open_request::OpenRequest::Link(link)).unwrap();
        view.update(cx, |v, cx| v.open_waiting(dir.path(), cx));
        cx.run_until_parked();
    }
    let fields = compose_of(&view, cx).unwrap().read_with(cx, |c, cx| c.fields(cx));
    assert_eq!((fields.0.as_str(), fields.2.as_str()), ("bart@example.net", "Hi"));
    assert!(fields.3.starts_with("Hello"));
}
