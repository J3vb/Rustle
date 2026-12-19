//! Mail rules: "mail from X goes to folder Y". Plain types and the matching, no I/O.

use crate::{AccountId, FolderId, MessageSummary};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuleId(pub i64);

/// The part of a mail a rule looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleField {
    /// The sender's name or address.
    From,
    /// Any of the receivers' names or addresses.
    To,
    Subject,
}

impl RuleField {
    pub fn name(self) -> &'static str {
        match self {
            RuleField::From => "from",
            RuleField::To => "to",
            RuleField::Subject => "subject",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "from" => RuleField::From,
            "to" => RuleField::To,
            "subject" => RuleField::Subject,
            _ => return None,
        })
    }
}

/// What a rule does with a mail that matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleAction {
    /// Move to a folder of the same account. Later rules do not see the mail.
    Move(FolderId),
    /// A server change detached this destination. Pick a folder before enabling it again.
    DetachedMove,
    /// Move to Trash. Later rules do not see the mail.
    Trash,
    MarkRead,
    Flag,
}

impl RuleAction {
    /// The mail leaves the Inbox: later rules skip it.
    pub fn ends(self) -> bool {
        matches!(self, RuleAction::Move(_) | RuleAction::Trash)
    }
}

/// One rule. Rules of an account run in `position` order on new mail in its Inbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub id: Option<RuleId>,
    pub account: AccountId,
    pub field: RuleField,
    /// Text the field must contain (upper and lower case are the same).
    pub contains: String,
    pub action: RuleAction,
    pub enabled: bool,
}

impl Rule {
    pub fn matches(&self, mail: &MessageSummary) -> bool {
        if !self.enabled {
            return false;
        }
        let wanted = self.contains.trim().to_lowercase();
        if wanted.is_empty() {
            return false;
        }
        let has = |text: &str| text.to_lowercase().contains(&wanted);
        match self.field {
            RuleField::From => mail.from.as_ref().is_some_and(|a| has(&a.email) || a.name.as_deref().is_some_and(has)),
            RuleField::To => mail.to.iter().any(|a| has(&a.email) || a.name.as_deref().is_some_and(has)),
            RuleField::Subject => has(&mail.subject),
        }
    }
}

/// What the rules do with one mail, in order: the actions of every matching rule up to
/// and including the first one that moves the mail away.
pub fn actions_for(rules: &[Rule], mail: &MessageSummary) -> Vec<RuleAction> {
    if !rules.iter().any(|r| r.enabled) {
        return Vec::new();
    }
    let from_email = mail.from.as_ref().map(|a| a.email.to_lowercase());
    let from_name = mail.from.as_ref().and_then(|a| a.name.as_deref()).map(str::to_lowercase);
    let to: Vec<(String, Option<String>)> =
        mail.to.iter().map(|a| (a.email.to_lowercase(), a.name.as_deref().map(str::to_lowercase))).collect();
    let subject = mail.subject.to_lowercase();

    let mut out = Vec::new();
    for rule in rules.iter().filter(|r| r.enabled) {
        let wanted = rule.contains.trim().to_lowercase();
        if wanted.is_empty() {
            continue;
        }
        let hit = match rule.field {
            RuleField::From => {
                from_email.as_deref().is_some_and(|e| e.contains(&wanted))
                    || from_name.as_deref().is_some_and(|n| n.contains(&wanted))
            }
            RuleField::To => {
                to.iter().any(|(e, n)| e.contains(&wanted) || n.as_deref().is_some_and(|n| n.contains(&wanted)))
            }
            RuleField::Subject => subject.contains(&wanted),
        };
        if !hit {
            continue;
        }
        if !out.contains(&rule.action) {
            out.push(rule.action);
        }
        if rule.action.ends() {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Address, Flags, MessageId};

    fn mail(from: &str, name: &str, to: &str, subject: &str) -> MessageSummary {
        MessageSummary {
            id: MessageId(1),
            folder_id: FolderId(1),
            uid: 1,
            subject: subject.into(),
            from: Some(Address { name: Some(name.into()), email: from.into() }),
            to: vec![Address { name: None, email: to.into() }],
            date: 0,
            flags: Flags::default(),
            size: 0,
            message_id_header: None,
            has_attachments: false,
            thread: 1,
        }
    }

    fn rule(field: RuleField, contains: &str, action: RuleAction) -> Rule {
        Rule { id: None, account: AccountId(1), field, contains: contains.into(), action, enabled: true }
    }

    #[test]
    fn matching_ignores_case_and_looks_at_name_and_address() {
        let m = mail("news@shop.example", "Shop News", "me+lists@telenet.be", "Your ORDER is on its way");
        assert!(rule(RuleField::From, "SHOP.example", RuleAction::Flag).matches(&m));
        assert!(rule(RuleField::From, "shop news", RuleAction::Flag).matches(&m));
        assert!(rule(RuleField::To, "+lists", RuleAction::Flag).matches(&m));
        assert!(rule(RuleField::Subject, "order", RuleAction::Flag).matches(&m));
        assert!(!rule(RuleField::Subject, "invoice", RuleAction::Flag).matches(&m));
        assert!(!rule(RuleField::From, "  ", RuleAction::Flag).matches(&m), "an empty rule matches nothing");
        let off = Rule { enabled: false, ..rule(RuleField::From, "shop", RuleAction::Flag) };
        assert!(!off.matches(&m));
    }

    #[test]
    fn rules_run_in_order_and_stop_after_a_move() {
        let m = mail("news@shop.example", "Shop", "me@x.be", "Sale");
        let rules = [
            rule(RuleField::From, "shop", RuleAction::MarkRead),
            rule(RuleField::Subject, "sale", RuleAction::Move(FolderId(7))),
            rule(RuleField::From, "shop", RuleAction::Trash),
            rule(RuleField::From, "shop", RuleAction::MarkRead),
        ];
        assert_eq!(actions_for(&rules, &m), [RuleAction::MarkRead, RuleAction::Move(FolderId(7))]);
        assert!(actions_for(&rules, &mail("a@b.example", "A", "me@x.be", "Hi")).is_empty());
    }

    #[test]
    fn field_names_round_trip() {
        for f in [RuleField::From, RuleField::To, RuleField::Subject] {
            assert_eq!(RuleField::from_name(f.name()), Some(f));
        }
        assert_eq!(RuleField::from_name("body"), None);
    }
}
