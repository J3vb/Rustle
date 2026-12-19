//! A copy of a message being written in the server's Drafts folder, so it can be
//! picked up in webmail or on the phone. Every copy of one draft has the Message-ID
//! `<token@rustle.invalid>` (and `X-Rustle-Draft: <token>`); a newer copy replaces
//! the old one, and sending or discarding removes it.

use std::sync::{Arc, PoisonError};

use rustle_domain::{AccountId, FolderRole, OutgoingDraft};
use tracing::{Instrument, debug, info, info_span, warn};

use crate::actions::{MAX_ATTACHMENTS, SessionPool, read_files};
use crate::backend::MailSession;
use crate::{Engine, EngineError};

/// Tokens are made by Rustle itself; anything else never reaches an IMAP command.
pub fn valid_token(token: &str) -> bool {
    (8..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn search_key(token: &str) -> String {
    format!("HEADER Message-ID \"{}\"", rustle_protocol::smtp::draft_message_id(token))
}

/// Remove old copies from the open folder. A server without UIDPLUS can only expunge
/// the whole folder, which would also wipe mail other programs marked deleted, so
/// there the old copy is only marked deleted.
async fn remove(s: &mut dyn MailSession, uids: &[u32]) -> Result<(), EngineError> {
    if s.can_expunge_some().await? {
        s.expunge_messages(uids).await
    } else {
        debug!("no UIDPLUS: the old copy is only marked deleted");
        s.store_flags(uids, &["\\Deleted"], &[]).await
    }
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
            let raw = self.prepare_draft_copy(account, draft, &token).await?;
            self.upload_draft_copy(account, path, raw, &token).await
        }
        .instrument(span)
        .await
    }

    async fn prepare_draft_copy(
        &self,
        account: AccountId,
        draft: OutgoingDraft,
        token: &str,
    ) -> Result<Vec<u8>, EngineError> {
        let acc = self.store.get_account(account)?;
        let mut attachments = match draft.attachments_from {
            Some(src) => {
                self.fetch_body(src).await?;
                // Never a copy on the server without the files the draft says it forwards.
                let Some(raw) = self.store.get_body(src)? else {
                    return Err(EngineError::Invalid(
                        "The original message whose attachments were forwarded is no longer available.".into(),
                    ));
                };
                rustle_protocol::mime::all_attachments(&raw)
            }
            None => Vec::new(),
        };
        attachments.extend(self.store.draft_attachments(&draft.saved_attachments)?);
        let existing: usize = attachments.iter().map(|a| a.data.len()).sum();
        if existing > MAX_ATTACHMENTS {
            return Err(EngineError::Invalid("the attachments are too big for a draft on the server".into()));
        }
        attachments.extend(read_files(&draft.files, MAX_ATTACHMENTS - existing).await.map_err(|e| {
            if e.to_string().contains("25 MB") {
                EngineError::Invalid("the attachments are too big for a draft on the server".into())
            } else {
                e
            }
        })?);
        if attachments.iter().map(|a| a.data.len()).sum::<usize>() > MAX_ATTACHMENTS {
            return Err(EngineError::Invalid("the attachments are too big for a draft on the server".into()));
        }
        let config = acc.config;
        rustle_protocol::smtp::compose_draft(&config.display_name, &config.email, &draft, &attachments, token)
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))
    }

    async fn upload_draft_copy(
        &self,
        account: AccountId,
        path: String,
        raw: Vec<u8>,
        token: &str,
    ) -> Result<(), EngineError> {
        let key = search_key(token);
        let replaced = self
            .run_once(account, |s| {
                let (path, raw, key) = (path.clone(), raw.clone(), key.clone());
                Box::pin(async move {
                    let selected = s.select(&path).await?;
                    let old = s.search_uids(&key).await?;
                    s.append(&path, &raw, &["\\Draft", "\\Seen"]).await?;
                    if !old.is_empty() {
                        let current = s.open_write(&path).await?;
                        if current.uid_validity != selected.uid_validity {
                            return Err(EngineError::Server("Drafts was renumbered during the upload".into()));
                        }
                        remove(&mut *s, &old).await?;
                    }
                    Ok(old.len())
                })
            })
            .await?;
        info!(bytes = raw.len(), replaced, "draft saved on the server");
        Ok(())
    }

    /// Remove the draft's copy from the server's Drafts folder: it was sent or thrown away.
    pub async fn delete_draft_on_server(&self, account: AccountId, token: String) -> Result<(), EngineError> {
        if !valid_token(&token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        let span = info_span!("delete_draft_on_server", %account);
        async {
            let Some(path) = self.drafts_folder(account)? else { return Ok(()) };
            let key = search_key(&token);
            let removed = self
                .run(account, |s| {
                    let (path, key) = (path.clone(), key.clone());
                    Box::pin(async move {
                        s.select(&path).await?;
                        let old = s.search_uids(&key).await?;
                        if !old.is_empty() {
                            remove(&mut *s, &old).await?;
                        }
                        Ok(old.len())
                    })
                })
                .await?;
            debug!(removed, "draft removed from the server");
            Ok(())
        }
        .instrument(span)
        .await
    }

    /// The encrypted queue keeps the complete MIME copy, never a path that
    /// might refer to a different file by the time the account is online.
    async fn queue_draft_change(
        &self,
        account: AccountId,
        token: &str,
        draft: Option<OutgoingDraft>,
    ) -> Result<bool, EngineError> {
        if !valid_token(token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        let raw = match draft {
            Some(draft) => Some(self.prepare_draft_copy(account, draft, token).await?),
            None => None,
        };
        let Some(id) = self.store.queue_server_draft(account, token, raw.as_deref())? else { return Ok(false) };
        drop(raw);
        self.apply_draft_job(account, id).await
    }

    /// No Drafts folder yet (for example during startup): wait for another sync.
    pub async fn apply_draft_job(&self, account: AccountId, id: i64) -> Result<bool, EngineError> {
        let Some(path) = self.drafts_folder(account)? else { return Ok(false) };
        let Some((token, raw)) = self.store.server_draft_job(account, id)? else { return Ok(false) };
        if !valid_token(&token) {
            return Err(EngineError::Invalid("bad draft mark".into()));
        }
        match raw {
            Some(raw) => self.upload_draft_copy(account, path, raw, &token).await?,
            None => self.delete_draft_on_server(account, token).await?,
        }
        self.store.finish_server_draft_job(account, id)?;
        Ok(true)
    }
}

impl Engine {
    /// Reserve the turn in command order, before spawning the change.
    pub(crate) fn change_server_draft(
        self: Arc<Self>,
        account: AccountId,
        token: String,
        draft: Option<OutgoingDraft>,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let turn = self.pool.draft_line.next(account);
        async move {
            let _done = turn.wait().await;
            match self.pool.queue_draft_change(account, &token, draft).await {
                Ok(true) => self.refresh_server_drafts(account),
                Ok(false) => {}
                Err(e) => warn!(%account, error = %e, "could not update the draft on the server"),
            }
        }
    }

    fn refresh_server_drafts(self: Arc<Self>, account: AccountId) {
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
                me.refresh_server_drafts(account);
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
mod tests {
    use super::*;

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

    #[tokio::test]
    async fn read_files_refuses_files_over_the_byte_budget() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("big.bin");
        std::fs::write(&file, vec![b'a'; 1024]).unwrap();
        assert!(read_files(std::slice::from_ref(&file), 1024).await.is_ok());
        assert!(read_files(std::slice::from_ref(&file), 512).await.is_err());
    }
}
