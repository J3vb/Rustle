//! What the mail list does after the mail rules ran on a folder, and what is said when
//! an automatic rule could not do its work.

use rustle_domain::{AccountId, FolderId};
use rustle_engine::RuleTrouble;

use super::{MailState, Status};

impl MailState {
    pub(super) fn rules_ran(&mut self, acted: usize, error: Option<&str>) {
        self.status = match (error, acted) {
            (Some(e), _) => Status::Error(format!("The rules could not run: {e}")),
            (None, 0) => Status::Ok("The rules found nothing to do.".into()),
            (None, 1) => Status::Ok("The rules sorted 1 mail.".into()),
            (None, n) => Status::Ok(format!("The rules sorted {n} mails.")),
        };
        self.reload();
    }

    pub(super) fn rule_failed(&mut self, account: AccountId, trouble: RuleTrouble) {
        // Only the main window has the card and the problem list.
        if self.single.is_some() || !self.rules_told.insert((account, trouble)) {
            return;
        }
        let line = match trouble {
            RuleTrouble::GaveUp(to) => {
                format!("A rule could not move a mail to {}. It is still in your Inbox.", self.folder_named(to))
            }
            RuleTrouble::Unavailable(to) => {
                format!("A rule cannot move mail to {}. Check the rule.", self.folder_named(to))
            }
            RuleTrouble::Mark => "A rule could not mark a mail as read or flag it.".into(),
        };
        self.notices.note(&format!("Rule did not run: {line}"), chrono::Local::now());
        self.rule_card = Some((account, line));
    }

    fn folder_named(&self, id: FolderId) -> String {
        match self.folder(id) {
            Some(f) => format!("\"{}\"", rustle_protocol::headers::name_line(&f.display_name())),
            None => "its folder".into(),
        }
    }

    pub fn rule_card(&self) -> Option<(AccountId, &str)> {
        self.rule_card.as_ref().map(|(account, line)| (*account, line.as_str()))
    }

    pub fn close_rule_card(&mut self) {
        self.rule_card = None;
    }
}
