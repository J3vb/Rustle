//! The support bundle from the app's side: what it is made of, the list the Settings
//! dialog shows before it is made, and showing the zip in Explorer after.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{FontWeight, div, px};
use rustle_telemetry::LogBuffer;
use rustle_telemetry::bundle::{BundleParts, LEFT_OUT, WHAT_GOES_IN, recent_logs};

use crate::settings::Settings;
use crate::theme::Theme;

/// The newest lines of the Activity panel that go in.
const ACTIVITY_LINES: usize = 500;

/// Everything the bundle is made from. Only logs, versions and settings: the mail
/// store and its key are not reachable from here.
pub fn parts(log_dir: Option<PathBuf>, settings: &Settings, logs: &LogBuffer) -> BundleParts {
    let mut activity = logs.snapshot();
    let skip = activity.len().saturating_sub(ACTIVITY_LINES);
    activity.drain(..skip);
    let settings_json = serde_json::to_string_pretty(settings)
        .inspect_err(|e| tracing::warn!(error = %e, "settings could not be written for the support bundle"))
        .ok();
    BundleParts { log_dir, about: about(), settings_json, activity, names: own_names(), ..Default::default() }
}

fn about() -> Vec<(String, String)> {
    let os = rustle_winshell::about::windows_version().unwrap_or_else(|| std::env::consts::OS.to_string());
    vec![
        ("Rustle".into(), env!("CARGO_PKG_VERSION").into()),
        ("System".into(), os),
        ("Processor".into(), std::env::consts::ARCH.into()),
        ("Made".into(), chrono::Local::now().format("%Y-%m-%d %H:%M %:z").to_string()),
    ]
}

/// The user and computer name, to blank wherever they show up.
pub(crate) fn own_names() -> Vec<String> {
    ["USERNAME", "USER", "COMPUTERNAME", "HOSTNAME"].into_iter().filter_map(|v| std::env::var(v).ok()).collect()
}

/// Where the save window opens: the Downloads folder.
pub fn start_folder() -> PathBuf {
    crate::attachments::downloads().unwrap_or_default()
}

/// A bundle always ends in `.zip`, also when another name (or a dotted name like `bug.2026`) was typed.
pub fn with_zip_ending(path: PathBuf) -> PathBuf {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) {
        return path;
    }
    let mut os = path.into_os_string();
    os.push(".zip");
    PathBuf::from(os)
}

/// Open a folder in the file manager.
pub fn open_folder(dir: &Path) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let _starting = crate::spawn::lock();
    #[cfg(windows)]
    {
        std::process::Command::new(explorer()).arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        open::that_detached(dir)
    }
}

/// Explorer by its full path, so running rustle.exe out of Downloads cannot
/// accidentally execute a planted Downloads\explorer.exe.
#[cfg(windows)]
fn explorer() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("explorer.exe")
}

/// Open the folder of the bundle, with the bundle selected where Windows can.
pub fn show_in_folder(path: &Path) -> std::io::Result<()> {
    if cfg!(test) {
        return Ok(());
    }
    let _starting = crate::spawn::lock();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer wants the quotes after the comma, which std would put around the whole argument.
        // Spawn without blocking the UI thread if Explorer is slow to answer.
        std::process::Command::new(explorer()).raw_arg(format!("/select,\"{}\"", path.display())).spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        open::that_detached(path.parent().unwrap_or(path))
    }
}

fn kb(bytes: u64) -> String {
    match bytes {
        b if b >= 1024 * 1024 => format!("{:.1} MB", b as f64 / (1024. * 1024.)),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// The list the Settings dialog shows under "Support bundle": what goes in (with the
/// log files of this PC) and what never does.
pub fn preview(log_dir: Option<&Path>) -> gpui::Div {
    let logs = log_dir.map(recent_logs).unwrap_or_default();
    let item = |text: String| div().pl_3().child(format!("• {text}"));
    let heading =
        |text: &'static str| div().pt_1().font_weight(FontWeight::MEDIUM).text_color(Theme::bright()).child(text);
    let files = if logs.is_empty() {
        vec![item("No log files found yet".into())]
    } else {
        logs.iter()
            .map(|l| {
                let size = if l.bytes > rustle_telemetry::bundle::MAX_LOG_BYTES {
                    format!("{}, the newest 8 MB go in", kb(l.bytes))
                } else {
                    kb(l.bytes)
                };
                item(format!("{} ({size})", l.name))
            })
            .collect()
    };
    div()
        .debug_selector(|| "support-bundle-preview".into())
        .flex()
        .flex_col()
        .gap(px(2.))
        .p_3()
        .rounded(px(4.))
        .bg(Theme::bg())
        .border_1()
        .border_color(Theme::border())
        .text_xs()
        .text_color(Theme::text())
        .child(heading("Goes in"))
        .children(WHAT_GOES_IN.iter().map(|l| item(l.to_string())))
        .child(heading("Log files"))
        .children(files)
        .child(heading("Never goes in"))
        .children(LEFT_OUT.iter().map(|l| item(l.to_string())))
        .child(
            div()
                .pt_1()
                .text_color(Theme::muted())
                .child("A README.txt in the zip says the same. You can open the zip and look before you send it."),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_name_always_ends_in_zip() {
        assert_eq!(with_zip_ending("a/b.zip".into()), PathBuf::from("a/b.zip"));
        assert_eq!(with_zip_ending("a/b.ZIP".into()), PathBuf::from("a/b.ZIP"));
        assert_eq!(with_zip_ending("a/b".into()), PathBuf::from("a/b.zip"));
        assert_eq!(with_zip_ending("a/bug.2026".into()), PathBuf::from("a/bug.2026.zip"));
        assert_eq!(with_zip_ending("a/b.txt".into()), PathBuf::from("a/b.txt.zip"));
    }

    #[test]
    fn the_parts_hold_settings_and_the_newest_activity_but_no_more() {
        let logs = LogBuffer::new(2000);
        for i in 0..600 {
            logs.push(rustle_telemetry::LogEntry {
                seq: 0,
                time: chrono::Local::now(),
                level: tracing::Level::INFO,
                target: "t".into(),
                spans: String::new(),
                message: format!("m{i}"),
                fields: String::new(),
            });
        }
        let settings = Settings { font: "OpenDyslexic".into(), ..Settings::default() };
        let parts = parts(None, &settings, &logs);
        assert_eq!(parts.activity.len(), ACTIVITY_LINES);
        assert_eq!(parts.activity[0].message, "m100", "the oldest lines are left out");
        assert!(parts.settings_json.unwrap().contains("OpenDyslexic"));
        assert_eq!(parts.about[0], ("Rustle".to_string(), env!("CARGO_PKG_VERSION").to_string()));
        assert_eq!(kb(1), "1 KB");
        assert_eq!(kb(3 * 1024 * 1024), "3.0 MB");
    }
}
