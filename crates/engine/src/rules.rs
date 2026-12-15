//! Running the mail rules (see `rustle_domain::Rule`): on new mail in an Inbox after
//! each sync, and on a whole folder when the user asks. The work on the server goes
//! through the [`SessionPool`], like the user's own clicks.

use std::collections::BTreeMap;

use rustle_domain::{AccountId, FolderId, MessageId, MessageSummary, NewMail, RuleAction, actions_for};
use rustle_storage::Store;
use tracing::{info, warn};

use crate::actions::{FlagChange, SessionPool};

/// The most mail one "run the rules on this folder" looks at.
const FOLDER_LIMIT: u32 = 5_000;

/// What the rules did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RulesReport {
    /// Mail a rule did something with.
    pub acted: usize,
    /// Mail that left the folder (moved or to Trash).
    pub moved: Vec<MessageId>,
    /// Mail that was marked read.
    pub read: Vec<MessageId>,
}

/// Run the account's rules on `mail` (rows of one account). Failures are logged; the
/// mail then stays where it is.
async fn run(store: &Store, pool: &SessionPool, account: AccountId, mail: &[MessageSummary]) -> RulesReport {
    let rules = match store.rules(account) {
        Ok(r) => r,
        Err(e) => {
            warn!(%account, error = %e, "could not read the mail rules");
            return RulesReport::default();
        }
    };
    if !rules.iter().any(|r| r.enabled) || mail.is_empty() {
        return RulesReport::default();
    }
    let (mut read, mut flag, mut trash) = (Vec::new(), Vec::new(), Vec::new());
    let mut moves: BTreeMap<FolderId, Vec<MessageId>> = BTreeMap::new();
    let mut acted = 0;
    for m in mail {
        let actions = actions_for(&rules, m);
        if actions.is_empty() {
            continue;
        }
        acted += 1;
        for action in actions {
            match action {
                RuleAction::MarkRead if !m.flags.seen => read.push(m.id),
                RuleAction::Flag if !m.flags.flagged => flag.push(m.id),
                RuleAction::Move(to) if to != m.folder_id => moves.entry(to).or_default().push(m.id),
                RuleAction::Trash => trash.push(m.id),
                _ => {}
            }
        }
    }
    let mut report = RulesReport { acted, ..Default::default() };
    if !read.is_empty() {
        let r = pool.set_flags_many(&read, FlagChange { seen: Some(true), ..Default::default() }).await;
        match r.error {
            Some(e) => warn!(%account, error = %e, "a rule could not mark mail read"),
            None => report.read = read,
        }
    }
    if !flag.is_empty() {
        let r = pool.set_flags_many(&flag, FlagChange { flagged: Some(true), ..Default::default() }).await;
        if let Some(e) = r.error {
            warn!(%account, error = %e, "a rule could not flag mail");
        }
    }
    for (to, ids) in moves {
        match pool.move_messages(&ids, to).await {
            Ok(_) => report.moved.extend(ids),
            Err(e) => warn!(%account, folder = %to, error = %e, "a rule could not move mail"),
        }
    }
    if !trash.is_empty() {
        match pool.delete_messages(&trash).await {
            Ok(_) => report.moved.extend(trash),
            Err(e) => warn!(%account, error = %e, "a rule could not move mail to Trash"),
        }
    }
    info!(%account, acted = report.acted, moved = report.moved.len(), read = report.read.len(), "mail rules ran");
    report
}

/// Run the rules on mail that just arrived. Returns the new mail that is still worth a
/// notice: not moved away and not marked read by a rule.
pub async fn on_new_mail(
    store: &Store,
    pool: &SessionPool,
    account: AccountId,
    new: Vec<NewMail>,
) -> (Vec<NewMail>, RulesReport) {
    let mail: Vec<MessageSummary> =
        new.iter().filter_map(|n| store.message_summary(n.message).ok().flatten()).collect();
    let report = run(store, pool, account, &mail).await;
    let keep =
        new.into_iter().filter(|n| !report.moved.contains(&n.message) && !report.read.contains(&n.message)).collect();
    (keep, report)
}

/// Run the rules of the folder's account on everything stored in the folder.
pub async fn on_folder(store: &Store, pool: &SessionPool, folder: FolderId) -> Result<RulesReport, crate::EngineError> {
    let account = store.folder(folder)?.account_id;
    let mail = store.list_messages(folder, FOLDER_LIMIT, 0)?;
    Ok(run(store, pool, account, &mail).await)
}
