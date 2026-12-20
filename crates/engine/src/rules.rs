//! Running the mail rules (see `rustle_domain::Rule`): on new mail in an Inbox after
//! each sync, and on a whole folder when the user asks. The work on the server goes
//! through the [`SessionPool`], like the user's own clicks.

use std::collections::BTreeMap;

use rustle_domain::{
    AccountId, FolderId, FolderRole, MessageId, MessageSummary, NewMail, Rule, RuleAction, actions_for,
};
use rustle_storage::Store;
use tracing::{info, warn};

use crate::actions::{FlagChange, SessionPool};

/// Keep only a batch of message summaries in memory while running manual rules.
const RULE_BATCH: u32 = 500;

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
    fn include(&mut self, batch: Self) {
        self.acted += batch.acted;
        self.moved.extend(batch.moved);
        self.read.extend(batch.read);
        self.failed.extend(batch.failed);
        self.retry.extend(batch.retry);
        for folder in batch.refresh {
            self.look_again(folder);
        }
        self.error = self.error.take().or(batch.error);
    }

    fn look_again(&mut self, folder: FolderId) {
        if !self.refresh.contains(&folder) {
            self.refresh.push(folder);
        }
    }
}

/// Resolve Trash before matching. An unavailable destination must not stop later
/// rules, and a Trash rule must never turn into a permanent delete.
fn active_rules(store: &Store, account: AccountId) -> rustle_storage::Result<Vec<Rule>> {
    let mut rules = store.rules(account)?;
    rules.retain(|r| r.enabled);
    if rules.iter().any(|r| r.action == RuleAction::Trash) {
        let folders = store.list_folders(account)?;
        if let Some(trash) = folders.iter().find(|f| f.role == Some(FolderRole::Trash) && f.selectable) {
            for rule in rules.iter_mut().filter(|r| r.action == RuleAction::Trash) {
                rule.action = RuleAction::Move(trash.id);
            }
        } else {
            rules.retain(|r| r.action != RuleAction::Trash);
            info!(%account, "skipped Trash rules because the account has no selectable Trash folder");
        }
    }
    // A deferred rename preserves the rule's folder id. Until recovery verifies
    // the mailbox, its old name might already belong to someone else's folder.
    if rules.iter().any(|r| matches!(r.action, RuleAction::Move(_))) {
        let pending = store.pending_folder_renames(account)?;
        rules.retain(|r| !matches!(r.action, RuleAction::Move(id) if pending.iter().any(|p| p.0 == id)));
    }
    Ok(rules)
}

/// Run the account's rules on a single batch of mail.
async fn run(
    pool: &SessionPool,
    account: AccountId,
    rules: &[Rule],
    mail: &[MessageSummary],
    manual: Option<&rustle_domain::Folder>,
) -> RulesReport {
    if rules.is_empty() || mail.is_empty() {
        return RulesReport::default();
    }
    let (mut read, mut flag) = (Vec::new(), Vec::new());
    let mut moves: BTreeMap<FolderId, Vec<MessageId>> = BTreeMap::new();
    for m in mail {
        for action in actions_for(rules, m) {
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
                _ => None,
            };
            if let Some(to) = to.filter(|to| *to != m.folder_id) {
                moves.entry(to).or_default().push(m.id);
            }
        }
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
    for (to, mut ids) in moves {
        let result = match manual {
            Some(folder) => pool.move_for_rule(folder, &mut ids, to).await,
            None => pool.move_messages(&ids, to).await,
        };
        match result {
            Ok(_) if ids.is_empty() => continue,
            Ok(_) => {
                succeeded.extend(ids.iter().copied());
                report.moved.extend(ids);
                report.look_again(to);
            }
            Err(e) => {
                warn!(%account, folder = %to, error = %e, "a rule could not move mail");
                report.error.get_or_insert_with(|| e.to_string());
                if e.move_may_have_applied() {
                    report.look_again(to);
                } else {
                    report.retry.extend(ids.iter().copied());
                }
                report.failed.extend(ids);
                failed = true;
            }
        }
    }
    report.acted = succeeded.len();
    if failed {
        // A server error can leave part of the batch changed. Look again.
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
    let mut mail: Vec<MessageSummary> =
        new.iter().filter_map(|n| store.message_summary(n.message).ok().flatten()).collect();
    let unread: std::collections::HashSet<_> =
        mail.iter().filter(|m| !m.flags.seen && !m.flags.deleted).map(|m| m.id).collect();
    let automatic = active_rules(store, account).and_then(|rules| {
        if !rules.is_empty() {
            let ambiguous = store.ambiguous_returns(account)?;
            mail.retain(|m| !ambiguous.contains(&m.id));
        }
        Ok(rules)
    });
    let report = match automatic {
        Ok(rules) => run(pool, account, &rules, &mail, None).await,
        Err(e) => {
            warn!(%account, error = %e, "could not read the mail rules");
            RulesReport { error: Some(e.to_string()), ..Default::default() }
        }
    };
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
    let rules = active_rules(store, account)?;
    let mut report = RulesReport::default();
    if rules.is_empty() {
        return Ok(report);
    }
    let mut through = u32::MAX;
    loop {
        let mail = match store.rule_batch(&f, through, RULE_BATCH) {
            Ok(mail) => mail,
            Err(e) => {
                // Earlier batches may have moved mail. Keep their counts and refresh requests.
                warn!(%folder, error = %e, "could not read the next batch for mail rules");
                report.error.get_or_insert_with(|| e.to_string());
                break;
            }
        };
        let Some(last) = mail.last() else { break };
        report.include(run(pool, account, &rules, &mail, Some(&f)).await);
        let Some(next) = last.uid.checked_sub(1) else { break };
        through = next;
        tokio::task::yield_now().await;
    }
    Ok(report)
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
