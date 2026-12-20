//! Running the mail rules (see `rustle_domain::Rule`): on new mail in an Inbox after
//! each sync, and on a whole folder when the user asks. The work on the server goes
//! through the [`SessionPool`], like the user's own clicks.

use std::collections::{BTreeMap, HashSet};

use rustle_domain::{
    AccountId, Folder, FolderId, FolderRole, MessageId, MessageSummary, NewMail, Rule, RuleAction, actions_for,
};
use rustle_storage::Store;
use tracing::{info, warn};

use crate::actions::{FlagChange, RuleMove, SessionPool, UIDS_PER_COMMAND};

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

    fn moved_to(&mut self, to: FolderId, ids: Vec<MessageId>) {
        if !ids.is_empty() {
            self.moved.extend(ids);
            self.look_again(to);
        }
    }

    fn move_failed(&mut self, to: FolderId, ids: Vec<MessageId>, error: &crate::EngineError) {
        if error.move_may_have_applied() {
            self.look_again(to);
        } else {
            self.retry.extend(ids.iter().copied());
        }
        self.failed.extend(ids);
    }

    fn look_again(&mut self, folder: FolderId) {
        if !self.refresh.contains(&folder) {
            self.refresh.push(folder);
        }
    }
}

struct ActiveRules {
    rules: Vec<Rule>,
    destinations: BTreeMap<FolderId, u32>,
}

