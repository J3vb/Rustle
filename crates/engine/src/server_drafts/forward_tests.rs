//! Offline forwards from the first local upload through recovery and SMTP.

use std::path::PathBuf;

use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
use rustle_domain::{DraftContent, DraftId, Provider};
use rustle_protocol::{mime::all_attachments, smtp::compose_draft};

use super::*;
use crate::fake::FakeBackend;

const TOKEN: &str = "offline1";

struct Forward {
    pool: SessionPool,
    server: FakeBackend,
    owner: AccountId,
    other: AccountId,
    id: DraftId,
    content: DraftContent,
}

impl Forward {
    async fn queued(files: Vec<PathBuf>, tokens: Vec<String>) -> Self {
        let store = rustle_storage::Store::open_in_memory().unwrap();
        let owner = store.insert_account(&preset(Provider::Telenet, "one@example.org", "One")).unwrap();
        let other = store.insert_account(&preset(Provider::Telenet, "two@example.org", "Two")).unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set(owner, SecretKind::Password, "pw").unwrap();
        secrets.set(other, SecretKind::Password, "pw").unwrap();
        let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
        let server = FakeBackend::new();
        server.add_folder("INBOX", Some(FolderRole::Inbox));
        server.add_folder("Drafts", Some(FolderRole::Drafts));
        let part = OutgoingAttachment { filename: "note.pdf".into(), mime: "application/pdf".into(), data: vec![1] };
        let raw = compose_draft("A", "a@example.org", &OutgoingDraft::default(), &[part], "original1").unwrap();
        server.deliver_with_raw("INBOX", "Invoice", "a@example.org", 100, raw.clone());
        let account = store.get_account(owner).unwrap();
        crate::sync_account(&store, &server, creds.as_ref(), &account, &crate::SyncOptions::default()).await.unwrap();
        let inbox = store.list_folders(owner).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
        let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
        store.save_body(src, &raw).unwrap();
        let pool = SessionPool::new(store.clone(), Arc::new(server.clone()), creds);
        let content = DraftContent {
            kind: "forward".into(),
            server_account: Some(owner),
            server_token: Some(TOKEN.into()),
            attachments_from: Some(src),
            attachment_names: vec!["note.pdf".into()],
            file_selection: files.len() as u64,
            file_tokens: tokens,
            files,
            ..Default::default()
        };
        let id = store.save_draft(None, owner, &content).unwrap();
        let original = outgoing(&content);
        let job = pool.queue_draft_change(owner, TOKEN, Some(original)).await.unwrap().unwrap();
        assert!(store.server_draft_job(owner, job).unwrap().unwrap().1.is_some());
        Self { pool, server, owner, other, id, content }
    }

    fn change_imap(&self) {
        let mut cfg = self.pool.store.get_account(self.owner).unwrap().config;
        cfg.imap.port += 1;
        self.pool.store.set_servers(self.owner, &cfg.imap, &cfg.smtp).unwrap();
    }

    fn reopen(&self) -> DraftContent {
        self.pool.store.resume_draft(self.id, all_attachments).unwrap().unwrap().content
    }

    async fn close(
        &self,
        account: AccountId,
        mut editor: DraftContent,
        revision: &str,
    ) -> Result<Option<i64>, EngineError> {
        editor.server_account = Some(account);
        self.pool.store.save_draft_with_revision(Some(self.id), account, &editor, Some(revision)).unwrap();
        let mut upload = outgoing(&editor);
        upload.upload_revision = Some(revision.into());
        self.pool.queue_draft_change(account, TOKEN, Some(upload)).await
    }

    async fn check_delivery(&self, account: AccountId, expected: &[u8]) {
        let mut opened = self.reopen();
        assert!(opened.attachments_from.is_none() && opened.attachment_names.is_empty());
        assert_eq!(self.reopen(), opened);
        let draft = outgoing(&opened);
        let store = &self.pool.store;
        store.upsert_folder(account, "Drafts", None, Some(FolderRole::Drafts)).unwrap();
        let token = opened.server_token.get_or_insert_with(|| "reviewed1".into()).clone();
        opened.server_account = Some(account);
        store.save_draft_with_revision(Some(self.id), account, &opened, Some("reviewed")).unwrap();
        let mut upload = draft.clone();
        upload.upload_revision = Some("reviewed".into());
        let job = self.pool.queue_draft_change(account, &token, Some(upload)).await.unwrap().unwrap();
        let raw = store.server_draft_job(account, job).unwrap().unwrap().1.unwrap();
        let check = |raw: &[u8]| {
            let parts = all_attachments(raw);
            assert_eq!(parts.len(), expected.len());
            for (part, byte) in parts.iter().zip(expected) {
                assert_eq!(part.filename, "note.pdf");
                assert_eq!(part.data, [*byte]);
            }
        };
        check(&raw);
        self.pool.send(account, draft).await.unwrap();
        check(&self.server.sent()[0]);
    }
}

