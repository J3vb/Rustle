//! Feature list: "Drafts saved to the server Drafts folder" (see `compose/server_copy.rs`).

use super::*;
use crate::compose_logic::ComposeKind;

fn server_token(cmds: &[Command]) -> (AccountId, String) {
    match cmds {
        [Command::SaveDraftOnServer { account, token, .. }] => (*account, token.clone()),
        other => panic!("{other:?}"),
    }
}

fn retired_forward(store: &Store, data: Option<Vec<u8>>) -> DraftId {
    use rustle_domain::{DraftContent, OutgoingAttachment, OutgoingDraft};

    let account = store.list_accounts().unwrap().remove(0);
    let mut cfg = account.config;
    let inbox = store.list_folders(account.id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
    let content = DraftContent {
        kind: "forward".into(),
        to: "anna@example.be".into(),
        attachments_from: Some(src),
        attachment_names: vec!["a.pdf".into()],
        server_token: Some("offline1".into()),
        ..Default::default()
    };
    let id = store.save_draft(None, account.id, &content).unwrap();
    if let Some(data) = data {
        let pdf = OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data };
        let message = OutgoingDraft::default();
        let raw = rustle_protocol::smtp::compose_draft("Me", "me@example.org", &message, &[pdf], "offline1").unwrap();
        store.queue_server_draft(account.id, "offline1", Some(&raw)).unwrap();
    } else {
        let pending = OutgoingDraft { attachments_from: Some(src), ..Default::default() };
        store.queue_server_forward(account.id, "offline1", pending, &[]).unwrap();
    }
    cfg.imap.port += 1;
    store.set_servers(account.id, &cfg.imap, &cfg.smtp).unwrap();
    store.upsert_folder(account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    id
}

#[gpui::test]
fn closing_a_reviewed_forward_uses_the_retained_pdf_once(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let id = retired_forward(&store, Some(b"invoice".to_vec()));
    let (view, rec, cx) = open_with(cx, store.clone());
    rec.take();
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    assert!(rec.take().is_empty());
    assert!(store.local_only_drafts().unwrap().contains(&id));
    cx.simulate_keystrokes("escape");
    match &rec.take()[..] {
        [Command::SaveDraftOnServer { draft, token, .. }] => {
            assert_ne!(token.as_str(), "offline1");
            assert!(draft.attachments_from.is_none() && draft.files.is_empty());
            let parts = store.draft_attachments(&draft.saved_attachments).unwrap();
            assert_eq!(parts.len(), 1);
            assert_eq!(parts[0].data, b"invoice");
        }
        other => panic!("{other:?}"),
    }
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert!(draft.attachments_from.is_none());
            assert_eq!(draft.saved_attachments.len(), 1);
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn an_unfinished_forward_stays_local_until_reviewed(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let id = retired_forward(&store, None);
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("remove-unavailable").is_some());
    rec.take();
    cx.simulate_keystrokes("ctrl-enter escape");
    assert!(rec.take().is_empty());
    assert!(store.local_only_drafts().unwrap().contains(&id));
    assert_eq!(store.get_draft(id).unwrap().unwrap().content.attachment_names, ["a.pdf"]);
}

#[gpui::test]
fn recovered_forwarded_files_still_need_the_virus_check(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let id = retired_forward(&store, Some(crate::scan::tests::eicar()));
    let (view, rec, cx) = open_with(cx, store);
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    rec.take();
    cx.simulate_keystrokes("ctrl-enter");
    assert!(rec.take().is_empty());
    let error = compose_of(&view, cx).unwrap().read_with(cx, |c, _| c.error.clone());
    assert!(error.is_some_and(|e| e.contains("dangerous")));
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty(), "a flagged saved file must not be uploaded");
}