/// Resolve Trash before matching. An unavailable destination must not stop later
/// rules, and a Trash rule must never turn into a permanent delete.
fn active_rules(store: &Store, account: AccountId) -> rustle_storage::Result<ActiveRules> {
    let mut rules = Vec::new();
    let mut destinations = BTreeMap::new();
    for (rule, validity) in store.rules_with_validity(account)? {
        if !rule.enabled {
            continue;
        }
        if let RuleAction::Move(id) = rule.action {
            let Some(generation) = validity.filter(|v| *v != 0) else { continue };
            destinations.insert(id, generation);
        }
        rules.push(rule);
    }
    if rules.iter().any(|r| r.action == RuleAction::Trash) {
        let folders = store.list_folders(account)?;
        if let Some(trash) = folders.iter().find(|f| f.role == Some(FolderRole::Trash) && f.selectable)
            && let Some(generation) = trash.uid_validity.filter(|v| *v != 0)
        {
            destinations.entry(trash.id).or_insert(generation);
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
    Ok(ActiveRules { rules, destinations })
}

/// Run the account's rules on a single batch of mail.
async fn run(pool: &SessionPool, inbox: &Folder, active: &ActiveRules, mail: &[MessageSummary]) -> RulesReport {
    let account = inbox.account_id;
    if active.rules.is_empty() || mail.is_empty() {
        return RulesReport::default();
    }
    let mut report = RulesReport::default();
    let mut succeeded = HashSet::new();
    let mut failed = false;
    let mut rules = active.rules.clone();
    let mut pending: Vec<_> = mail.iter().collect();
    let (mut tried_read, mut tried_flag) = (HashSet::new(), HashSet::new());
    // Each further pass removes at least one unavailable destination. Only
    // unattempted moves can continue, without repeating earlier flag changes.
    while !pending.is_empty() {
        let (mut read, mut flag) = (Vec::new(), Vec::new());
        let mut moves: BTreeMap<FolderId, Vec<(u32, MessageId)>> = BTreeMap::new();
        for m in &pending {
            for action in actions_for(&rules, m) {
                let to = match action {
                    RuleAction::MarkRead if !m.flags.seen && tried_read.insert(m.id) => {
                        read.push(m.id);
                        continue;
                    }
                    RuleAction::Flag if !m.flags.flagged && tried_flag.insert(m.id) => {
                        flag.push(m.id);
                        continue;
                    }
                    RuleAction::Move(to) => Some(to),
                    _ => None,
                };
                if let Some(to) = to.filter(|to| *to != m.folder_id) {
                    moves.entry(to).or_default().push((m.uid, m.id));
                }
            }
        }
        if !read.is_empty() {
            let r = pool.set_rule_flags(read, FlagChange { seen: Some(true), ..Default::default() }).await;
            match r.error {
                Some(e) => {
                    warn!(%account, error = %e, "a rule could not mark mail read");
                    report.error.get_or_insert_with(|| e.to_string());
                    failed = true;
                }
                None => {
                    succeeded.extend(r.changed_ids.iter().copied());
                    report.read.extend(r.changed_ids);
                }
            }
        }
        if !flag.is_empty() {
            let r = pool.set_rule_flags(flag, FlagChange { flagged: Some(true), ..Default::default() }).await;
            match r.error {
                Some(e) => {
                    warn!(%account, error = %e, "a rule could not flag mail");
                    report.error.get_or_insert_with(|| e.to_string());
                    failed = true;
                }
                None => {
                    succeeded.extend(r.changed_ids);
                }
            }
        }
        let mut remaining = HashSet::new();
        for (to, mut matches) in moves {
            let Some(&generation) = active.destinations.get(&to) else { continue };
            matches.sort_unstable_by_key(|m| m.0);
            let mut batches = matches.chunks(UIDS_PER_COMMAND);
            while let Some(batch) = batches.next() {
                let mut ids = batch.iter().map(|m| m.1).collect();
                let error = match pool.move_for_rule(inbox, &mut ids, to, generation).await {
                    Ok(RuleMove::Applied) => {
                        succeeded.extend(ids.iter().copied());
                        report.moved_to(to, ids);
                        continue;
                    }
                    Ok(RuleMove::Unavailable(e)) => {
                        remaining.extend(ids);
                        e
                    }
                    Err(e) => {
                        report.move_failed(to, ids, &e);
                        failed = true;
                        e
                    }
                };
                warn!(%account, folder = %to, %error, "a rule could not move mail");
                report.error.get_or_insert_with(|| error.to_string());
                // Earlier batches succeeded. No MOVE was sent for any later batch.
                rules.retain(|rule| rule.action != RuleAction::Move(to));
                remaining.extend(batches.flatten().map(|m| m.1));
                break;
            }
        }
        pending.retain(|m| remaining.contains(&m.id));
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
    on_arrivals(store, pool, account, new, &[], true).await
}

/// A watch can include a definite refusal in its next round. Once the round
/// limit is reached, still claim and acknowledge the remaining notices once.
pub(crate) async fn on_arrivals(
    store: &Store,
    pool: &SessionPool,
    account: AccountId,
    mut new: Vec<NewMail>,
    retries: &[MessageId],
    apply_rules: bool,
) -> (Vec<NewMail>, RulesReport) {
    if new.is_empty() {
        return (new, RulesReport::default());
    }
    let _claimed = match store.claim_rule_arrivals(account, &mut new, retries) {
        Ok(claimed) => claimed,
        Err(e) => {
            warn!(%account, error = %e, "could not claim mail for rules");
            return (Vec::new(), RulesReport { error: Some(e.to_string()), ..Default::default() });
        }
    };
    // A sync can merge arrivals from several folders. Keep each selection
    // with its Inbox so both automatic and manual rules claim the same way.
    let automatic = active_rules(store, account).and_then(|active| {
        let mut batches = BTreeMap::<FolderId, Vec<MessageSummary>>::new();
        if apply_rules && !active.rules.is_empty() {
            let ambiguous = store.ambiguous_returns(account)?;
            for n in &new {
                if !ambiguous.contains(&n.message)
                    && let Ok(Some(m)) = store.message_summary(n.message)
                    && m.folder_id == n.folder
                {
                    batches.entry(n.folder).or_default().push(m);
                }
            }
        }
        Ok((active, batches))
    });
    let mut report = RulesReport::default();
    match automatic {
        Ok((active, batches)) => {
            for (id, mail) in batches {
                if let Ok(inbox) = store.folder(id)
                    && inbox.account_id == account
                    && inbox.role == Some(FolderRole::Inbox)
                {
                    report.include(run(pool, &inbox, &active, &mail).await);
                }
            }
        }
        Err(e) => {
            warn!(%account, error = %e, "could not read the mail rules");
            report.error = Some(e.to_string());
            return (Vec::new(), report);
        }
    }
    if let Err(e) = store.finish_inbox_arrivals(new.iter().map(|n| n.message)) {
        warn!(%account, error = %e, "could not acknowledge rule deliveries");
        report.error.get_or_insert_with(|| e.to_string());
    }
    // A row skipped by the claim can already be gone or moving elsewhere.
    let keep = new
        .into_iter()
        .filter(|n| {
            !report.moved.contains(&n.message)
                && !report.read.contains(&n.message)
                && !report.failed.contains(&n.message)
                && store.visible_unread_arrival(account, n).unwrap_or(false)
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
    let active = active_rules(store, account)?;
    let mut report = RulesReport::default();
    if active.rules.is_empty() {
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
        report.include(run(pool, &f, &active, &mail).await);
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