fn outgoing(content: &DraftContent) -> OutgoingDraft {
    OutgoingDraft {
        to: vec!["reader@example.org".into()],
        attachments_from: content.attachments_from,
        saved_attachments: content.saved_attachments.clone(),
        files: content.files.clone(),
        file_selection: content.file_selection,
        file_tokens: content.file_tokens.clone(),
        file_placements: content.file_placements.clone(),
        ..Default::default()
    }
}

#[tokio::test]
async fn failed_first_copy_on_another_sender_preserves_the_original_upload() {
    change_sender(true).await;
    change_sender(false).await;
}

async fn change_sender(reopen_before_switch: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.pdf");
    std::fs::write(&path, [2]).unwrap();
    let f = Forward::queued(vec![path.clone()], vec!["first".into()]).await;
    let store = &f.pool.store;
    let editor = f.reopen();
    assert_eq!(editor, f.content);
    std::fs::rename(&path, dir.path().join("moved.pdf")).unwrap();
    let error = f.close(f.other, editor, "changed").await.unwrap_err();
    assert!(store.queued_server_delete(f.owner, TOKEN).unwrap().is_some());
    assert!(error.to_string().contains("note.pdf"));
    assert!(store.server_draft_jobs(f.other).unwrap().is_empty());
    assert!(store.local_only_drafts().unwrap().contains(&f.id));
    if reopen_before_switch {
        let opened = f.reopen();
        assert!(opened.files.is_empty());
        assert_eq!(store.draft_attachments(&opened.saved_attachments).unwrap()[1].data, [2]);
    }
    f.change_imap();
    f.check_delivery(f.other, &[1, 2]).await;
}

fn same_named_files() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("note.pdf");
    let other = dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    let second = other.join("note.pdf");
    std::fs::write(&first, [2]).unwrap();
    std::fs::write(&second, [3]).unwrap();
    (dir, first, second)
}

#[tokio::test]
async fn moving_files_one_at_a_time_keeps_their_order_across_two_sender_changes() {
    let (dir, first, second) = same_named_files();
    let paths = vec![first.clone(), second.clone()];
    let f = Forward::queued(paths, vec!["first".into(), "second".into()]).await;
    let store = &f.pool.store;

    // The second file disappears after opening. Only that path should
    // become a saved attachment, even though the names are identical.
    let editor = f.reopen();
    std::fs::rename(second, dir.path().join("moved-second.pdf")).unwrap();
    let error = f.close(f.other, editor, "changed").await.unwrap_err();
    assert!(error.to_string().contains("note.pdf"));
    let partial = f.reopen();
    assert_eq!(partial.files, std::slice::from_ref(&first));
    assert_eq!(partial.saved_attachments.len(), 2);
    assert!(partial.attachments_from.is_none());

    // A complete offline copy on the second account releases the original backup.
    let job = f.close(f.other, partial, "complete").await.unwrap().unwrap();
    let raw = store.server_draft_job(f.other, job).unwrap().unwrap().1.unwrap();
    let parts = all_attachments(&raw);
    assert_eq!(parts.into_iter().map(|p| p.data).collect::<Vec<_>>(), [vec![1], vec![2], vec![3]]);
    assert!(!store.local_only_drafts().unwrap().contains(&f.id));

    let editor = f.reopen();
    std::fs::rename(&first, dir.path().join("moved-first.pdf")).unwrap();
    let error = f.close(f.owner, editor, "back").await.unwrap_err();
    assert!(error.to_string().contains("note.pdf"));
    assert!(store.queued_server_delete(f.other, TOKEN).unwrap().is_some());
    f.change_imap();

    // The first file could have changed on disk. Wait for "Use older copy".
    let mut opened = f.reopen();
    assert_eq!(opened.files, [first]);
    assert!(f.pool.send(f.owner, outgoing(&opened)).await.is_err());
    assert!(f.server.sent().is_empty());
    let choice = opened.file_placements.remove(0);
    assert_eq!(choice.saved_before, 1);
    opened.saved_attachments.insert(choice.saved_before, choice.older_copy.unwrap());
    opened.files.clear();
    opened.file_tokens.clear();
    store.save_draft(Some(f.id), f.owner, &opened).unwrap();
    f.check_delivery(f.owner, &[1, 2, 3]).await;
}

