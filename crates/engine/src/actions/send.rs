//! Sending a message, and putting the copy of it in Sent.

use std::sync::Arc;

use rustle_domain::{AccountId, FolderRole, OutgoingAttachment, OutgoingDraft, Provider};
use rustle_storage::SentCopy;
use tracing::{Instrument, info, info_span, warn};

use super::{FlagChange, SessionPool};
use crate::EngineError;
use crate::outbox::{after_failed_copy, now_ms};

/// What happened after a message went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendReport {
    /// A copy was put in the Sent folder by Rustle (Gmail and Outlook do this themselves).
    pub saved_copy: bool,
    /// Rustle had to save the copy and could not (or found no Sent folder): the mail went
    /// out, but there is no copy of it in Sent.
    pub copy_failed: bool,
}

pub const MAX_ATTACHMENTS: usize = 18 * 1_048_576;

/// Read the files picked in the compose screen without ever reading more than `max_bytes`
/// total into memory.
pub(crate) async fn read_files(
    paths: &[std::path::PathBuf],
    max_bytes: usize,
) -> Result<Vec<OutgoingAttachment>, EngineError> {
    use tokio::io::AsyncReadExt;
    let mut out = Vec::new();
    let mut remaining = max_bytes;
    for path in paths {
        let filename =
            path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "attachment".into());
        let unreadable = |e: std::io::Error| {
            warn!(kind = ?e.kind(), "could not read a picked file");
            EngineError::Invalid(format!("Could not read {filename}: {e}"))
        };
        let meta = tokio::fs::metadata(path).await.map_err(unreadable)?;
        if meta.len() > remaining as u64 {
            let over = (max_bytes - remaining) as u64 + meta.len();
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                over.div_ceil(1_048_576)
            )));
        }
        let file = tokio::fs::File::open(path).await.map_err(unreadable)?;
        let mut data = Vec::with_capacity((meta.len() as usize).min(remaining));
        let limit = (remaining as u64).saturating_add(1);
        file.take(limit).read_to_end(&mut data).await.map_err(unreadable)?;
        if data.len() > remaining {
            let over = (max_bytes - remaining).saturating_add(data.len());
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                over.div_ceil(1_048_576)
            )));
        }
        remaining -= data.len();
        let mime = rustle_protocol::mime::mime_for_name(&filename).to_string();
        out.push(OutgoingAttachment { filename, mime, data });
    }
    Ok(out)
}

impl SessionPool {
    /// Validate the addresses and attachments before accepting the message.
    pub async fn check_outgoing(&self, account: AccountId, draft: &OutgoingDraft) -> Result<(), EngineError> {
        self.prepare_outgoing(account, draft).await.map(|_| ())
    }

    /// Put the original's formatting under a reply or forward, while the original is
    /// still here. Without it the message goes out as written.
    pub(crate) fn add_original(&self, draft: &mut OutgoingDraft, attachments: &[OutgoingAttachment]) {
        let Some(quoted) = &draft.quoted else { return };
        let used: usize = attachments.iter().map(|a| a.data.len()).sum();
        match self.store.forward_source(quoted.message) {
            Ok(Some(raw)) => {
                let room = MAX_ATTACHMENTS.saturating_sub(used);
                if let Some((html, pictures)) = rustle_protocol::quoting::with_original(quoted, &raw, room) {
                    info!(pictures = pictures.len(), "the original's formatting goes along");
                    draft.html = Some(html);
                    draft.pictures = pictures;
                }
            }
            Ok(None) => info!("the quoted mail is gone: sent without its formatting"),
            Err(e) => warn!(error = %e, "could not read the quoted mail: sent without its formatting"),
        }
    }

