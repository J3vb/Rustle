//! A copy of a message being written in the server's Drafts folder, so it can be
//! picked up in webmail or on the phone. Every copy of one draft has the Message-ID
//! `<token@rustle.invalid>` (and `X-Rustle-Draft: <token>`); a newer copy replaces
//! the old one, and sending or discarding removes it.

use std::sync::{Arc, PoisonError};

use rustle_domain::{AccountId, FolderRole, OutgoingAttachment, OutgoingDraft};
use tracing::{Instrument, debug, info, info_span, warn};

use crate::actions::{MAX_ATTACHMENTS, SessionPool, read_files};
use crate::backend::MailSession;
use crate::{Engine, EngineError, Event};

/// Tokens are made by Rustle itself; anything else never reaches an IMAP command.
pub fn valid_token(token: &str) -> bool {
    (8..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn attachments_too_big() -> EngineError {
    EngineError::Invalid("the attachments are too big for a draft on the server".into())
}

fn search_key(token: &str) -> String {
    format!("HEADER Message-ID \"{}\"", rustle_protocol::smtp::draft_message_id(token))
}

/// Bound the wait on slow local files without ever queuing paths for a retry.
async fn snapshot(
    parts: impl Future<Output = Result<Vec<OutgoingAttachment>, EngineError>>,
) -> Result<Vec<OutgoingAttachment>, EngineError> {
    tokio::time::timeout(std::time::Duration::from_secs(5), parts)
        .await
        .map_err(|_| EngineError::Invalid("Reading the draft attachments timed out.".into()))?
}

/// Only queued operations can be superseded while awaiting an IMAP reply.
#[derive(Clone)]
struct DraftJob {
    store: rustle_storage::Store,
    account: AccountId,
    id: i64,
    token: String,
}

fn still_current(job: Option<&DraftJob>) -> Result<bool, EngineError> {
    let Some(job) = job else { return Ok(true) };
    Ok(job.store.server_draft_job_is_current(job.account, job.id, &job.token)?)
}

/// Remove old copies from the open folder. A server without UIDPLUS can only expunge
/// the whole folder, which would also wipe mail other programs marked deleted, so
/// there the old copy is only marked deleted.
async fn remove(s: &mut dyn MailSession, uids: &[u32], job: Option<&DraftJob>) -> Result<bool, EngineError> {
    let uidplus = s.can_expunge_some().await?;
    if !still_current(job)? {
        return Ok(false);
    }
    if uidplus {
        s.expunge_messages(uids).await?;
    } else {
        debug!("no UIDPLUS: the old copy is only marked deleted");
        s.store_flags(uids, &["\\Deleted"], &[]).await?;
    }
    Ok(true)
}

impl SessionPool {
    /// The account's Drafts folder on the server, if it has one.
    fn drafts_folder(&self, account: AccountId) -> Result<Option<String>, EngineError> {
        let folders = self.store.list_folders(account)?;
        Ok(folders.into_iter().find(|f| f.role == Some(FolderRole::Drafts)).map(|f| f.path))
    }

    /// Put this version of the draft in the server's Drafts folder, in place of the last one.
    pub async fn save_draft_on_server(
        &self,
        account: AccountId,
        draft: OutgoingDraft,
        token: String,
    ) -> Result<(), EngineError> {
        if !valid_token(&token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        let span = info_span!("save_draft_on_server", %account);
        async {
            let Some(path) = self.drafts_folder(account)? else {
                info!("no Drafts folder on the server; the draft stays on this computer");
                return Ok(());
            };
            if let Some(src) = draft.attachments_from
                && !self.store.has_forward_source(src)?
            {
                self.fetch_body(src).await?;
            }
            let local = self.local_draft_parts(&draft).await?;
            let raw = self.compose_draft_copy(account, &draft, &token, local)?;
            self.upload_draft_copy(account, path, raw, &token, None).await.map(|_| ())
        }
        .instrument(span)
        .await
    }

    async fn local_draft_parts(&self, draft: &OutgoingDraft) -> Result<Vec<OutgoingAttachment>, EngineError> {
        let attachments = self.store.draft_attachments(&draft.saved_attachments)?;
        let existing: usize = attachments.iter().map(|a| a.data.len()).sum();
        let budget = MAX_ATTACHMENTS.checked_sub(existing).ok_or_else(attachments_too_big)?;
        let files = read_files(&draft.files, budget)
            .await
            .map_err(|e| if e.to_string().contains("25 MB") { attachments_too_big() } else { e })?;
        Ok(rustle_domain::merge_attachments(attachments, files, &draft.file_placements))
    }

    /// Compose using only bytes already here. A queued forward missing the
    /// original will reach this point once IMAP has supplied that message.
    fn compose_draft_copy(
        &self,
        account: AccountId,
        draft: &OutgoingDraft,
        token: &str,
        local: Vec<OutgoingAttachment>,
    ) -> Result<Vec<u8>, EngineError> {
        let mut attachments = Vec::new();
        if let Some(src) = draft.attachments_from {
            let raw = self.store.forward_source(src)?.ok_or_else(|| {
                EngineError::Invalid("The original message whose attachments were forwarded is unavailable.".into())
            })?;
            attachments = rustle_protocol::mime::all_attachments(&raw);
            if attachments.is_empty() {
                return Err(EngineError::Invalid("The original attachments could not be read.".into()));
            }
        }
        attachments.extend(local);
        if attachments.iter().map(|a| a.data.len()).sum::<usize>() > MAX_ATTACHMENTS {
            return Err(attachments_too_big());
        }
        let config = self.store.get_account(account)?.config;
        rustle_protocol::smtp::compose_draft(&config.display_name, &config.email, draft, &attachments, token)
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))
    }

    async fn upload_draft_copy(
        &self,
        account: AccountId,
        path: String,
        raw: Vec<u8>,
        token: &str,
        job: Option<DraftJob>,
    ) -> Result<bool, EngineError> {
        let key = search_key(token);
        let replaced = self
            .run_once(account, |s| {
                let (path, raw, key, job) = (path.clone(), raw.clone(), key.clone(), job.clone());
                Box::pin(async move {
                    if !still_current(job.as_ref())? {
                        return Ok(None);
                    }
                    let selected = s.select(&path).await?;
                    let old = s.search_uids(&key).await?;
                    // A newer close may have replaced this job during SELECT or SEARCH.
                    if !still_current(job.as_ref())? {
                        return Ok(None);
                    }
                    s.append(&path, &raw, &["\\Draft", "\\Seen"]).await?;
                    if !old.is_empty() {
                        let current = s.open_write(&path).await?;
                        if current.uid_validity != selected.uid_validity {
                            return Err(EngineError::Server("Drafts was renumbered during the upload".into()));
                        }
                        if !remove(&mut *s, &old, job.as_ref()).await? {
                            return Ok(None);
                        }
                    }
                    Ok(Some(old.len()))
                })
            })
            .await?;
        let Some(replaced) = replaced else { return Ok(false) };
        info!(bytes = raw.len(), replaced, "draft saved on the server");
        Ok(true)
    }

    /// Remove the draft's copy from the server's Drafts folder: it was sent or thrown away.
    pub async fn delete_draft_on_server(&self, account: AccountId, token: String) -> Result<(), EngineError> {
        self.delete_draft_copy(account, token, None).await.map(|_| ())
    }

    async fn delete_draft_copy(
        &self,
        account: AccountId,
        token: String,
        job: Option<DraftJob>,
    ) -> Result<bool, EngineError> {
        if !valid_token(&token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        let span = info_span!("delete_draft_on_server", %account);
        async {
            let Some(path) = self.drafts_folder(account)? else { return Ok(false) };
            let key = search_key(&token);
            let removed = self
                .run(account, |s| {
                    let (path, key, job) = (path.clone(), key.clone(), job.clone());
                    Box::pin(async move {
                        if !still_current(job.as_ref())? {
                            return Ok(None);
                        }
                        s.select(&path).await?;
                        let old = s.search_uids(&key).await?;
                        if !old.is_empty() && !remove(&mut *s, &old, job.as_ref()).await? {
                            return Ok(None);
                        }
                        Ok(Some(old.len()))
                    })
                })
                .await?;
            let Some(removed) = removed else { return Ok(false) };
            debug!(removed, "draft removed from the server");
            Ok(true)
        }
        .instrument(span)
        .await
    }

    /// Record the change in command order, before waiting for a connection
    /// or for any earlier network operation. Never retry from a mutable path.
    async fn queue_draft_change(
        &self,
        account: AccountId,
        token: &str,
        draft: Option<OutgoingDraft>,
    ) -> Result<Option<i64>, EngineError> {
        if !valid_token(token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        let Some(draft) = draft else { return Ok(self.store.queued_server_delete(account, token)?) };
        let revision = draft.upload_revision.as_deref();
        if !self.store.begin_server_upload(account, token, revision)? && revision.is_some() {
            return Ok(None);
        }
        let local = snapshot(self.local_draft_parts(&draft)).await?;
        if let Some(src) = draft.attachments_from
            && !self.store.has_forward_source(src)?
        {
            // A server change can remove the source while the editor is still
            // open. Never queue a download for a message that no longer exists.
            self.store.message_location(src)?;
            return Ok(self.store.queue_server_forward(account, token, draft, &local)?);
        }
        let raw = self.compose_draft_copy(account, &draft, token, local)?;
        Ok(self.store.queue_draft_copy(account, token, &draft, &raw)?)
    }

    /// No Drafts folder yet (for example during startup): wait for another sync.
    pub async fn apply_draft_job(&self, account: AccountId, id: i64) -> Result<bool, EngineError> {
        let Some(path) = self.drafts_folder(account)? else { return Ok(false) };
        if let Some((token, draft, local)) = self.store.pending_server_forward(account, id)? {
            if !valid_token(&token) {
                return Err(EngineError::Invalid("bad draft mark".into()));
            }
            let Some(src) = draft.attachments_from else {
                return Err(EngineError::Invalid("missing forwarded message".into()));
            };
            if !self.store.has_forward_source(src)? {
                self.fetch_body(src).await?;
            }
            let raw = self.compose_draft_copy(account, &draft, &token, local)?;
            self.store.finish_server_forward(account, id, &raw)?;
        }
        let Some((token, raw)) = self.store.server_draft_job(account, id)? else { return Ok(false) };
        if !valid_token(&token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        let job = Some(DraftJob { store: self.store.clone(), account, id, token: token.clone() });
        let applied = match raw {
            Some(raw) => self.upload_draft_copy(account, path, raw, &token, job).await?,
            None => self.delete_draft_copy(account, token, job).await?,
        };
        if !applied {
            return Ok(false);
        }
        self.store.finish_server_draft_job(account, id)?;
        Ok(true)
    }
}

impl Engine {
    /// Only the IMAP side waits in the account's line. Shutdown can abandon
    /// that wait without losing a newer close or reviving an older upload.
    pub(crate) async fn change_server_draft(
        self: Arc<Self>,
        account: AccountId,
        token: String,
        draft: Option<OutgoingDraft>,
        busy: &mut tokio::task::JoinSet<()>,
    ) {
        let uploading = draft.is_some();
        let id = match self.pool.queue_draft_change(account, &token, draft).await {
            Ok(Some(id)) => id,
            Ok(None) => return,
            Err(e) => {
                warn!(%account, error = %e.for_log(), "could not queue the draft change");
                if uploading {
                    let _ = self.events.send(Event::DraftCopyFailed).await;
                }
                return;
            }
        };
        if uploading {
            let _ = self.events.send(Event::DraftCopyChanged).await;
        }
        let turn = self.pool.draft_line.next(account);
        busy.spawn(async move {
            let _done = turn.wait().await;
            match self.pool.apply_draft_job(account, id).await {
                Ok(true) => self.refresh_server_drafts(account).await,
                Ok(false) => {}
                Err(e) => warn!(%account, error = %e.for_log(), "could not update the draft on the server"),
            }
        });
    }

    async fn refresh_server_drafts(self: Arc<Self>, account: AccountId) {
        // A deferred forward may only now have acquired its original attachments.
        let _ = self.events.send(Event::DraftCopyChanged).await;
        if let Some(drafts) = self.folder_with_role(account, FolderRole::Drafts) {
            self.spawn_refresh(account, vec![drafts]);
        }
    }

    /// A successful sync after reconnect or restart replays outstanding changes
    /// on the same per-account line as saves and discards.
    pub(crate) fn retry_server_drafts(self: &Arc<Self>, account: AccountId) {
        let jobs = match self.cfg.store.server_draft_jobs(account) {
            Ok(jobs) if jobs.is_empty() => return,
            Ok(jobs) => jobs,
            Err(e) => return warn!(%account, error = %e, "could not read pending draft changes"),
        };
        let turn = self.pool.draft_line.next(account);
        let me = self.clone();
        self.spawn_reading(async move {
            let _done = turn.wait().await;
            let mut changed = false;
            for id in jobs {
                match me.pool.apply_draft_job(account, id).await {
                    Ok(applied) => changed |= applied,
                    Err(e) => {
                        warn!(%account, error = %e, "server draft change still pending");
                        if e.needs_sign_in() || e.connection_lost() {
                            break;
                        }
                    }
                }
            }
            if changed {
                me.refresh_server_drafts(account).await;
            }
        });
    }
}

/// A place in the line of server-draft jobs. They run one after the other per account,
/// in the order the commands came: a save and then a delete of one draft run at the same
/// time on the account's two connections would otherwise leave the copy behind.
pub(crate) struct DraftTurn {
    before: Option<tokio::sync::oneshot::Receiver<()>>,
    done: tokio::sync::oneshot::Sender<()>,
}

impl DraftTurn {
    /// Wait for the job before this one. Dropping what this gives back lets the next one go.
    pub(crate) async fn wait(self) -> tokio::sync::oneshot::Sender<()> {
        if let Some(before) = self.before {
            let _ = before.await;
        }
        self.done
    }
}

/// Per-account line of server-draft jobs: one stalled account never blocks another.
#[derive(Default)]
pub(crate) struct DraftLine(std::sync::Mutex<std::collections::HashMap<AccountId, tokio::sync::oneshot::Receiver<()>>>);

impl DraftLine {
    /// Take the next place in the account's line. Called in command order, before spawning.
    pub(crate) fn next(&self, account: AccountId) -> DraftTurn {
        let (done, next) = tokio::sync::oneshot::channel();
        let before = self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(account, next);
        DraftTurn { before, done }
    }
}

#[cfg(test)]
mod forward_tests;
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_reopened_offline_forward_can_replace_its_copy_after_imap_changes() {
        reopen_forward(false).await;
    }

    #[tokio::test]
    async fn a_forward_sends_the_replacement_and_never_its_same_named_predecessor() {
        reopen_forward(true).await;
    }

    async fn reopen_forward(replace: bool) {
        use rustle_accounts::{MemorySecrets, OAuthClients, SecretKind, SecretStore, StoredCredentials, preset};
        use rustle_domain::{DraftContent, Provider};
        use rustle_protocol::{mime::all_attachments, smtp::compose_draft};

        use crate::fake::FakeBackend;

        let store = rustle_storage::Store::open_in_memory().unwrap();
        let mut cfg = preset(Provider::Telenet, "me@telenet.be", "Me");
        let account = store.insert_account(&cfg).unwrap();
        let secrets = Arc::new(MemorySecrets::default());
        secrets.set(account, SecretKind::Password, "pw").unwrap();
        let creds = Arc::new(StoredCredentials::new(secrets, OAuthClients::default()));
        let server = FakeBackend::new();
        server.add_folder("INBOX", Some(FolderRole::Inbox));
        server.add_folder("Drafts", Some(FolderRole::Drafts));
        let mut parts = [
            OutgoingAttachment { filename: "invoice.pdf".into(), mime: "application/pdf".into(), data: vec![1] },
            OutgoingAttachment { filename: "note.pdf".into(), mime: "application/pdf".into(), data: vec![2] },
        ];
        let raw = compose_draft("A", "a@example.org", &OutgoingDraft::default(), &parts[..1], "original1").unwrap();
        server.deliver_with_raw("INBOX", "Invoice", "a@example.org", 100, raw.clone());
        let owner = store.get_account(account).unwrap();
        crate::sync_account(&store, &server, creds.as_ref(), &owner, &crate::SyncOptions::default()).await.unwrap();
        let inbox = store.list_folders(account).unwrap().into_iter().find(|f| f.path == "INBOX").unwrap();
        let src = store.list_messages(inbox.id, 1, 0).unwrap()[0].id;
        store.save_body(src, &raw).unwrap();
        let pool = SessionPool::new(store.clone(), Arc::new(server.clone()), creds);
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        std::fs::create_dir(&old).unwrap();
        let file = old.join("note.pdf");
        std::fs::write(&file, [2]).unwrap();
        let content = DraftContent {
            kind: "forward".into(),
            server_account: Some(account),
            server_token: Some("offline1".into()),
            attachments_from: Some(src),
            attachment_names: vec!["invoice.pdf".into()],
            files: vec![file.clone()],
            ..Default::default()
        };
        let local = store.save_draft(None, account, &content).unwrap();
        let original = OutgoingDraft { attachments_from: Some(src), files: vec![file.clone()], ..Default::default() };
        let first = pool.queue_draft_change(account, "offline1", Some(original)).await.unwrap().unwrap();
        server.fail_actions(true);
        assert!(pool.apply_draft_job(account, first).await.is_err());
        assert!(store.server_draft_job(account, first).unwrap().unwrap().1.is_some());

        cfg.imap.host = "new.example.org".into();
        store.set_servers(account, &cfg.imap, &cfg.smtp).unwrap();
        store.upsert_folder(account, "Drafts", None, Some(FolderRole::Drafts)).unwrap();
        let replacement = dir.path().join("note.pdf");
        if replace {
            // The editor stayed open during the IMAP switch and still has the old token.
            std::fs::write(&replacement, [3]).unwrap();
            let mut editor = content;
            editor.files = vec![replacement.clone()];
            store.save_draft(Some(local), account, &editor).unwrap();
            parts[1].data = vec![3];
        } else {
            std::fs::remove_file(file).unwrap();
        }
        assert!(!store.has_body(src).unwrap());
        let files = if replace { vec![replacement.clone()] } else { Vec::new() };
        let stale = OutgoingDraft { attachments_from: Some(src), files, ..Default::default() };
        assert!(pool.queue_draft_change(account, "offline1", Some(stale)).await.is_err());
        let mut opened = store.resume_draft(local, all_attachments).unwrap().unwrap().content;
        assert!(opened.server_token.is_none());
        assert!(opened.attachments_from.is_none());
        assert!(opened.attachment_names.is_empty());
        if replace {
            assert_eq!(opened.files, [replacement]);
            assert_eq!(store.draft_attachments(&opened.saved_attachments).unwrap(), parts[..1]);
        } else {
            assert!(opened.files.is_empty());
            assert_eq!(store.draft_attachments(&opened.saved_attachments).unwrap(), parts);
        }
        assert_eq!(store.resume_draft(local, all_attachments).unwrap().unwrap().content, opened);
        assert!(store.local_only_drafts().unwrap().contains(&local));
        assert!(store.server_draft_jobs(account).unwrap().is_empty());
        assert!(server.uids("Drafts").is_empty());

        opened.server_token = Some("reviewed1".into());
        opened.server_account = Some(account);
        store.save_draft(Some(local), account, &opened).unwrap();
        let edited = OutgoingDraft {
            to: vec!["anna@example.be".into()],
            saved_attachments: opened.saved_attachments,
            files: opened.files,
            ..Default::default()
        };
        let next = pool.queue_draft_change(account, "reviewed1", Some(edited.clone())).await.unwrap().unwrap();
        assert!(!store.local_only_drafts().unwrap().contains(&local));
        assert!(store.pending_server_forward(account, next).unwrap().is_none());
        server.fail_actions(false);
        assert!(pool.apply_draft_job(account, next).await.unwrap());
        let uids = server.uids("Drafts");
        assert_eq!(uids.len(), 1);
        assert_eq!(all_attachments(&server.raw("Drafts", uids[0]).unwrap()), parts);
        pool.send(account, edited).await.unwrap();
        assert_eq!(all_attachments(&server.sent()[0]), parts);
    }

    #[tokio::test]
    async fn server_draft_jobs_run_in_the_order_they_came() {
        let line = DraftLine::default();
        let a1 = AccountId(1);
        let a2 = AccountId(2);
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (first, second) = (line.next(a1), line.next(a1));
        let other = line.next(a2);
        // The second for account 1 waits for the first, while account 2 proceeds immediately.
        let l2 = log.clone();
        let later = tokio::spawn(async move {
            let _done = second.wait().await;
            l2.lock().unwrap().push("delete");
        });
        let _other_done = other.wait().await;
        tokio::task::yield_now().await;
        assert!(log.lock().unwrap().is_empty(), "the delete waits for the save");
        let done = first.wait().await;
        log.lock().unwrap().push("save");
        drop(done);
        later.await.unwrap();
        assert_eq!(*log.lock().unwrap(), ["save", "delete"]);
    }

    #[test]
    fn only_tokens_rustle_makes_reach_the_server() {
        assert!(valid_token("a1b2c3d4e5f60718"));
        for bad in ["short", "has space 12345", "quote\"12345678", "a1b2c3d4\r\nX: y", &"a".repeat(65)] {
            assert!(!valid_token(bad), "{bad}");
        }
        assert_eq!(search_key("abcdef12"), "HEADER Message-ID \"<abcdef12@rustle.invalid>\"");
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_local_file_times_out_before_shutdown_can_wait_on_it() {
        let late = async {
            tokio::time::sleep(std::time::Duration::from_secs(7)).await;
            Ok(Vec::new())
        };
        let started = tokio::time::Instant::now();
        let error = snapshot(late).await.unwrap_err();
        assert!(error.to_string().contains("timed out"));
        assert_eq!(started.elapsed(), std::time::Duration::from_secs(5));
    }

    #[tokio::test]
    async fn read_files_refuses_files_over_the_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        std::fs::write(&file, vec![b'a'; 1024]).unwrap();
        assert!(read_files(std::slice::from_ref(&file), 1024).await.is_ok());
        assert!(read_files(std::slice::from_ref(&file), 512).await.is_err());
    }
}
