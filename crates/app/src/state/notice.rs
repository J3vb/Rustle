//! Opening a mail from a notice: find where it is now and show it.

use super::list::page_holding;
use super::*;

const OUTSIDE_LIST: &str = "That mail is outside the current list. Check the folder and filters.";

impl MailState {
    /// Show one message: open its folder and select it. False when it is not there (any more).
    pub fn show_message(&mut self, folder: FolderId, message: MessageId) -> bool {
        // Where the mail is now: a sync may have moved it since the notice (out of an Inbox too:
        // then that folder opens, as the user wants to see the mail). A folder not known here yet
        // (made in the same sync) waits for the next reload: the notice's folder is used.
        let folder = match self.store.message_folder_and_snooze(message) {
            // Deleted or marked as spam elsewhere: say so rather than open Trash or Spam.
            Ok(Some((folder_id, _)))
                if self
                    .folder(folder_id)
                    .is_some_and(|f| matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk))) =>
            {
                if self.all_inboxes {
                    self.end_search_on_all_inboxes();
                }
                self.status = Status::Ok("That mail was moved or deleted".into());
                return false;
            }
            Ok(Some((_, true))) => {
                if self.all_inboxes {
                    self.end_search_on_all_inboxes();
                }
                self.status = Status::Ok("That mail is snoozed. Open Snoozed to bring it back.".into());
                return false;
            }
            Ok(Some((id, false))) if self.folder(id).is_some() => id,
            Ok(Some(_)) => folder,
            // Gone (a move on the server is a delete here and a new mail there): open the folder
            // the notice named, as before, and say why nothing is selected.
            Ok(None) => {
                if self.all_inboxes && self.inbox_ids().contains(&folder) {
                    // All inboxes holds that Inbox already: only a search on top goes.
                    self.end_search_on_all_inboxes();
                } else if self.folder(folder).is_some() {
                    self.select_folder(folder);
                }
                self.status = Status::Ok("That mail was moved or deleted".into());
                return false;
            }
            Err(e) => {
                error!(error = %e, message_id = message.0, %folder, "could not look up the mail of a notice");
                folder
            }
        };
        // Mail of an Inbox opens in "All inboxes" when that is on screen.
        let from_all_inboxes = self.all_inboxes && self.inbox_ids().contains(&folder);
        if from_all_inboxes {
            self.end_search_on_all_inboxes();
            let more_to_load = self.has_more;
            // An older mail may not be on the list yet: a few more pages are loaded. Too far down,
            // it opens in its own Inbox below (which reads its list anyway).
            if self.find_row(message, false) {
                return true;
            }
            if !more_to_load {
                // The row exists, but even a complete list can exclude hidden mail.
                self.status = Status::Ok(OUTSIDE_LIST.into());
                return false;
            }
        }
        self.select_folder(folder);
        if self.selected_folder != Some(folder) {
            return false;
        }
        // Older mail of the folder (or too far down in All inboxes): look a few pages further.
        if self.find_row(message, true) {
            return true;
        }
        // A known local message may be beyond the extra pages, particularly with oldest first.
        if self.has_more
            && let Some(limit) = self.page_of(message)
            && limit > self.limit
        {
            self.limit = limit;
            self.reload_messages();
            if self.find_row(message, true) {
                return true;
            }
        }
        self.status = Status::Ok(OUTSIDE_LIST.into());
        false
    }

    /// The list size that holds `message`, or `None` when the open folder does not list it.
    fn page_of(&self, message: MessageId) -> Option<u32> {
        let found =
            self.store.rows_above(&self.active_folder_ids(), &self.quick, self.list_order, &HashSet::from([message]));
        match found {
            Ok(above) => above.map(page_holding),
            Err(e) => {
                error!(error = %e, message_id = message.0, "could not find the row of a mail");
                None
            }
        }
    }
}
