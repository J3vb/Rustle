//! What engine events do to the state: sync status, new mail, problems, sign-in.

use super::*;

impl MailState {
    /// Say what was wrong with the settings file. The first sync does not take it off the
    /// status line again.
    pub fn show_settings_problem(&mut self, problem: String) {
        self.status = Status::Error(problem.clone());
        self.settings_problem = Some(Status::Error(problem));
    }

    fn restart_status(version: &str) -> Status {
        Status::Ok(format!("Rustle {version} is downloaded. Restart to update."))
    }

    fn clear_restart_status(&mut self) {
        if let Update::Ready { version, .. } = &self.update
            && self.status == Self::restart_status(version)
        {
            self.status = Status::Idle;
        }
    }

    pub fn is_syncing(&self, account: AccountId) -> bool {
        self.syncing.contains(&account)
    }

    #[expect(clippy::too_many_lines, reason = "one match over every engine event; each arm is short")]
    pub fn apply_event(&mut self, event: &Event) {
        match event {
            // Removed while it synced: how that ended is nobody's concern any more.
            Event::SyncFinished { account, .. }
            | Event::SyncFailed { account, .. }
            | Event::CalendarFailed { account, .. }
            | Event::ContactsFailed { account, .. }
                if !self.accounts.iter().any(|t| t.account.id == *account) =>
            {
                self.drop_syncing(*account);
            }
            Event::SyncStarted { account } => {
                self.syncing.insert(*account);
            }
            Event::SyncFinished { account, report } => {
                self.syncing.remove(account);
                self.set_sign_in(*account, false);
                self.last_sync = Some(chrono::Local::now());
                if !report.folder_errors.is_empty() {
                    self.status = Status::Error(format!("Synced with {} folder errors", report.folder_errors.len()));
                } else if self.settings_problem.as_ref() != Some(&self.status) {
                    self.status = Status::Ok(format!("Synced: {} new", report.new_messages));
                }
                self.reload();
            }
            Event::FoldersRefreshed { .. } => self.reload(),
            Event::NewMail { mail, .. } => {
                self.status = Status::Ok(match mail.as_slice() {
                    [one] if !one.from.is_empty() => format!("New mail from {}", one.from),
                    [_] => "1 new message".into(),
                    many => format!("{} new messages", many.len()),
                });
                self.reload();
            }
            Event::UpdateAvailable { version } => {
                self.update_check.checking = false;
                self.update_check.last = Some(chrono::Local::now());
                self.update_check.error = None;
                // Keep progress or the restart button only for this exact offer.
                let same = matches!(
                    &self.update,
                    Update::Downloading(v) | Update::Ready { version: v, .. } if v == version
                );
                if !same {
                    self.clear_restart_status();
                    self.update = Update::Available(version.clone());
                }
            }
            Event::UpdateReady { version, path } => {
                if matches!(&self.update, Update::Downloading(v) if v == version) {
                    self.update = Update::Ready { version: version.clone(), path: path.clone() };
                    self.status = Self::restart_status(version);
                }
            }
            Event::UpToDate => {
                self.clear_restart_status();
                self.update = Update::None;
                self.update_check.card_closed = None;
                self.update_check.checking = false;
                self.update_check.last = Some(chrono::Local::now());
                self.update_check.error = None;
            }
            // Only Settings › About shows it: a daily look that failed is no reason to bother anyone.
            Event::UpdateCheckFailed { error } => {
                self.update_check.checking = false;
                self.update_check.error = Some(error.clone());
            }
            Event::UpdateFailed { version, error } => {
                if matches!(&self.update, Update::Downloading(v) if v == version) {
                    self.update = Update::Available(version.clone());
                    self.status = Status::Error(format!("Update: {error}"));
                }
            }
            // An open search may now match the text of the mail that just came in.
            Event::FetchedAhead if self.search.is_some() => self.reload_messages(),
            Event::ContactsSynced { changed: true, .. } => self.refresh_contact_filter(),
            Event::CalendarSynced { .. }
            | Event::DraftCopyChanged
            | Event::MailAnnounced { .. }
            | Event::FetchedAhead
            | Event::ContactsSynced { changed: false, .. }
            | Event::WebCalendarAdded { .. }
            | Event::WebCalendarsChanged { .. }
            | Event::WebCalendarFailed { .. }
            | Event::Phone { .. } => {}
            Event::ContactsFailed { account, error, needs_sign_in } => {
                let email = self
                    .accounts
                    .iter()
                    .find(|t| t.account.id == *account)
                    .map(|t| t.account.config.email.clone())
                    .unwrap_or_default();
                self.status = Status::Error(if let Some(advice) = self.permission_advice(*account, error) {
                    format!("{email} contacts: {advice}")
                } else if *needs_sign_in {
                    format!("{email}: contacts need you to sign in again (open the gear beside the account)")
                } else {
                    format!("{email} contacts: {error}")
                });
            }
            Event::CalendarFailed { account, error, needs_sign_in } => {
                let email = self
                    .accounts
                    .iter()
                    .find(|t| t.account.id == *account)
                    .map(|t| t.account.config.email.clone())
                    .unwrap_or_default();
                self.status = Status::Error(if *needs_sign_in {
                    format!("{email}: calendar needs you to sign in again (open the gear beside the account)")
                } else {
                    format!("{email} calendar: {error}")
                });
            }
            Event::SyncFailed { account, error, needs_sign_in } => {
                self.syncing.remove(account);
                self.set_sign_in(*account, *needs_sign_in);
                let email = self
                    .accounts
                    .iter()
                    .find(|t| t.account.id == *account)
                    .map(|t| t.account.config.email.clone())
                    .unwrap_or_default();
                self.status = Status::Error(format!("{email}: {error}"));
            }
            Event::OlderLoaded { folder, loaded, .. } => {
                if self.loading_older == Some(*folder) {
                    self.loading_older = None;
                }
                self.status = Status::Ok(match *loaded {
                    0 => "No older messages on the server".into(),
                    1 => "Loaded 1 older message".into(),
                    n => format!("Loaded {n} older messages"),
                });
                if self.selected_folder == Some(*folder) && self.search.is_none() && !self.all_inboxes {
                    // Make room so the new rows show up right under the ones already there.
                    self.limit = self.limit.max(self.loaded_len() as u32).saturating_add(*loaded as u32);
                }
                self.reload();
            }
            Event::OlderFailed { folder, error } => {
                if self.loading_older == Some(*folder) {
                    self.loading_older = None;
                }
                self.status = Status::Error(format!("Could not load older mail: {error}"));
            }
            Event::BodyReady { message } => {
                // A download in another window may succeed after our request failed.
                if matches!(&self.body, BodyView::Loading(id) | BodyView::Failed(id, _) if id == message) {
                    if !self.show_cached(*message) {
                        self.body = BodyView::Failed(*message, "downloaded message could not be read".into());
                    }
                    let cmds = self.load_pictures(false);
                    self.pending.extend(cmds);
                }
            }
            Event::BodyFailed { message, error } => {
                if self.body == BodyView::Loading(*message) {
                    self.body = BodyView::Failed(*message, error.clone());
                }
            }
            Event::FlagsUpdated { message, flags } => {
                if let Some(m) = self.loaded_mut().find(|m| m.id == *message) {
                    m.flags = *flags;
                }
                if flags.seen && self.read_later == Some(*message) {
                    self.read_later = None;
                }
                self.refresh_counts();
                if self.search.is_some()
                    || self.quick.unread
                    || self.quick.flagged
                    || matches!(self.list_order.by, rustle_storage::SortBy::Flag | rustle_storage::SortBy::Read)
                {
                    self.reload_messages();
                }
            }
            Event::ActionFailed { error, .. } => {
                self.status = Status::Error(error.clone());
            }
            Event::FlagsChanged { changed, error } => {
                self.status = match error {
                    Some(e) => Status::Error(format!("Some messages were not changed: {e}")),
                    None if *changed == 1 => Status::Ok("Changed 1 message".into()),
                    None => Status::Ok(format!("Changed {changed} messages")),
                };
                // The store has the truth now, also for rows the server refused.
                self.reload();
            }
            Event::SetupFinished { result, .. } => self.apply_event(result),
            Event::AccountAdded { .. } => {
                self.status = Status::Ok("Account added".into());
                self.reload();
            }
            Event::SignedIn { account } => {
                self.set_sign_in(*account, false);
                self.status = Status::Ok("Signed in".into());
                // Its name or servers may have changed with it.
                self.reload();
            }
            Event::AccountRemoved { account } => {
                if self.rule_card().is_some_and(|(of, _)| of == *account) {
                    self.close_rule_card();
                }
                self.drop_syncing(*account);
                self.status = Status::Ok("Account removed".into());
                self.reload();
            }
            Event::AccountSetupFailed { error, .. } => {
                self.status = Status::Error(error.clone());
            }
            Event::DraftCopyFailed => {
                self.status = Status::Error(
                    "Saved locally only. Reopen the draft, check attachments and close it to retry.".into(),
                );
            }
            Event::EventSaved { deleted, .. } => {
                self.status = Status::Ok(if *deleted { "Event deleted".into() } else { "Event saved".into() });
            }
            Event::InviteAnswerWritten { written, .. } => {
                use rustle_engine::calendar::AnswerWritten;
                match written {
                    AnswerWritten::Updated => self.status = Status::Ok("Your answer is in your calendar too".into()),
                    AnswerWritten::Added => self.status = Status::Ok("The meeting is in your calendar now".into()),
                    AnswerWritten::NotMatching => {
                        let note = "Your answer was sent. The calendar version differs and was left unchanged.";
                        self.status = Status::Ok(note.into());
                    }
                    AnswerWritten::Skipped => {}
                }
            }
            Event::InviteAnswerNotWritten { error, needs_sign_in } => {
                self.status = Status::Error(if *needs_sign_in {
                    "Your answer was sent. Sign in again to check your calendar.".into()
                } else {
                    format!("Your answer was sent. Check your calendar ({error}).")
                });
            }
            Event::EventFailed { error, .. } => {
                self.status = Status::Error(format!("Event not saved: {error}"));
            }
            Event::MessageSent { saved_copy, copy_failed, .. } => {
                self.status = if *copy_failed {
                    Status::Error("Sent. The copy in Sent could not be saved yet; Rustle tries again.".into())
                } else if *saved_copy {
                    Status::Ok("Sent, copy saved in Sent".into())
                } else {
                    Status::Ok("Sent".into())
                };
            }
            Event::SendQueued { id, .. } => {
                self.status = self.scheduled_status(*id).unwrap_or_else(|| self.queued_status(*id, "Sending…"));
            }
            Event::OutboxChanged => {}
            Event::RuleFailed { account, trouble } => self.rule_failed(*account, *trouble),
            Event::ItemsSkipped { account, what, count } => {
                let name = self.accounts.iter().find(|t| t.account.id == *account);
                let name = name.map_or("Account", |t| t.account.config.display_name.as_str());
                let text = crate::notices::skipped_text(what, name, *count);
                self.notices.note_quiet(&text, chrono::Local::now());
            }
            Event::SendFailed { error, kept, .. } => {
                use rustle_engine::Kept;
                self.status = Status::Error(match kept {
                    Kept::No => format!("Not sent: {error}"),
                    Kept::WillRetry => {
                        format!("Not sent yet: {error}. It waits in the Outbox and Rustle tries again by itself.")
                    }
                    Kept::Stopped => format!("Not sent: {error}. It is in the Outbox, at the top of the window."),
                });
            }
            Event::FolderEmptied { count, .. } => {
                let noun = if *count == 1 { "message" } else { "messages" };
                self.status = Status::Ok(format!("Deleted {count} {noun} for good"));
                self.reload();
            }
            Event::Relocated { count, .. } => {
                let noun = if *count == 1 { "message" } else { "messages" };
                self.status = Status::Ok(format!("Moved {count} {noun}"));
                self.reload_messages();
                self.refresh_counts();
            }
            Event::RulesRan { acted, error, .. } => self.rules_ran(*acted, error.as_deref()),
            Event::Unsubscribed { message, error } => {
                if error.is_none() {
                    self.clear_unsubscribe_error(*message);
                }
                let result = unsubscribe::status(error.as_deref());
                if self.pending_unsubscribe.remove(message)
                    && matches!(&self.body, BodyView::Ready(id, _) if id == message)
                    && !matches!(self.status, Status::Error(_))
                {
                    self.unsubscribe_error = match &result {
                        Status::Error(text) => Some((*message, text.clone())),
                        _ => None,
                    };
                    self.status = result;
                } else if self.single.is_none()
                    && let Status::Error(text) = result
                {
                    // Only the main window has a problem list. The request's reader may even have closed.
                    self.notices.note(&text, chrono::Local::now());
                }
            }
            Event::ImagesReady { message } => {
                if matches!(&self.body, BodyView::Ready(id, _) if id == message) {
                    self.load_pictures(false);
                }
            }
            Event::RelocateFailed { error, .. } => {
                self.status = Status::Error(format!("Could not move or delete: {error}"));
                self.reload();
            }
            Event::FolderEdited { edit, .. } => {
                self.status = Status::Ok(match edit {
                    FolderEdit::Created { name, .. } => format!("Folder \"{name}\" created"),
                    FolderEdit::Renamed { name, .. } => format!("Folder renamed to \"{name}\""),
                    FolderEdit::Deleted { name, messages: 0, .. } => format!("Folder \"{name}\" deleted"),
                    FolderEdit::Deleted { name, messages: 1, to_trash: true } => {
                        format!("Folder \"{name}\" deleted. Its message is in Trash.")
                    }
                    FolderEdit::Deleted { name, messages, to_trash: true } => {
                        format!("Folder \"{name}\" deleted. Its {messages} messages are in Trash.")
                    }
                    FolderEdit::Deleted { name, messages, to_trash: false } => {
                        let noun = if *messages == 1 { "message" } else { "messages" };
                        format!("Folder \"{name}\" and its {messages} {noun} deleted for good")
                    }
                });
                // If the open folder was the deleted one, this goes back to the Inbox.
                self.reload();
                self.settle_folder_edits(match edit {
                    FolderEdit::Renamed { folder, .. } => Some(*folder),
                    _ => None,
                });
                if matches!(edit, FolderEdit::Renamed { .. }) {
                    // The new path now has its predecessor's place in the saved order.
                    self.reload();
                }
                // A new name can be one that is hidden by default (Sync Issues).
                self.leave_hidden_folder();
            }
            Event::FolderEditFailed { folder, error } => {
                self.status = Status::Error(if folder.is_some() {
                    format!("Folder change failed: {error}")
                } else {
                    format!("Folder not changed: {error}")
                });
                if let Some(folder) = folder {
                    self.settle_failed_edit(*folder);
                }
                self.reload();
            }
        }
        self.note_problem();
        // Only the main window shows sync progress. Readers need their status line
        // for the result of an action on the open mail, including an unsubscribe.
        if self.single.is_none() && !self.syncing.is_empty() && !matches!(self.status, Status::Error(_)) {
            self.status = Status::Syncing(self.syncing.len());
        }
    }

    /// Put the problem on the status line, if there is one, in the notice list.
    pub fn note_problem(&mut self) {
        if let Status::Error(text) = &self.status {
            self.notices.note(text, chrono::Local::now());
        }
    }

    /// How many accounts are syncing right now.
    pub fn syncing_accounts(&self) -> usize {
        self.syncing.len()
    }

    fn drop_syncing(&mut self, account: AccountId) {
        self.syncing.remove(&account);
        if self.syncing.is_empty() && matches!(self.status, Status::Syncing(_)) {
            self.status = Status::Idle;
        }
    }

    pub(super) fn set_sign_in(&mut self, account: AccountId, value: bool) {
        if let Some(t) = self.accounts.iter_mut().find(|t| t.account.id == account) {
            t.needs_sign_in = value;
        }
    }
}