#[tokio::test]
async fn a_new_first_file_precedes_a_recovered_second_file_with_the_same_name() {
    let (_dir, first, second) = same_named_files();
    let paths = vec![first.clone(), second.clone()];
    let f = Forward::queued(paths, vec!["first".into(), "second".into()]).await;
    let mut editor = f.reopen();
    std::fs::write(&first, [4]).unwrap();
    std::fs::remove_file(second).unwrap();
    editor.file_selection += 1;
    editor.file_tokens[0] = "replacement".into();
    f.pool.store.save_draft(Some(f.id), f.owner, &editor).unwrap();
    f.change_imap();
    let opened = f.reopen();
    assert_eq!(opened.files, [first]);
    assert_eq!(opened.saved_attachments.len(), 2);
    f.check_delivery(f.owner, &[1, 4, 3]).await;
}

#[tokio::test]
async fn removing_a_legacy_append_after_upgrade_keeps_the_first_file_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("note.pdf");
    std::fs::write(&first, [2]).unwrap();
    let f = Forward::queued(vec![first.clone()], Vec::new()).await;
    std::fs::remove_file(first).unwrap();
    let mut editor = f.reopen();
    editor.files.push(dir.path().join("extra.pdf"));
    editor.file_selection += 1;
    let store = &f.pool.store;
    store.save_draft(Some(f.id), f.owner, &editor).unwrap();

    let mut upgraded = f.reopen();
    upgraded.file_tokens = rustle_domain::legacy_file_tokens(upgraded.file_selection, upgraded.files.len());
    upgraded.file_selection += 1;
    upgraded.file_tokens.remove(1);
    upgraded.files.remove(1);
    store.save_draft(Some(f.id), f.owner, &upgraded).unwrap();
    f.change_imap();
    assert!(f.reopen().files.is_empty());
    f.check_delivery(f.owner, &[1, 2]).await;
}

#[tokio::test]
async fn an_ambiguous_legacy_pick_never_sends_the_old_bytes_automatically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.pdf");
    std::fs::write(&path, [2]).unwrap();
    let f = Forward::queued(vec![path.clone()], Vec::new()).await;
    let mut editor = f.reopen();
    // A replacement and an append both happened before the upgrade.
    editor.file_selection = 4;
    editor.file_tokens = vec!["3:0".into()];
    f.pool.store.save_draft(Some(f.id), f.owner, &editor).unwrap();
    std::fs::remove_file(&path).unwrap();
    f.change_imap();
    let opened = f.reopen();
    assert_eq!(opened.saved_attachments.len(), 1);
    let alternative = opened.file_placements[0].older_copy.as_ref().unwrap();
    assert_eq!(f.pool.store.draft_attachments(std::slice::from_ref(alternative)).unwrap()[0].data, [2]);
    assert!(f.pool.send(f.owner, outgoing(&opened)).await.is_err());
    assert!(f.server.sent().is_empty());
    std::fs::write(&path, [3]).unwrap();
    f.check_delivery(f.owner, &[1, 3]).await;
}

