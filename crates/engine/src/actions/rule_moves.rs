//! Claim rule matches and verify their destination before each IMAP command.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustle_domain::{Folder, FolderId, MessageId, MessageLocation};
use rustle_storage::Store;

use super::{MoveGroup, SessionPool, Target, UIDS_PER_COMMAND, folders};
use crate::{EngineError, MailSession};

pub(crate) enum RuleMove {
    Applied,
    /// No MOVE was sent. The mail is still eligible for later rules.
    Unavailable(EngineError),
}

impl SessionPool {
    /// The rule selection may have gone stale while flags or an earlier batch were sent.
    pub(crate) async fn move_for_rule(
        &self,
        from: &Folder,
        ids: &mut Vec<MessageId>,
        to: FolderId,
        generation: u32,
    ) -> Result<RuleMove, EngineError> {
        self.wait_for_flags(from.account_id).await;
        folders::check_source(&self.store, from)?;
        let dest = match self.store.folder(to) {
            Ok(dest) => dest,
            // LIST removed the destination during the wait. No MOVE was sent.
            Err(e @ rustle_storage::StoreError::NotFound(_)) => return Ok(RuleMove::Unavailable(e.into())),
            Err(e) => return Err(e.into()),
        };
        if dest.account_id != from.account_id {
            return Err(EngineError::Invalid("messages can only move within one account".into()));
        }
        if dest.uid_validity != Some(generation) {
            let error = EngineError::Invalid("Rule destination changed. Review the rule.".into());
            return Ok(RuleMove::Unavailable(error));
        }
        let (_hidden, messages) = self.store.claim_rule_moves(from, ids)?;
        ids.clear();
        ids.extend(messages.iter().map(|m| m.1));
        if let Some(&(uid, _)) = messages.first() {
            let (account, folder, uid_validity) = (from.account_id, from.id, from.uid_validity);
            let source = MessageLocation { account, folder, folder_path: from.path.clone(), uid, uid_validity };
            let uids: Vec<_> = messages.iter().map(|m| m.0).collect();
            let _leaving = self.leaving.start_in(from.id, from.uid_validity, &uids);
            let unavailable = Arc::new(AtomicBool::new(false));
            let target = Target::Rule(dest, unavailable.clone());
            if let Err(e) = self.send_move(MoveGroup { source, messages }, &uids, &target, &Arc::default()).await {
                if unavailable.load(Ordering::Relaxed) {
                    return Ok(RuleMove::Unavailable(e));
                }
                return Err(e);
            }
        }
        Ok(RuleMove::Applied)
    }
}

impl MoveGroup {
    pub(super) async fn send_rule_move(
        &self,
        s: &mut dyn MailSession,
        store: &Store,
        dest: &Folder,
        uids: &[u32],
        unavailable: &AtomicBool,
        sent: &AtomicBool,
    ) -> Result<(), EngineError> {
        // One result per command. The caller accounts for each completed batch
        // before trying another against a possibly different destination.
        debug_assert!(uids.len() <= UIDS_PER_COMMAND);
        if let Err(e) = check_destination(s, store, dest).await {
            unavailable.store(true, Ordering::Relaxed);
            return Err(e);
        }
        self.open_source(s, store, None).await?;
        // Load the connection's capabilities before taking the arrivals off
        // the queue. The next await that can yield starts the MOVE or COPY.
        let capability = match s.can_move_messages().await {
            Ok(true) => Ok(()),
            Ok(false) => Err(EngineError::Invalid("Moving mail safely requires MOVE or UIDPLUS.".into())),
            Err(error) => Err(error),
        };
        if let Err(error) = capability.and_then(|()| Self::check_move_destination(store, dest)) {
            unavailable.store(true, Ordering::Relaxed);
            return Err(error);
        }
        self.check_open_source(store, None)?;
        // Once dispatch can begin, a lost reply must not cause another copy.
        store.finish_inbox_arrivals(self.messages.iter().map(|&(_, id)| id))?;
        sent.store(true, Ordering::SeqCst);
        s.move_messages(uids, &dest.path).await
    }

    fn check_move_destination(store: &Store, dest: &Folder) -> Result<(), EngineError> {
        if store.pending_folder_renames(dest.account_id)?.iter().any(|(id, _)| *id == dest.id) {
            return Err(EngineError::Invalid(folders::RECOVERY_DEFERRED.into()));
        }
        folders::check_source(store, dest)
    }
}

async fn check_destination(s: &mut dyn MailSession, store: &Store, dest: &Folder) -> Result<(), EngineError> {
    folders::check_source(store, dest)?;
    let validity = s.examine(&dest.path).await?.uid_validity;
    if validity == 0 || dest.uid_validity != Some(validity) {
        if validity != 0 {
            store.pause_moves_to(dest)?;
        }
        return Err(EngineError::Invalid("Rule destination changed. Sync and review the rule.".into()));
    }
    Ok(())
}
