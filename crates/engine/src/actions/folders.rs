//! Folder creation, renaming, deletion, and emptying on [`SessionPool`].

use std::sync::Arc;

use rustle_domain::{AccountId, FolderId, FolderRole, folder_label};
use tracing::{Instrument, info, info_span};

use super::{SessionPool, UIDS_PER_COMMAND};
use crate::EngineError;

/// What a folder change did, for the status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderEdit {
    Created {
        folder: FolderId,
        name: String,
    },
    Renamed {
        folder: FolderId,
        name: String,
    },
    /// `messages` were in it; they went to Trash, or were deleted for good without one.
    Deleted {
        name: String,
        messages: usize,
        to_trash: bool,
    },
}

/// Check a folder name the user typed and pack it the way IMAP wants it.
fn folder_segment(name: &str, delimiter: &str) -> Result<String, EngineError> {
    let name = name.trim();
    let problem = if name.is_empty() {
        Some("Type a name for the folder.".to_string())
    } else if name.chars().count() > 80 {
        Some("That name is too long (80 letters at most).".to_string())
    } else if name.chars().any(char::is_control) || name.contains(['%', '*']) {
        Some("A folder name cannot contain % or *.".to_string())
    } else if !delimiter.is_empty() && name.contains(delimiter) {
        Some(format!("A folder name cannot contain \"{delimiter}\"."))
    } else {
        None
    };
    match problem {
        Some(text) => Err(EngineError::Invalid(text)),
        None => Ok(rustle_domain::encode_folder_name(name)),
    }
}

/// Some servers keep every folder inside the Inbox ("INBOX.Work"). There a new
/// top-level folder has to go inside it too.
fn top_level_prefix(folders: &[rustle_domain::Folder], delimiter: &str) -> String {
    let inside_inbox = format!("INBOX{delimiter}");
    let mut others = folders.iter().filter(|f| !f.path.eq_ignore_ascii_case("INBOX")).peekable();
    if !delimiter.is_empty() && others.peek().is_some() && others.all(|f| f.path.starts_with(&inside_inbox)) {
        inside_inbox
    } else {
        String::new()
    }
}

impl SessionPool {
    /// Delete everything in Trash or Junk for good, also mail that was never
    /// downloaded. Returns the account and how many messages the server held.
    pub async fn empty_folder(&self, folder: FolderId) -> Result<(AccountId, usize), EngineError> {
        let f = self.store.folder(folder)?;
        if !matches!(f.role, Some(FolderRole::Trash | FolderRole::Junk)) {
            return Err(EngineError::Invalid("Only Trash and Junk can be emptied.".into()));
        }
        let span = info_span!("empty_folder", account = %f.account_id, folder = %folder_label(&f.path));
        async {
            let local = self.store.list_uids(folder)?;
            let _leaving = self.leaving.start(folder, &local);
            self.store.delete_uids(folder, &local)?;
            let count = self
                .run(f.account_id, |s| {
                    let path = f.path.clone();
                    Box::pin(async move {
                        s.select(&path).await?;
                        let uids = s.all_uids().await?;
                        for chunk in uids.chunks(UIDS_PER_COMMAND) {
                            s.expunge_messages(chunk).await?;
                        }
                        Ok(uids.len())
                    })
                })
                .await?;
            self.store.set_older_on_server(folder, 0)?;
            info!(count, "folder emptied");
            Ok((f.account_id, count))
        }
        .instrument(span)
        .await
    }