#[tokio::test]
async fn a_new_selection_after_partial_recovery_keeps_its_latest_offline_bytes() {
    let (_dir, first, second) = same_named_files();
    let files = vec![first.clone(), second.clone()];
    let f = Forward::queued(files, vec!["first".into(), "second".into()]).await;
    let store = &f.pool.store;

    // Closing with a missing file saves locally without queuing a replacement.
    std::fs::remove_file(&second).unwrap();
    store.save_draft_with_revision(Some(f.id), f.owner, &f.reopen(), Some("missing2")).unwrap();
    let partial = f.reopen();
    assert_eq!(partial.files, std::slice::from_ref(&first));
    f.close(f.owner, partial, "partial").await.unwrap().unwrap();

    // Explicitly reselect the first file, invalidating the optional older copy.
    std::fs::write(&second, [3]).unwrap();
    let mut editor = f.reopen();
    std::fs::write(&first, [4]).unwrap();
    editor.file_selection += 1;
    editor.file_tokens[0] = "replacement".into();
    editor.file_placements[0].older_copy = None;
    let job = f.close(f.owner, editor, "updated").await.unwrap().unwrap();
    let raw = store.server_draft_job(f.owner, job).unwrap().unwrap().1.unwrap();
    let parts = all_attachments(&raw);
    assert_eq!(parts.into_iter().map(|p| p.data).collect::<Vec<_>>(), [vec![1], vec![4], vec![3]]);

    std::fs::remove_file(&first).unwrap();
    store.save_draft_with_revision(Some(f.id), f.owner, &f.reopen(), Some("missing1")).unwrap();
    f.change_imap();
    let mut opened = f.reopen();
    if !opened.files.is_empty() {
        assert_eq!(opened.files, [first]);
        let choice = opened.file_placements.remove(0);
        let latest = choice.older_copy.expect("the complete replacement must still be recoverable");
        opened.saved_attachments.insert(choice.saved_before, latest);
        opened.files.clear();
        opened.file_tokens.clear();
        store.save_draft(Some(f.id), f.owner, &opened).unwrap();
    }
    f.check_delivery(f.owner, &[1, 4, 3]).await;
}

#[tokio::test]
async fn first_reopen_after_an_external_edit_offers_the_latest_offline_copy() {
    let (_dir, first, second) = same_named_files();
    let files = vec![first.clone(), second.clone()];
    let f = Forward::queued(files, vec!["first".into(), "second".into()]).await;
    let store = &f.pool.store;

    std::fs::remove_file(second).unwrap();
    store.save_draft_with_revision(Some(f.id), f.owner, &f.reopen(), Some("missing2")).unwrap();
    let editor = f.reopen();
    assert_eq!(editor.files, std::slice::from_ref(&first));
    assert_eq!(editor.saved_attachments.len(), 2);

    // The editor keeps the same selection and placement while the file changes on disk.
    std::fs::write(&first, [4]).unwrap();
    let job = f.close(f.owner, editor, "updated").await.unwrap().unwrap();
    let raw = store.server_draft_job(f.owner, job).unwrap().unwrap().1.unwrap();
    let parts = all_attachments(&raw);
    assert_eq!(parts.into_iter().map(|p| p.data).collect::<Vec<_>>(), [vec![1], vec![4], vec![3]]);

    // Choose "Use older copy" immediately, before another save or server change.
    std::fs::remove_file(&first).unwrap();
    let mut opened = f.reopen();
    assert_eq!(opened.files, [first]);
    let choice = opened.file_placements.remove(0);
    assert_eq!(choice.saved_before, 1);
    opened.saved_attachments.insert(choice.saved_before, choice.older_copy.unwrap());
    opened.files.clear();
    opened.file_tokens.clear();
    store.save_draft(Some(f.id), f.owner, &opened).unwrap();
    f.check_delivery(f.owner, &[1, 4, 3]).await;
}

#[tokio::test]
async fn changing_a_scheduled_forward_keeps_the_recovered_files_path() {
    let (_dir, first, second) = same_named_files();
    let files = vec![first.clone(), second.clone()];
    let f = Forward::queued(files, vec!["first".into(), "second".into()]).await;
    let store = &f.pool.store;
    std::fs::remove_file(&second).unwrap();
    store.save_draft_with_revision(Some(f.id), f.owner, &f.reopen(), Some("missing2")).unwrap();
    let editor = f.reopen();
    assert_eq!(editor.saved_attachments[1].source_path.as_ref(), Some(&second));

    let mut draft = outgoing(&editor);
    draft.send_at = Some(i64::MAX);
    let parts = f.pool.prepare_outgoing(f.owner, &draft).await.unwrap();
    let id = store.outbox_add_with_attachments(f.owner, &draft, Some(&editor), &parts).unwrap();
    let returned = store.outbox_to_draft(id, |item| item.source.clone().unwrap()).unwrap().unwrap();
    let reopened = store.get_draft(returned).unwrap().unwrap().content;

    // The editor replaces a saved part by source path when the user picks it again.
    // The forwarded original has the same name but must never match either path.
    std::fs::write(&second, [4]).unwrap();
    let saved = &reopened.saved_attachments;
    assert!(reopened.files.is_empty());
    assert_eq!(store.draft_attachments(saved).unwrap(), parts);
    assert_eq!(saved[0].source_path, None);
    assert_eq!(saved[2].source_path.as_ref(), Some(&second));
    assert_eq!(saved[1].source_path.as_ref(), Some(&first));
}

