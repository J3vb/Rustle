//! Settings > Help > Export support bundle: ask where, make the zip off the UI thread,
//! then show it in its folder and say how it went.

use std::path::PathBuf;

use gpui::Context;
use rustle_telemetry::bundle::Summary;

use super::MailView;
use crate::state::Status;

impl MailView {
    /// Where the log files are; a support bundle takes the newest from there.
    pub fn use_log_dir(&mut self, dir: PathBuf) {
        self.log_dir = Some(dir);
    }

    pub(super) fn export_support_bundle(&mut self, cx: &mut Context<Self>) {
        let span = tracing::info_span!("support_bundle");
        let _in = span.enter();
        tracing::info!("support bundle asked");
        let name = rustle_telemetry::bundle::file_name(chrono::Local::now());
        let chosen = cx.prompt_for_new_path(&crate::support_bundle::start_folder(), Some(&name));
        let parts = crate::support_bundle::parts(self.log_dir.clone(), &self.settings, &self.logs);
        let span = span.clone();
        cx.spawn(async move |this, cx| {
            let path = match chosen.await {
                Ok(Ok(Some(path))) => path,
                // The save window was closed without picking a place.
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => {
                    let _ = this.update(cx, |view, cx| view.support_bundle_done(Err(e.to_string()), cx));
                    return;
                }
            };
            if this.update(cx, |view, cx| view.store_if_unlocked(cx).is_none()).unwrap_or(true) {
                return;
            }
            let result = crate::scan::on_own_thread(move || {
                let _span = span.entered();
                let chosen = path;
                let path = crate::support_bundle::with_zip_ending(chosen.clone());
                let summary = if path == chosen {
                    rustle_telemetry::bundle::write(&parts, &path).map_err(|e| e.to_string())?
                } else {
                    rustle_telemetry::bundle::write_new(&parts, &path).map_err(|e| {
                        if e.kind() == std::io::ErrorKind::AlreadyExists {
                            "That zip already exists. Select it explicitly to replace it.".to_string()
                        } else {
                            e.to_string()
                        }
                    })?
                };
                if let Err(e) = crate::support_bundle::show_in_folder(&path) {
                    tracing::warn!(error = %e, "could not open the folder of the support bundle");
                }
                Ok((path, summary))
            })
            .await
            .unwrap_or_else(|| Err("making the bundle stopped".into()));
            let _ = this.update(cx, |view, cx| view.support_bundle_done(result, cx));
        })
        .detach();
    }

    pub(super) fn support_bundle_done(&mut self, result: Result<(PathBuf, Summary), String>, cx: &mut Context<Self>) {
        let note = match result {
            Ok((path, summary)) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let b = &summary.blanked;
                Ok(format!(
                    "Saved {name} ({} files). Blanked: {} addresses, {} server names, {} IP addresses.",
                    summary.files.len(),
                    b.addresses,
                    b.servers,
                    b.ip_addresses
                ))
            }
            Err(e) => {
                tracing::warn!(error = %e, "support bundle failed");
                Err(format!("The support bundle could not be saved: {e}"))
            }
        };
        self.state.status = match &note {
            Ok(text) => Status::Ok(text.clone()),
            Err(text) => Status::Error(text.clone()),
        };
        if let Some(settings) = &self.settings_view {
            settings.update(cx, |view, cx| {
                view.bundle_note = Some(note);
                cx.notify();
            });
        }
        cx.notify();
    }
}