    /// Take a bounded copy before acknowledging the send. A scheduled message
    /// and every retry use these bytes even if a file or the original mail moves.
    pub(crate) async fn prepare_outgoing(
        &self,
        account: AccountId,
        draft: &OutgoingDraft,
    ) -> Result<Vec<OutgoingAttachment>, EngineError> {
        let acc = self.store.get_account(account)?;
        rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, draft, &[])
            .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
        let mut attachments = match draft.attachments_from {
            Some(src) => {
                // An open forward keeps its original, also when that moved or was deleted since.
                if !self.store.has_forward_source(src)? {
                    match self.fetch_body(src).await {
                        Ok(()) => {}
                        Err(EngineError::Store(rustle_storage::StoreError::NotFound(_))) => {
                            return Err(EngineError::Invalid(
                                "The original message whose attachments were forwarded was deleted.".into(),
                            ));
                        }
                        Err(EngineError::Server(msg)) if msg.contains("no longer on the server") => {
                            return Err(EngineError::Invalid(
                                "The original message whose attachments were forwarded is no longer on the server."
                                    .into(),
                            ));
                        }
                        Err(e) => return Err(e),
                    }
                }
                let Some(raw) = self.store.forward_source(src)? else {
                    return Err(EngineError::Invalid(
                        "The original message whose attachments were forwarded is no longer available.".into(),
                    ));
                };
                let parts = rustle_protocol::mime::all_attachments(&raw);
                if parts.is_empty() {
                    return Err(EngineError::Invalid("The original attachments could not be read.".into()));
                }
                parts
            }
            None => Vec::new(),
        };
        let saved = self.store.draft_attachments(&draft.saved_attachments)?;
        let existing: usize = attachments.iter().chain(&saved).map(|a| a.data.len()).sum();
        if existing > MAX_ATTACHMENTS {
            return Err(EngineError::Invalid(format!(
                "The attachments are {} MB together. Most mail servers take at most 25 MB.",
                existing.div_ceil(1_048_576)
            )));
        }
        let files = read_files(&draft.files, MAX_ATTACHMENTS - existing).await?;
        attachments.extend(rustle_domain::merge_attachments(saved, files, &draft.file_placements));
        Ok(attachments)
    }

    /// Send a message, keep a copy in Sent, and mark the original as answered.
    pub async fn send(&self, account: AccountId, draft: OutgoingDraft) -> Result<SendReport, EngineError> {
        self.send_then(account, draft, || {}).await
    }

    /// [`Self::send`], with `gone_out` called the moment the mail server has taken the
    /// message. The copy in Sent and the answered mark come after that and can wait for a
    /// connection that is in use; whoever keeps track of the message must not wait with them.
    pub async fn send_then(
        &self,
        account: AccountId,
        mut draft: OutgoingDraft,
        gone_out: impl FnOnce() + Send,
    ) -> Result<SendReport, EngineError> {
        let attachments = self.prepare_outgoing(account, &draft).await?;
        self.add_original(&mut draft, &attachments);
        self.send_prepared(account, draft, attachments, |_| {
            gone_out();
            None
        })
        .await
    }

    /// `gone_out` gets the copy that still has to go into Sent (`None`: the provider keeps
    /// one itself). When it writes that copy down it returns its id, and a copy that does
    /// not get there now is tried again later ([`Self::save_sent_copy`]).
    pub(crate) async fn send_prepared(
        &self,
        account: AccountId,
        draft: OutgoingDraft,
        attachments: Vec<OutgoingAttachment>,
        gone_out: impl FnOnce(Option<&[u8]>) -> Option<i64> + Send,
    ) -> Result<SendReport, EngineError> {
        let span = info_span!("send", %account, to = draft.to.len(), cc = draft.cc.len(), bcc = draft.bcc.len());
        async {
            let acc = self.store.get_account(account)?;
            let composed =
                rustle_protocol::smtp::compose(&acc.config.display_name, &acc.config.email, &draft, &attachments)
                    .map_err(|e| EngineError::Invalid(e.to_string().replace("smtp: ", "")))?;
            let (message, raw) = (composed.message, composed.sent_copy);
            let creds = self.credentials.credentials(&acc).await?;
            if let Err(e) = self.backend.send(&acc, &creds, message).await {
                if e.is_auth() {
                    self.credentials.invalidate(account);
                }
                return Err(e);
            }
            info!(bytes = raw.len(), attachments = attachments.len(), "message sent");
            let provider_saves = matches!(acc.config.provider, Provider::Gmail | Provider::Microsoft);
            let waiting = gone_out((!provider_saves).then_some(raw.as_slice()));
            // From here on nothing is an error any more: the mail went out.
            // The mark goes first: a large copy can take longer than closing or locking waits,
            // and only the copy is tried again later.
            if let Some(original) = draft.replying_to
                && let Err(e) =
                    self.set_flags(original, FlagChange { answered: Some(true), ..Default::default() }).await
            {
                warn!(error = %e, "could not mark the original as answered");
            }
            let mut saved_copy = false;
            if !provider_saves {
                let noted = match self.append_to_sent(account, &raw, false).await {
                    Ok(()) => {
                        saved_copy = true;
                        waiting.map(|id| self.store.sent_copy_done(id))
                    }
                    Err(e) => {
                        warn!(error = %e, tried_again = waiting.is_some(), "sent, but could not save a copy in Sent");
                        let (refused, pause) = after_failed_copy(&e, 0);
                        waiting.map(|id| self.store.sent_copy_failed(id, refused, now_ms() + pause.as_millis() as i64))
                    }
                };
                if let Some(Err(e)) = noted {
                    warn!(error = %e, "could not update the waiting copy");
                }
            }
            let copy_failed = !provider_saves && !saved_copy;
            Ok(SendReport { saved_copy, copy_failed })
        }
        .instrument(span)
        .await
    }
    /// One more try for a copy that did not get into Sent. It looks first, so a copy whose
    /// "saved" answer was lost is not put there twice.
    pub(crate) async fn save_sent_copy(&self, copy: &SentCopy) -> Result<(), EngineError> {
        self.append_to_sent(copy.account, &copy.raw, true).await
    }

    async fn append_to_sent(&self, account: AccountId, raw: &[u8], look_first: bool) -> Result<(), EngineError> {
        let path = self
            .store
            .list_folders(account)?
            .into_iter()
            .find(|f| f.role == Some(FolderRole::Sent))
            .map(|f| f.path)
            .ok_or_else(|| EngineError::Invalid("no Sent folder found".into()))?;
        // Only an id that can go into an IMAP search as it is.
        let id = rustle_protocol::headers::parse(raw)
            .message_id
            .filter(|id| look_first && id.bytes().all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\'));
        let raw: Arc<[u8]> = raw.into();
        self.run_once(account, |s| {
            let (path, raw, id) = (path.clone(), raw.clone(), id.clone());
            Box::pin(async move {
                if let Some(id) = id {
                    s.examine(&path).await?;
                    if !s.search_uids(&format!("HEADER Message-ID \"{id}\"")).await?.is_empty() {
                        return Ok(());
                    }
                }
                s.append(&path, &raw, &["\\Seen"]).await
            })
        })
        .await
    }
}