#[tokio::test]
async fn a_completed_upload_preserves_the_latest_bytes_for_explicit_recovery() {
    let (dir, first, second) = same_named_files();
    let files = vec![first.clone(), second.clone()];
    let f = Forward::queued(files, vec!["first".into(), "second".into()]).await;
    let store = &f.pool.store;
    let stale = store.server_draft_jobs(f.owner).unwrap()[0];

    std::fs::remove_file(second).unwrap();
    store.save_draft_with_revision(Some(f.id), f.owner, &f.reopen(), Some("missing2")).unwrap();
    let editor = f.reopen();
    assert_eq!(editor.files, std::slice::from_ref(&first));
    assert_eq!(editor.saved_attachments.len(), 2);

    std::fs::write(&first, [4]).unwrap();
    let current = f.close(f.owner, editor, "updated").await.unwrap().unwrap();
    assert!(f.pool.apply_draft_job(f.owner, current).await.unwrap());
    assert!(store.server_draft_jobs(f.owner).unwrap().is_empty());
    let [uid] = f.server.uids("Drafts").try_into().unwrap();
    let raw = f.server.raw("Drafts", uid).unwrap();
    assert_eq!(all_attachments(&raw).into_iter().map(|p| p.data).collect::<Vec<_>>(), [vec![1], vec![4], vec![3]]);
    store.finish_server_draft_job(f.owner, stale).unwrap();

    let moved = dir.path().join("moved.pdf");
    std::fs::rename(&first, &moved).unwrap();
    let mut opened = f.reopen();
    assert_eq!(opened.files, [first]);
    assert_eq!(f.reopen(), opened);
    let choice = opened.file_placements.remove(0);
    let copy = choice.older_copy.expect("the uploaded replacement must remain available");
    assert_eq!(store.draft_attachments(std::slice::from_ref(&copy)).unwrap()[0].data, [4]);
    opened.saved_attachments.insert(choice.saved_before, copy);
    opened.files.clear();
    opened.file_tokens.clear();
    let reviewed = f.close(f.owner, opened, "reviewed").await.unwrap().unwrap();
    assert!(f.pool.apply_draft_job(f.owner, reviewed).await.unwrap());
    let [uid] = f.server.uids("Drafts").try_into().unwrap();
    let raw = f.server.raw("Drafts", uid).unwrap();
    assert_eq!(all_attachments(&raw).into_iter().map(|p| p.data).collect::<Vec<_>>(), [vec![1], vec![4], vec![3]]);
    assert_eq!(std::fs::read(moved).unwrap(), [4]);
}

#[tokio::test]
async fn an_uploaded_forward_requires_review_of_a_missing_disk_selection() {
    review_missing_disk_selection(false).await;
}

#[tokio::test]
async fn an_uploaded_forward_requires_review_when_the_source_disappears() {
    review_missing_disk_selection(true).await;
}