#[gpui::test]
fn adding_a_file_to_an_offline_forward_keeps_the_missing_files_bytes(cx: &mut TestAppContext) {
    use rustle_domain::{DraftContent, OutgoingAttachment};
    use rustle_protocol::{mime::all_attachments, smtp::compose_draft};

    let store = store_with_mail();
    let account = store.list_accounts().unwrap().remove(0);
    let mut cfg = account.config;
    let inbox = store.list_folders(account.id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
    store.save_body(src, RAW_WITH_ATTACHMENT).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let note = dir.path().join("notitie.pdf");
    let extra = dir.path().join("extra.txt");
    std::fs::write(&note, b"immutable").unwrap();
    std::fs::write(&extra, b"extra").unwrap();
    let content = DraftContent {
        kind: "forward".into(),
        to: "anna@example.be".into(),
        attachments_from: Some(src),
        attachment_names: vec!["factuur.pdf".into()],
        ..Default::default()
    };
    let id = store.save_draft(None, account.id, &content).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    compose_of(&view, cx).unwrap().update(cx, |c, cx| c.add_files([note.clone()], cx));
    rec.take();
    cx.simulate_keystrokes("escape");
    let mut parts = all_attachments(RAW_WITH_ATTACHMENT);
    parts.push(OutgoingAttachment {
        filename: "notitie.pdf".into(),
        mime: "application/pdf".into(),
        data: std::fs::read(&note).unwrap(),
    });
    match &rec.take()[..] {
        [Command::SaveDraftOnServer { draft, token, .. }] => {
            let raw = compose_draft("Me", "me@example.org", draft, &parts, token).unwrap();
            store.queue_draft_copy(account.id, token, draft, &raw).unwrap().unwrap();
        }
        other => panic!("{other:?}"),
    }

    std::fs::remove_file(&note).unwrap();
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    let editor = compose_of(&view, cx).unwrap();
    assert!(editor.read_with(cx, |c, _| c.error.as_ref().is_some_and(|e| e.contains("notitie.pdf"))));
    editor.update(cx, |c, cx| c.add_files([extra.clone()], cx));
    rec.take();
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty());
    assert!(store.server_draft_jobs(account.id).unwrap().is_empty());

    cfg.imap.port += 1;
    store.set_servers(account.id, &cfg.imap, &cfg.smtp).unwrap();
    store.upsert_folder(account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    let kept = store.get_draft(id).unwrap().unwrap().content;
    assert_eq!(store.draft_attachments(&kept.saved_attachments).unwrap(), parts);
    assert_eq!(kept.file_tokens.len(), 1);
    assert_eq!(store.resume_draft(id, all_attachments).unwrap().unwrap().content, kept);
    assert!(store.local_only_drafts().unwrap().contains(&id));
    assert!(rec.take().is_empty());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert!(draft.attachments_from.is_none());
            assert_eq!(draft.files, [extra]);
            assert_eq!(store.draft_attachments(&draft.saved_attachments).unwrap(), parts);
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn reattaching_a_rewritten_file_at_the_same_path_survives_forward_recovery(cx: &mut TestAppContext) {
    use rustle_domain::{DraftContent, OutgoingAttachment, OutgoingDraft};
    use rustle_protocol::{mime::all_attachments, smtp::compose_draft};

    let store = store_with_mail();
    let account = store.list_accounts().unwrap().remove(0);
    let mut cfg = account.config;
    let inbox = store.list_folders(account.id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
    store.save_body(src, RAW_WITH_ATTACHMENT).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("quote.pdf");
    std::fs::write(&path, b"old").unwrap();
    let content = DraftContent {
        kind: "forward".into(),
        to: "anna@example.be".into(),
        attachments_from: Some(src),
        attachment_names: vec!["factuur.pdf".into()],
        server_token: Some("offline1".into()),
        files: vec![path.clone()],
        ..Default::default()
    };
    let id = store.save_draft(None, account.id, &content).unwrap();
    let draft = OutgoingDraft { attachments_from: Some(src), files: vec![path.clone()], ..Default::default() };
    let mut parts = all_attachments(RAW_WITH_ATTACHMENT);
    parts.push(OutgoingAttachment {
        filename: "quote.pdf".into(),
        mime: "application/pdf".into(),
        data: b"old".to_vec(),
    });
    let raw = compose_draft("Me", "me@example.org", &draft, &parts, "offline1").unwrap();
    store.queue_draft_copy(account.id, "offline1", &draft, &raw).unwrap().unwrap();

    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    cfg.imap.port += 1;
    store.set_servers(account.id, &cfg.imap, &cfg.smtp).unwrap();
    store.upsert_folder(account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    click(cx, "compose-remove-file-0");
    std::fs::write(&path, b"new").unwrap();
    compose_of(&view, cx).unwrap().update(cx, |c, cx| c.add_files([path.clone()], cx));
    cx.simulate_keystrokes("escape");
    rec.take();

    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    assert!(rec.take().is_empty());
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert!(draft.attachments_from.is_none());
            assert_eq!(draft.files, [path]);
            assert_eq!(store.draft_attachments(&draft.saved_attachments).unwrap(), parts[..1]);
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn an_uncertain_older_file_needs_an_explicit_choice_after_reopening(cx: &mut TestAppContext) {
    use rustle_domain::{DraftContent, OutgoingAttachment, OutgoingDraft};
    use rustle_protocol::smtp::compose_draft;

    let store = store_with_mail();
    let account = store.list_accounts().unwrap().remove(0);
    let mut cfg = account.config;
    let inbox = store.list_folders(account.id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
    let dir = tempfile::tempdir().unwrap();
    let mut content = DraftContent {
        kind: "forward".into(),
        to: "anna@example.be".into(),
        attachments_from: Some(src),
        attachment_names: vec!["a.pdf".into()],
        server_token: Some("offline1".into()),
        files: vec![dir.path().join("b.pdf")],
        file_selection: 1,
        ..Default::default()
    };
    let id = store.save_draft(None, account.id, &content).unwrap();
    let draft = OutgoingDraft {
        attachments_from: Some(src),
        files: content.files.clone(),
        file_selection: 1,
        ..Default::default()
    };
    let parts = [
        OutgoingAttachment { filename: "a.pdf".into(), mime: "application/pdf".into(), data: vec![1] },
        OutgoingAttachment { filename: "b.pdf".into(), mime: "application/pdf".into(), data: vec![2] },
    ];
    let raw = compose_draft("Me", "me@example.org", &draft, &parts, "offline1").unwrap();
    store.queue_draft_copy(account.id, "offline1", &draft, &raw).unwrap().unwrap();
    content.file_selection = 4;
    content.file_tokens = vec!["3:0".into()];
    store.save_draft(Some(id), account.id, &content).unwrap();
    cfg.imap.port += 1;
    store.set_servers(account.id, &cfg.imap, &cfg.smtp).unwrap();
    store.upsert_folder(account.id, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();

    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    rec.take();
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty());
    let saved = store.get_draft(id).unwrap().unwrap().content;
    assert_eq!(saved.files, content.files);
    assert_eq!(saved.saved_attachments.len(), 1);
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    click(cx, "restore-file-0");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => {
            assert!(draft.files.is_empty());
            assert_eq!(store.draft_attachments(&draft.saved_attachments).unwrap(), parts);
        }
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn new_mail_can_restore_an_offline_file_after_restart(cx: &mut TestAppContext) {
    offline_disk_attachment(cx, ComposeKind::New, false);
}

#[gpui::test]
fn a_reply_can_restore_an_offline_file_after_restart(cx: &mut TestAppContext) {
    offline_disk_attachment(cx, ComposeKind::Reply, false);
}

#[gpui::test]
fn reselecting_the_same_path_does_not_restore_the_previous_offline_file(cx: &mut TestAppContext) {
    offline_disk_attachment(cx, ComposeKind::New, true);
}

#[gpui::test]
fn forwarding_without_source_attachments_can_restore_an_offline_file(cx: &mut TestAppContext) {
    offline_disk_attachment(cx, ComposeKind::Forward, false);
}

fn offline_disk_attachment(cx: &mut TestAppContext, kind: ComposeKind, reselected: bool) {
    use rustle_domain::OutgoingAttachment;
    use rustle_protocol::{mime::all_attachments, smtp::compose_draft};

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mail.db");
    let file = dir.path().join("notes.txt");
    let key = rustle_storage::DbKey::generate().unwrap();
    std::fs::write(&file, b"original").unwrap();
    let (account, id, replying_to) = {
        let store = Store::open(&db, &key).unwrap();
        let account = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
        store.upsert_folder(account, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        deliver_new(&store, 1, "Anna", "Original message");
        let (view, rec, cx) = open_with(cx, store.clone());
        let replying_to = match kind {
            ComposeKind::Reply => {
                let message = open_first_with_body(&view, cx, RAW_WITH_ATTACHMENT);
                cx.simulate_keystrokes("ctrl-r");
                cx.simulate_input("Thanks!");
                Some(message)
            }
            ComposeKind::Forward => {
                open_first_with_body(&view, cx, b"From: Anna <anna@example.be>\r\nSubject: Original\r\n\r\nOnly text");
                click(cx, "forward");
                None
            }
            _ => {
                cx.simulate_keystrokes("ctrl-n");
                cx.simulate_input("anna@example.be");
                None
            }
        };
        compose_of(&view, cx).unwrap().update(cx, |c, cx| c.add_files([file.clone()], cx));
        rec.take();
        cx.simulate_keystrokes("escape");
        let id = store.list_drafts().unwrap()[0].id;
        let commands = rec.take();
        let [Command::SaveDraftOnServer { draft, token, .. }] = commands.as_slice() else {
            panic!("{commands:?}");
        };
        assert_eq!(draft.files.as_slice(), std::slice::from_ref(&file));
        assert!(draft.attachments_from.is_none());
        let part = OutgoingAttachment {
            filename: "notes.txt".into(),
            mime: "text/plain".into(),
            data: std::fs::read(&file).unwrap(),
        };
        let raw = compose_draft("Me", "me@telenet.be", draft, &[part], token).unwrap();
        let upload = store.queue_draft_copy(account, token, draft, &raw).unwrap().unwrap();
        assert_eq!(store.server_draft_job(account, upload).unwrap(), Some((token.clone(), Some(raw))));
        if reselected {
            view.update(cx, |v, cx| v.resume_draft(id, cx));
            cx.run_until_parked();
            std::fs::write(&file, b"revision").unwrap();
            compose_of(&view, cx).unwrap().update(cx, |c, cx| c.add_files([file.clone()], cx));
            cx.simulate_keystrokes("escape");
            assert_eq!(server_token(&rec.take()), (account, token.clone()));
        }
        std::fs::remove_file(&file).unwrap();
        view.update(cx, |v, cx| v.resume_draft(id, cx));
        cx.run_until_parked();
        assert!(compose_of(&view, cx).is_some());
        rec.take();
        cx.simulate_keystrokes("escape");
        assert!(compose_of(&view, cx).is_none());
        assert!(rec.take().is_empty());
        assert!(store.server_draft_jobs(account).unwrap().is_empty());
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        (account, id, replying_to)
    };

    let store = Store::open(&db, &key).unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    let content = store.get_draft(id).unwrap().unwrap().content;
    assert_eq!(content.kind, kind.as_str());
    assert!(content.attachment_names.is_empty());
    assert_eq!(content.replying_to, replying_to);
    assert!(content.saved_attachments.is_empty());
    assert_eq!(content.files, [file]);
    assert!(store.server_draft_jobs(account).unwrap().is_empty());
    rec.take();
    if reselected {
        assert!(cx.debug_bounds("restore-file-0").is_none());
        cx.simulate_keystrokes("ctrl-enter escape");
        assert!(rec.take().is_empty());
    } else {
        assert!(cx.debug_bounds("restore-file-0").is_some());
        click(cx, "restore-file-0");
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        let commands = rec.take();
        let [Command::SaveDraftOnServer { draft, token, .. }] = commands.as_slice() else {
            panic!("{commands:?}");
        };
        assert_eq!(draft.replying_to, replying_to);
        assert!(draft.files.is_empty());
        let parts = store.draft_attachments(&draft.saved_attachments).unwrap();
        let raw = compose_draft("Me", "me@telenet.be", draft, &parts, token).unwrap();
        let restored = all_attachments(&raw);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].filename, "notes.txt");
        assert_eq!(restored[0].data, b"original");
    }
}

#[gpui::test]
fn a_kept_draft_goes_to_the_server_and_its_copy_goes_when_sent(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    rec.take();
    cx.simulate_keystrokes("escape");
    let cmds = rec.take();
    let (account, token) = server_token(&cmds);
    match &cmds[..] {
        [Command::SaveDraftOnServer { draft, .. }] => {
            assert_eq!(draft.to, ["anna@example.be"], "unfinished parts stay out")
        }
        other => panic!("{other:?}"),
    }
    let saved = stored_drafts(&view, cx).remove(0);
    assert_eq!(saved.content.server_token.as_deref(), Some(token.as_str()), "the local draft remembers its copy");
    assert_eq!(saved.content.server_account, Some(account), "and where it is");

    // Opened again and closed: the same mark, so the new copy replaces the old one.
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    let compose = compose_of(&view, cx).unwrap();
    compose.update(cx, |c, cx| c.set_body_for_test("More text", cx));
    cx.simulate_keystrokes("escape");
    assert_eq!(server_token(&rec.take()), (account, token.clone()));

    // Sent: once it is in the outbox, the copy on the server goes.
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    compose_of(&view, cx).unwrap().update(cx, |c, cx| c.set_body_for_test("Done", cx));
    cx.simulate_keystrokes("ctrl-enter");
    assert!(matches!(&rec.take()[..], [Command::Send { .. }]));
    rec.events.try_send(Event::SendQueued { account, id: rustle_domain::OutboxId(1) }).unwrap();
    cx.run_until_parked();
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { account: a, token: t }] => assert_eq!((a, t), (&account, &token)),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn a_failed_server_copy_shows_how_to_retry_in_drafts(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("escape");
    let commands = rec.take();
    let (account, token) = server_token(&commands);
    let [Command::SaveDraftOnServer { draft, .. }] = &commands[..] else { panic!() };
    let revision = draft.upload_revision.as_deref().unwrap();
    view.read_with(cx, |v, _| {
        assert!(v.state.store().begin_server_upload(account, &token, Some(revision)).unwrap());
    });
    rec.events.try_send(Event::DraftCopyFailed).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(matches!(&v.state.status, Status::Error(m) if m.contains("Reopen") && m.contains("retry")));
    });
    click(cx, "drafts-button");
    assert!(cx.debug_bounds("draft-copy-warning").is_some());
    click(cx, "draft-0");
    cx.simulate_keystrokes("escape");
    assert_eq!(server_token(&rec.take()), (account, token));
}

#[gpui::test]
fn discarding_or_deleting_a_draft_removes_its_server_copy(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    for to in ["anna@example.be", "bart@example.be"] {
        cx.simulate_keystrokes("ctrl-n");
        cx.simulate_input(to);
        cx.simulate_keystrokes("escape");
    }
    let tokens: Vec<_> = rec
        .take()
        .into_iter()
        .filter_map(|c| match c {
            Command::SaveDraftOnServer { token, .. } => Some(token),
            _ => None,
        })
        .collect();
    assert_eq!(tokens.len(), 2);
    assert_ne!(tokens[0], tokens[1], "each draft has a mark of its own");

    // Thrown away while open.
    let drafts = stored_drafts(&view, cx);
    let anna = drafts.iter().find(|d| d.content.to == "anna@example.be").unwrap();
    view.update(cx, |v, cx| v.resume_draft(anna.id, cx));
    cx.run_until_parked();
    let discard = center(cx, "compose-discard");
    cx.simulate_click(discard, Modifiers::none());
    cx.simulate_click(discard, Modifiers::none());
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { token, .. }] => assert_eq!(token, &tokens[0]),
        other => panic!("{other:?}"),
    }

    // Deleted from the Drafts list.
    let button = center(cx, "drafts-button");
    cx.simulate_click(button, Modifiers::none());
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    cx.simulate_click(delete, Modifiers::none());
    assert!(stored_drafts(&view, cx).is_empty());
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { token, .. }] => assert_eq!(token, &tokens[1]),
        other => panic!("{other:?}"),
    }
}

