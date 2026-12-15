//! A copy of a message being written in the server's Drafts folder, so it can be
//! picked up in webmail or on the phone. Every copy of one draft has the Message-ID
//! `<token@rustle.invalid>` (and `X-Rustle-Draft: <token>`); a newer copy replaces
//! the old one, and sending or discarding removes it.

use std::sync::Arc;

use rustle_domain::{AccountId, FolderRole, OutgoingDraft};
use tracing::{Instrument, debug, info, info_span, warn};

use crate::actions::{MAX_ATTACHMENTS, SessionPool, read_files};
use crate::{Engine, EngineError};

/// Tokens are made by Rustle itself; anything else never reaches an IMAP command.
pub fn valid_token(token: &str) -> bool {
    (8..=64).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn search_key(token: &str) -> String {
    format!("HEADER Message-ID \"{}\"", rustle_protocol::smtp::draft_message_id(token))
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
                    let raw = self.store.get_body(src)?.unwrap_or_default();
                    rustle_protocol::mime::all_attachments(&raw)
                }
                None => Vec::new(),
            };
            attachments.extend(read_files(&draft.files).await?);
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
                        s.open_write(&path).await?;
                        let old = s.search_uids(&key).await?;
                        s.append(&path, &raw, &["\\Draft", "\\Seen"]).await?;
                        if !old.is_empty() {
                            s.open_write(&path).await?;
                            s.expunge_messages(&old).await?;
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
                        s.open_write(&path).await?;
                        let old = s.search_uids(&key).await?;
                        if !old.is_empty() {
                            s.expunge_messages(&old).await?;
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
    /// [`crate::Command::SaveDraftOnServer`]: in the background, then a sync shows the copy.
    pub(crate) fn keep_draft(self: Arc<Self>, account: AccountId, draft: OutgoingDraft, token: String) {
        tokio::spawn(async move {
            match self.pool.save_draft_on_server(account, draft, token).await {
                Ok(()) => self.spawn_sync(account),
                Err(e) => warn!(%account, error = %e, "could not keep the draft on the server"),
            }
        });
    }

    /// [`crate::Command::DeleteDraftOnServer`]: in the background, then a sync.
    pub(crate) fn drop_draft(self: Arc<Self>, account: AccountId, token: String) {
        tokio::spawn(async move {
            match self.pool.delete_draft_on_server(account, token).await {
                Ok(()) => self.spawn_sync(account),
                Err(e) => warn!(%account, error = %e, "could not remove the draft from the server"),
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_tokens_rustle_makes_reach_the_server() {
        assert!(valid_token("a1b2c3d4e5f60718"));
        for bad in ["short", "has space 12345", "quote\"12345678", "a1b2c3d4\r\nX: y", &"a".repeat(65)] {
            assert!(!valid_token(bad), "{bad}");
        }
        assert_eq!(search_key("abcdef12"), "HEADER Message-ID \"<abcdef12@rustle.invalid>\"");
    }
}
