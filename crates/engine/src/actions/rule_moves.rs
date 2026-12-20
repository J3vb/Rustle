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
        let dest = self.store.folder(to)?;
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
            if let Err(e) = self.send_move(MoveGroup { source, messages }, &uids, &target).await {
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
    ) -> Result<(), EngineError> {
        // An Inbox-only sync may not have visited the destination in days.
        for (index, batch) in uids.chunks(UIDS_PER_COMMAND).enumerate() {
            if let Err(e) = check_destination(s, store, dest).await {
                // A later failure may leave earlier batches moved.
                unavailable.store(index == 0, Ordering::Relaxed);
                return Err(e);
            }
            self.open_source(s, store, Some(dest)).await?;
            s.move_messages(batch, &dest.path).await?;
        }
        Ok(())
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