/// Review finding: the copy's account was taken from the draft's current sender. A
/// draft saved here under another account (the sender changed, Rustle closed before the
/// message was) left its copy behind on the first account.
#[gpui::test]
fn the_copy_is_removed_from_the_account_that_has_it(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("escape");
    let (account, token) = server_token(&rec.take());
    let mut saved = stored_drafts(&view, cx).remove(0);
    let elsewhere = AccountId(account.0 + 40);
    saved.content.server_account = Some(elsewhere);
    view.update(cx, |v, cx| {
        v.state.store().save_draft(Some(saved.id), account, &saved.content).unwrap();
        v.refresh_drafts(cx);
    });

    // Opened and closed again: the copy moves from where it is to the sender's account.
    view.update(cx, |v, cx| v.resume_draft(saved.id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { account: old, .. }, Command::SaveDraftOnServer { account: new, .. }] => {
            assert_eq!((*old, *new), (elsewhere, account))
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(stored_drafts(&view, cx)[0].content.server_account, Some(account));

    // Deleted from the Drafts list: from the account that has the copy.
    let mut saved = stored_drafts(&view, cx).remove(0);
    saved.content.server_account = Some(elsewhere);
    view.update(cx, |v, cx| {
        v.state.store().save_draft(Some(saved.id), account, &saved.content).unwrap();
        v.refresh_drafts(cx);
    });
    let button = center(cx, "drafts-button");
    cx.simulate_click(button, Modifiers::none());
    let delete = center(cx, "draft-delete-0");
    cx.simulate_click(delete, Modifiers::none());
    cx.simulate_click(delete, Modifiers::none());
    match &rec.take()[..] {
        [Command::DeleteDraftOnServer { account: a, token: t }] => assert_eq!((a, t), (&elsewhere, &token)),
        other => panic!("{other:?}"),
    }
}

#[gpui::test]
fn an_open_list_drops_the_local_only_badge_after_a_delayed_copy(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let (view, rec, cx) = open_with(cx, store.clone());
    cx.simulate_keystrokes("ctrl-n");
    cx.simulate_input("anna@example.be");
    cx.simulate_keystrokes("escape");
    let commands = rec.take();
    let (account, token) = server_token(&commands);
    let [Command::SaveDraftOnServer { draft, .. }] = &commands[..] else { panic!() };
    assert!(store.begin_server_upload(account, &token, draft.upload_revision.as_deref()).unwrap());
    click(cx, "drafts-button");
    assert!(cx.debug_bounds("draft-copy-warning").is_some());

    // Complete the saved revision only after the list has rendered.
    let job = store.queue_draft_copy(account, &token, draft, b"Subject: delayed\r\n\r\n").unwrap().unwrap();
    store.finish_server_draft_job(account, job).unwrap();
    rec.events.try_send(Event::DraftCopyChanged).unwrap();
    cx.run_until_parked();
    assert!(cx.debug_bounds("draft-0").is_some());
    assert!(cx.debug_bounds("draft-copy-warning").is_none());
    view.read_with(cx, |v, _| assert!(v.local_only_drafts.is_empty()));
}

#[gpui::test]
fn picking_the_recovered_path_again_replaces_only_that_disk_copy(cx: &mut TestAppContext) {
    use rustle_domain::{DraftContent, OutgoingAttachment, OutgoingDraft};
    use rustle_protocol::{mime::all_attachments, smtp::compose_draft};

    let store = store_with_mail();
    let account = store.list_accounts().unwrap().remove(0);
    let inbox = store.list_folders(account.id).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
    let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
    store.save_body(src, RAW_WITH_ATTACHMENT).unwrap();
    let dir = tempfile::tempdir().unwrap();
    // The source has the same basename. Only the exact disk path is replaced.
    let path = dir.path().join("factuur.pdf");
    let content = DraftContent {
        kind: "forward".into(),
        to: "anna@example.be".into(),
        attachments_from: Some(src),
        attachment_names: vec!["factuur.pdf".into()],
        server_token: Some("offline1".into()),
        files: vec![path.clone()],
        file_tokens: vec!["first".into()],
        file_selection: 1,
        ..Default::default()
    };
    let id = store.save_draft(None, account.id, &content).unwrap();
    let draft = OutgoingDraft {
        attachments_from: Some(src),
        files: content.files.clone(),
        file_tokens: content.file_tokens.clone(),
        file_selection: 1,
        ..Default::default()
    };
    let mut parts = all_attachments(RAW_WITH_ATTACHMENT);
    parts.push(OutgoingAttachment {
        filename: "factuur.pdf".into(),
        mime: "application/pdf".into(),
        data: b"old".to_vec(),
    });
    let raw = compose_draft("Me", "me@example.org", &draft, &parts, "offline1").unwrap();
    store.queue_draft_copy(account.id, "offline1", &draft, &raw).unwrap().unwrap();

    let (view, rec, cx) = open_with(cx, store.clone());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    rec.take();
    cx.simulate_keystrokes("escape");
    assert!(rec.take().is_empty());
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    assert_eq!(store.get_draft(id).unwrap().unwrap().content.saved_attachments.len(), 2);

    std::fs::write(&path, b"new").unwrap();
    compose_of(&view, cx).unwrap().update(cx, |c, cx| c.add_files([path.clone()], cx));
    cx.run_until_parked();
    let check = |draft: &OutgoingDraft| {
        assert!(draft.attachments_from.is_none());
        assert_eq!(draft.files, std::slice::from_ref(&path));
        assert_eq!(std::fs::read(&draft.files[0]).unwrap(), b"new");
        assert_eq!(store.draft_attachments(&draft.saved_attachments).unwrap(), parts[..1]);
    };
    rec.take();
    cx.simulate_keystrokes("escape");
    match &rec.take()[..] {
        [Command::SaveDraftOnServer { draft, .. }] => check(draft),
        other => panic!("{other:?}"),
    }
    view.update(cx, |v, cx| v.resume_draft(id, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-enter");
    match &rec.take()[..] {
        [Command::Send { draft, .. }] => check(draft),
        other => panic!("{other:?}"),
    }
}