async fn review_missing_disk_selection(remove_source: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.pdf");
    std::fs::write(&path, [2]).unwrap();
    let f = Forward::queued(vec![path.clone()], vec!["first".into()]).await;
    let store = &f.pool.store;
    let [job] = store.server_draft_jobs(f.owner).unwrap().try_into().unwrap();
    assert!(f.pool.apply_draft_job(f.owner, job).await.unwrap());
    assert!(store.server_draft_jobs(f.owner).unwrap().is_empty());

    let uploaded_parts = || {
        let [uid] = f.server.uids("Drafts").try_into().unwrap();
        all_attachments(&f.server.raw("Drafts", uid).unwrap())
    };
    let uploaded = uploaded_parts();
    assert_eq!(uploaded.iter().map(|p| p.data.as_slice()).collect::<Vec<_>>(), [&[1][..], &[2][..]]);
    if remove_source {
        let source = f.content.attachments_from.unwrap();
        let loc = store.message_location(source).unwrap();
        f.server.expunge(&loc.folder_path, loc.uid);
        store.remove_moved_uids(loc.folder, loc.uid_validity, &[loc.uid]).unwrap();
        assert!(store.message_location(source).is_err());
    } else {
        assert_eq!(f.reopen(), f.content);
    }

    std::fs::write(&path, [3]).unwrap();
    let readable = f.reopen();
    assert_eq!(readable.files, std::slice::from_ref(&path));
    let current = f.pool.prepare_outgoing(f.owner, &outgoing(&readable)).await.unwrap();
    assert_eq!(current[1].data, [3]);

    let moved = dir.path().join("moved.pdf");
    std::fs::rename(&path, &moved).unwrap();
    let mut opened = f.reopen();
    assert_eq!(opened.files, [path], "the missing selection must still block Send");
    assert_eq!(f.reopen(), opened);
    assert!(f.pool.send(f.owner, outgoing(&opened)).await.unwrap_err().to_string().contains("note.pdf"));
    assert!(f.server.sent().is_empty());

    let choice = opened.file_placements.remove(0);
    let copy = choice.older_copy.expect("the uploaded copy must be offered for review");
    assert_eq!(store.draft_attachments(std::slice::from_ref(&copy)).unwrap(), uploaded[1..]);
    opened.saved_attachments.insert(choice.saved_before, copy);
    opened.files.clear();
    opened.file_tokens.clear();
    let reviewed = f.close(f.owner, opened, "reviewed").await.unwrap().unwrap();
    assert!(f.pool.apply_draft_job(f.owner, reviewed).await.unwrap());
    assert_eq!(uploaded_parts(), uploaded);
    assert_eq!(std::fs::read(moved).unwrap(), [3]);

    let reopened = f.reopen();
    assert!(reopened.files.is_empty() && reopened.file_placements.is_empty());
    assert_eq!(f.reopen(), reopened);
    assert_eq!(f.pool.prepare_outgoing(f.owner, &outgoing(&reopened)).await.unwrap(), uploaded);
}

#[tokio::test]
async fn an_uploaded_forward_still_requires_review_after_offline_recloses() {
    review_after_offline_recloses(false, false).await;
}

#[tokio::test]
async fn an_uploaded_forward_still_requires_review_after_offline_recloses_and_source_removal() {
    review_after_offline_recloses(true, false).await;
}

#[tokio::test]
async fn closing_an_uploaded_forward_with_a_missing_file_still_requires_review_on_reopen() {
    review_after_offline_recloses(false, true).await;
}

async fn review_after_offline_recloses(remove_source: bool, close_missing: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("note.pdf");
    std::fs::write(&path, [2]).unwrap();
    let f = Forward::queued(vec![path.clone()], vec!["first".into()]).await;
    let store = &f.pool.store;
    let [uploaded] = store.server_draft_jobs(f.owner).unwrap().try_into().unwrap();
    assert!(f.pool.apply_draft_job(f.owner, uploaded).await.unwrap());

    std::fs::write(&path, [3]).unwrap();
    let first_offline = f.close(f.owner, f.reopen(), "first-offline").await.unwrap().unwrap();
    let opened = f.reopen();
    assert_eq!(opened.attachments_from, f.content.attachments_from);
    assert_eq!(opened.files, std::slice::from_ref(&path));
    assert!(opened.file_placements.is_empty());
    let latest = f.close(f.owner, opened, "second-offline").await.unwrap().unwrap();
    assert!(store.server_draft_job(f.owner, first_offline).unwrap().is_none());
    assert!(store.server_draft_job(f.owner, latest).unwrap().is_some());

    if remove_source {
        let source = f.content.attachments_from.unwrap();
        let loc = store.message_location(source).unwrap();
        f.server.expunge(&loc.folder_path, loc.uid);
        store.remove_moved_uids(loc.folder, loc.uid_validity, &[loc.uid]).unwrap();
    }
    std::fs::write(&path, [4]).unwrap();
    std::fs::rename(&path, dir.path().join("moved.pdf")).unwrap();
    if close_missing {
        let opened = f.reopen();
        assert_eq!(opened.files, std::slice::from_ref(&path));
        // With the file missing, the compose window saves locally without queueing an upload.
        store.save_draft_with_revision(Some(f.id), f.owner, &opened, Some("missing-file")).unwrap();
    }
    let opened = f.reopen();
    assert_eq!(opened.files, [path], "an older disk snapshot must still require review");
    let choice = opened.file_placements.first().and_then(|slot| slot.older_copy.as_ref());
    let choice = choice.expect("offer the retained copy for review");
    let parts = store.draft_attachments(std::slice::from_ref(choice)).unwrap();
    assert_eq!(parts[0].data, [3]);
    assert!(f.pool.send(f.owner, outgoing(&opened)).await.is_err());
    assert!(f.server.sent().is_empty());
}
