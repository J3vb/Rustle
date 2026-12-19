//! Running the mail rules (see `rustle_domain::Rule`): on new mail in an Inbox after
//! each sync, and on a whole folder when the user asks. The work on the server goes
//! through the [`SessionPool`], like the user's own clicks.

use std::collections::BTreeMap;

use rustle_domain::{AccountId, FolderId, FolderRole, MessageId, MessageSummary, NewMail, RuleAction, actions_for};
use rustle_storage::Store;
use tracing::{info, warn};

use crate::actions::{FlagChange, SessionPool};

/// The most mail one "run the rules on this folder" looks at.
const FOLDER_LIMIT: u32 = 5_000;

/// What the rules did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RulesReport {
    /// Mail a rule actually succeeded in acting on.
    pub acted: usize,
    /// Mail that left the folder (moved or to Trash).
    pub moved: Vec<MessageId>,
    /// Mail that was marked read.
    pub read: Vec<MessageId>,
    /// Folders to look at again: where mail landed, and, after a failure, where it came from.
    pub refresh: Vec<FolderId>,
    /// Mail whose move failed and needs another look.
    pub failed: Vec<MessageId>,
    /// Failed moves with a definite reply, safe to reconsider during the next rules pass.
    pub retry: Vec<MessageId>,
    /// First server error while applying the rules, if any.
    pub error: Option<String>,
}

impl RulesReport {
    fn look_again(&mut self, folder: FolderId) {
        if !self.refresh.contains(&folder) {
            self.refresh.push(folder);
        }
    }
}

/// Run the account's rules on `mail` (rows of one account). Failures are logged; the
/// mail then stays where it is.
async fn run(store: &Store, pool: &SessionPool, account: AccountId, mail: &[MessageSummary]) -> RulesReport {
    let rules = match store.rules(account) {
        Ok(r) => r,
        Err(e) => {
            warn!(%account, error = %e, "could not read the mail rules");
            return RulesReport { error: Some(e.to_string()), ..Default::default() };
        }
    };
    if !rules.iter().any(|r| r.enabled) || mail.is_empty() {
        return RulesReport::default();
    }
    // A rule never deletes for good: without a Trash folder, "to Trash" does nothing.
    let trash = match store.list_folders(account) {
        Ok(f) => f.into_iter().find(|f| f.role == Some(FolderRole::Trash) && f.selectable).map(|f| f.id),
        Err(e) => {
            warn!(%account, error = %e, "could not read the folders for the mail rules");
            return RulesReport { error: Some(e.to_string()), ..Default::default() };
        }
    };
    let (mut read, mut flag) = (Vec::new(), Vec::new());
    let mut moves: BTreeMap<FolderId, Vec<MessageId>> = BTreeMap::new();
    let mut skipped_trash = 0;
    for m in mail {
        for action in actions_for(&rules, m) {
            let to = match action {
                RuleAction::MarkRead if !m.flags.seen => {
                    read.push(m.id);
                    continue;
                }
                RuleAction::Flag if !m.flags.flagged => {
                    flag.push(m.id);
                    continue;
                }
                RuleAction::Move(to) => Some(to),
                RuleAction::Trash => {
                    if trash.is_none() {
                        skipped_trash += 1;
                    }
                    trash
                }
                _ => None,
            };
            if let Some(to) = to.filter(|to| *to != m.folder_id) {
                moves.entry(to).or_default().push(m.id);
            }
        }
    }
    if skipped_trash > 0 {
        info!(%account, mails = skipped_trash, "the account has no Trash folder, so a rule left mail where it is");
    }
    let mut report = RulesReport::default();
    let mut succeeded = std::collections::HashSet::new();
    let mut failed = false;
    if !read.is_empty() {
        let r = pool.set_flags_many(&read, FlagChange { seen: Some(true), ..Default::default() }).await;
        match r.error {
            Some(e) => {
                warn!(%account, error = %e, "a rule could not mark mail read");
                report.error.get_or_insert_with(|| e.to_string());
                failed = true;
            }
            None => {
                succeeded.extend(read.iter().copied());
                report.read = read;
            }
        }
    }
    if !flag.is_empty() {
        let r = pool.set_flags_many(&flag, FlagChange { flagged: Some(true), ..Default::default() }).await;
        match r.error {
            Some(e) => {
                warn!(%account, error = %e, "a rule could not flag mail");
                report.error.get_or_insert_with(|| e.to_string());
                failed = true;
            }
            None => {
                succeeded.extend(flag.iter().copied());
            }
        }
    }
    for (to, ids) in moves {
        match pool.move_messages(&ids, to).await {
            Ok(_) => {
                succeeded.extend(ids.iter().copied());
                report.moved.extend(ids);
                report.look_again(to);
            }
            Err(e) => {
                warn!(%account, folder = %to, error = %e, "a rule could not move mail");
                report.error.get_or_insert_with(|| e.to_string());
                if !e.connection_lost() {
                    report.retry.extend(ids.iter().copied());
                }
                report.failed.extend(ids);
                failed = true;
            }
        }
    }
    report.acted = succeeded.len();
    if failed {
        // The local rows may be gone or changed while the server said no: look again.
        for m in mail {
            report.look_again(m.folder_id);
        }
    }
    info!(%account, acted = report.acted, moved = report.moved.len(), read = report.read.len(), failed, "mail rules ran");
    report
}

