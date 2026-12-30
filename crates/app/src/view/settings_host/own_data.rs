//! Settings > Accounts and folders > Back up your own data: write the file where the user
//! says, or read one back in and show it on the screens.

use std::io::Read;
use std::path::Path;

use gpui::{Context, PathPromptOptions};
use rustle_storage::{Imported, OWN_DATA_MAX, OwnData, Store};

use super::super::MailView;
use crate::state::Status;

fn write_file(store: &Store, path: &Path) -> Result<String, String> {
    let text = store.export_own_data().and_then(|d| d.to_json()).map_err(|e| e.to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Ok(format!("Saved {name}."))
}

fn read_file(store: &Store, path: &Path) -> Result<Imported, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut text = String::new();
    file.take(OWN_DATA_MAX + 1).read_to_string(&mut text).map_err(|e| e.to_string())?;
    if text.len() as u64 > OWN_DATA_MAX {
        return Err("This file is too big to be a Rustle export.".into());
    }
    let data = OwnData::from_json(&text).map_err(|e| e.to_string())?;
    store.import_own_data(&data, chrono::Utc::now().timestamp()).map_err(|e| e.to_string())
}

fn summary(done: &Imported) -> String {
    let mut text = match done.added {
        0 => "Nothing new in that file.".to_string(),
        1 => "Added 1 item.".to_string(),
        n => format!("Added {n} items."),
    };
    if !done.missing_accounts.is_empty() {
        text.push_str(&format!(
            " Add {} first, then import again for its signature and rules.",
            done.missing_accounts.join(", ")
        ));
    }
    if done.rules_without_folder > 0 {
        text.push_str(&format!(
            " {} rule(s) wait for a folder that is not here yet: import again after a sync.",
            done.rules_without_folder
        ));
    }
    text
}

impl MailView {
    pub(super) fn export_own_data(&mut self, cx: &mut Context<Self>) {
        let name = format!("rustle-data-{}.json", chrono::Local::now().format("%Y-%m-%d"));
        let chosen = cx.prompt_for_new_path(&crate::support_bundle::start_folder(), Some(&name));
        cx.spawn(async move |this, cx| {
            let path = match chosen.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |view, cx| view.own_data_done(Err(e.to_string()), cx));
                    return;
                }
            };
            let _ = this.update(cx, |view, cx| {
                if let Some(store) = view.store_if_unlocked(cx) {
                    let note = write_file(&store, &path);
                    view.own_data_done(note, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn import_own_data(&mut self, cx: &mut Context<Self>) {
        let chosen =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let path = match chosen.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |view, cx| view.own_data_done(Err(e.to_string()), cx));
                    return;
                }
            };
            let Some(path) = path else { return };
            let _ = this.update(cx, |view, cx| {
                let Some(store) = view.store_if_unlocked(cx) else { return };
                let note = read_file(&store, &path).map(|done| summary(&done));
                // Also after a failure: some of the file may be in already.
                view.show_own_data(&store, cx);
                view.own_data_done(note, cx);
            });
        })
        .detach();
    }

    fn show_own_data(&mut self, store: &Store, cx: &mut Context<Self>) {
        self.saved_searches = Self::load_saved_searches(store);
        self.contacts.update(cx, |contacts, cx| contacts.reload(store, cx));
        self.calendar.update(cx, |calendar, cx| {
            calendar.tasks.reload();
            calendar.reload(cx);
        });
    }

    fn own_data_done(&mut self, note: Result<String, String>, cx: &mut Context<Self>) {
        self.state.status = match &note {
            Ok(text) => Status::Ok(text.clone()),
            Err(text) => {
                tracing::warn!(error = %text, "export or import of own data failed");
                Status::Error(text.clone())
            }
        };
        if let Some(settings) = &self.settings_view {
            settings.update(cx, |view, cx| {
                view.own_data_note = Some(note);
                cx.notify();
            });
        }
        cx.notify();
    }
}
