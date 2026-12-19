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
            let raw = rustle_protocol::smtp::compose_draft(
                &acc.config.display_name,
                &acc.config.email,
                &draft,
                &attachments,
                &token,
            )
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
            let key = search_key(&token);
            let replaced = self
                .run(account, |s| {
                    let (path, raw, key) = (path.clone(), raw.clone(), key.clone());
                    Box::pin(async move {
                        s.select(&path).await?;
                        let old = s.search_uids(&key).await?;
                        s.append(&path, &raw, &["\\Draft", "\\Seen"]).await?;
                        if !old.is_empty() {
                            s.open_write(&path).await?;
                            remove(&mut *s, &old).await?;
                        }
                        Ok(old.len())
                    })
                })
                .await?;
            info!(bytes = raw.len(), replaced, "draft saved on the server");
            Ok(())
        }
        .instrument(span)
        .await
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
}

impl Engine {
    /// [`crate::Command::SaveDraftOnServer`], then refresh Drafts to show the copy. Runs as a change
    /// that closing lets finish. Its place in the line is taken now, in command order.
    pub(crate) fn keep_draft(
        self: Arc<Self>,
        account: AccountId,
        draft: OutgoingDraft,
        token: String,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let turn = self.pool.draft_line.next(account);
        async move {
            let _done = turn.wait().await;
            match self.pool.save_draft_on_server(account, draft, token).await {
                Ok(()) => {
                    if let Some(drafts) = self.folder_with_role(account, FolderRole::Drafts) {
                        self.spawn_refresh(account, vec![drafts]);
                    }
                }
                Err(e) => warn!(%account, error = %e, "could not keep the draft on the server"),
            }
        }
    }

    /// [`crate::Command::DeleteDraftOnServer`], then refresh Drafts. Same line as [`Self::keep_draft`].
    pub(crate) fn drop_draft(
        self: Arc<Self>,
        account: AccountId,
        token: String,
    ) -> impl std::future::Future<Output = ()> + Send + 'static {
        let turn = self.pool.draft_line.next(account);
        async move {
            let _done = turn.wait().await;
            match self.pool.delete_draft_on_server(account, token).await {
                Ok(()) => {
                    if let Some(drafts) = self.folder_with_role(account, FolderRole::Drafts) {
                        self.spawn_refresh(account, vec![drafts]);
                    }
                }
                Err(e) => warn!(%account, error = %e, "could not remove the draft from the server"),
            }
        }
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