/// Run the rules on mail that just arrived. Returns the new mail that is still worth a
/// notice after rules run and already-read mail has been filtered out.
pub async fn on_new_mail(
    store: &Store,
    pool: &SessionPool,
    account: AccountId,
    new: Vec<NewMail>,
) -> (Vec<NewMail>, RulesReport) {
    let mail: Vec<MessageSummary> =
        new.iter().filter_map(|n| store.message_summary(n.message).ok().flatten()).collect();
    let unread: std::collections::HashSet<_> =
        mail.iter().filter(|m| !m.flags.seen && !m.flags.deleted).map(|m| m.id).collect();
    let report = run(store, pool, account, &mail).await;
    let keep = new
        .into_iter()
        .filter(|n| {
            unread.contains(&n.message)
                && !report.moved.contains(&n.message)
                && !report.read.contains(&n.message)
                && !report.failed.contains(&n.message)
        })
        .collect();
    (keep, report)
}

/// Run the rules of the folder's account on everything stored in the folder. Rules
/// work on an Inbox only.
pub async fn on_folder(store: &Store, pool: &SessionPool, folder: FolderId) -> Result<RulesReport, crate::EngineError> {
    let f = store.folder(folder)?;
    if f.role != Some(FolderRole::Inbox) {
        return Err(crate::EngineError::Invalid("Rules work on the Inbox only.".into()));
    }
    let account = f.account_id;
    let mail = store.list_messages(folder, FOLDER_LIMIT, 0)?;
    Ok(run(store, pool, account, &mail).await)
}

impl crate::runtime::Engine {
    /// `Command::RunRules`: run the rules on a stored folder and say how it went.
    pub(crate) async fn run_rules(self: std::sync::Arc<Self>, folder: FolderId) {
        let ev = match on_folder(&self.cfg.store, &self.pool, folder).await {
            Ok(r) => {
                if let Ok(f) = self.cfg.store.folder(folder) {
                    self.clone().spawn_refresh(f.account_id, r.refresh);
                }
                crate::Event::RulesRan { folder, acted: r.acted, error: r.error }
            }
            Err(e) => {
                warn!(%folder, error = %e, "running the rules failed");
                crate::Event::RulesRan { folder, acted: 0, error: Some(e.to_string()) }
            }
        };
        let _ = self.events.send(ev).await;
    }

    /// After a sync: the rules act on the new mail first; only what is left gets a notice.
    pub(crate) async fn rules_on_new_mail(
        self: &std::sync::Arc<Self>,
        account: AccountId,
        new_mail: Vec<NewMail>,
    ) -> Vec<NewMail> {
        if new_mail.is_empty() {
            return new_mail;
        }
        let (keep, report) = on_new_mail(&self.cfg.store, &self.pool, account, new_mail).await;
        if report.acted > 0 || !report.failed.is_empty() {
            let _ = self.events.send(crate::Event::FoldersRefreshed { account }).await;
        }
        self.clone().spawn_refresh(account, report.refresh);
        keep
    }
}