    /// Make a new folder on the server, inside `parent` or at the top.
    pub async fn create_folder(
        &self,
        account: AccountId,
        parent: Option<FolderId>,
        name: &str,
    ) -> Result<FolderEdit, EngineError> {
        let _edit = self.leaving.folder_edit(account);
        let folders = self.store.list_folders(account)?;
        let parent = match parent {
            Some(id) => Some(
                folders
                    .iter()
                    .find(|f| f.id == id)
                    .ok_or_else(|| EngineError::Invalid("The folder to put it in is gone.".into()))?,
            ),
            None => None,
        };
        let delimiter = parent
            .and_then(|p| p.delimiter.clone())
            .or_else(|| folders.iter().find_map(|f| f.delimiter.clone()))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "/".into());
        let segment = folder_segment(name, &delimiter)?;
        let prefix = match parent {
            Some(p) => format!("{}{delimiter}", p.path),
            None => top_level_prefix(&folders, &delimiter),
        };
        let path = format!("{prefix}{segment}");
        if folders.iter().any(|f| f.path == path) || path.eq_ignore_ascii_case("INBOX") {
            return Err(EngineError::Invalid("There is already a folder with that name.".into()));
        }
        let span = info_span!("create_folder", %account);
        async {
            self.run(account, |s| {
                let path = path.clone();
                Box::pin(async move { s.create_folder(&path).await })
            })
            .await?;
            let folder = self.store.upsert_folder(account, &path, Some(&delimiter), None)?;
            info!(%folder, inside = parent.is_some(), "folder created");
            Ok(FolderEdit::Created { folder, name: name.trim().to_string() })
        }
        .instrument(span)
        .await
    }

    /// Give a folder another name. It stays where it is, and its mail and subfolders stay with it.
    pub async fn rename_folder(&self, folder: FolderId, name: &str) -> Result<(AccountId, FolderEdit), EngineError> {
        let f = self.store.folder(folder)?;
        let _edit = self.leaving.folder_edit(f.account_id);
        if f.role.is_some() {
            return Err(EngineError::Invalid(
                "The mail account uses this folder itself, so it cannot be renamed.".into(),
            ));
        }
        let delimiter = f.delimiter.clone().unwrap_or_default();
        let segment = folder_segment(name, &delimiter)?;
        let parent = match f.path.rfind(&delimiter) {
            Some(i) if !delimiter.is_empty() => &f.path[..i + delimiter.len()],
            _ => "",
        };
        let path = format!("{parent}{segment}");
        let edit = FolderEdit::Renamed { folder, name: name.trim().to_string() };
        if path == f.path {
            return Ok((f.account_id, edit));
        }
        if self.store.list_folders(f.account_id)?.iter().any(|o| o.path == path) {
            return Err(EngineError::Invalid("There is already a folder with that name.".into()));
        }
        let span = info_span!("rename_folder", account = %f.account_id, %folder);
        async {
            let inbox = self
                .store
                .list_folders(f.account_id)?
                .iter()
                .find(|i| i.role == Some(FolderRole::Inbox))
                .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
            let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.run_alone(f.account_id, |s| {
                let (from, to, inbox, asked) = (f.path.clone(), path.clone(), inbox.clone(), asked.clone());
                Box::pin(async move {
                    // A second try after the rename was sent and its connection lost: it
                    // may have got through. Only then; a first try that never got that far
                    // says nothing about a folder with the new name on the server.
                    if asked.load(std::sync::atomic::Ordering::SeqCst) {
                        let there = s.list_folders().await?;
                        if !there.iter().any(|f| f.path == from) && there.iter().any(|f| f.path == to) {
                            return Ok(());
                        }
                    }
                    // Servers refuse to rename the folder a connection has open.
                    s.examine(&inbox).await?;
                    asked.store(true, std::sync::atomic::Ordering::SeqCst);
                    s.rename_folder(&from, &to).await
                })
            })
            .await?;
            let moved = self.store.rename_folder(f.account_id, &f.path, &path, &delimiter)?;
            info!(folders = moved, "folder renamed");
            Ok((f.account_id, edit))
        }
        .instrument(span)
        .await
    }

    /// Delete a folder. The mail in it goes to Trash first when the account has one.
    /// Returns the account, what happened, and the Trash folder if mail landed there.
    pub async fn delete_folder(
        &self,
        folder: FolderId,
    ) -> Result<(AccountId, FolderEdit, Option<FolderId>), EngineError> {
        let f = self.store.folder(folder)?;
        let _edit = self.leaving.folder_edit(f.account_id);
        if f.role.is_some() {
            return Err(EngineError::Invalid(
                "The mail account uses this folder itself, so it cannot be deleted.".into(),
            ));
        }
        let folders = self.store.list_folders(f.account_id)?;
        let delimiter = f.delimiter.clone().unwrap_or_default();
        let inside = |parent: &rustle_domain::Folder, child: &rustle_domain::Folder| {
            !delimiter.is_empty() && child.path.starts_with(&format!("{}{delimiter}", parent.path))
        };
        if folders.iter().any(|o| inside(&f, o)) {
            return Err(EngineError::Invalid("Delete or move the folders inside it first.".into()));
        }
        // Mail in a folder that already sits inside Trash is not moved up into Trash.
        let trash = folders.iter().find(|t| t.role == Some(FolderRole::Trash)).filter(|t| !inside(t, &f));
        let inbox = folders
            .iter()
            .find(|i| i.role == Some(FolderRole::Inbox))
            .map_or_else(|| "INBOX".to_string(), |i| i.path.clone());
        let span = info_span!("delete_folder", account = %f.account_id, %folder);
        async {
            // A second try on a new connection finds the mail already moved: the first count stands.
            let moved = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let messages = self
                .run_alone(f.account_id, |s| {
                    let (path, inbox, moved, asked) = (f.path.clone(), inbox.clone(), moved.clone(), asked.clone());
                    let trash = trash.map(|t| t.path.clone());
                    let selectable = f.selectable;
                    Box::pin(async move {
                        // A second try after the delete was sent and its connection lost: it
                        // may have got through. Only then; a folder that is gone for another
                        // reason (renamed elsewhere) is not our work, and the server says so.
                        if asked.load(std::sync::atomic::Ordering::SeqCst)
                            && !s.list_folders().await?.iter().any(|f| f.path == path)
                        {
                            return Ok(moved.load(std::sync::atomic::Ordering::SeqCst));
                        }
                        let mut count = 0;
                        if selectable {
                            s.select(&path).await?;
                            let uids = s.all_uids().await?;
                            if let Some(trash) = &trash {
                                for chunk in uids.chunks(UIDS_PER_COMMAND) {
                                    s.move_messages(chunk, trash).await?;
                                    moved.fetch_add(chunk.len(), std::sync::atomic::Ordering::SeqCst);
                                }
                                count = moved.load(std::sync::atomic::Ordering::SeqCst);
                            } else {
                                count = uids.len();
                                moved.store(count, std::sync::atomic::Ordering::SeqCst);
                            }
                            // Servers refuse to delete the folder a connection has open.
                            s.examine(&inbox).await?;
                        }
                        asked.store(true, std::sync::atomic::Ordering::SeqCst);
                        s.delete_folder(&path).await?;
                        Ok(count)
                    })
                })
                .await?;
            self.store.remove_folder(folder)?;
            info!(messages, to_trash = trash.is_some(), "folder deleted");
            let edit = FolderEdit::Deleted { name: f.display_name(), messages, to_trash: trash.is_some() };
            Ok((f.account_id, edit, trash.filter(|_| messages > 0).map(|t| t.id)))
        }
        .instrument(span)
        .await
    }
}
