//! Settings > Help > Export support bundle: the list of what goes in, the save window,
//! the zip it makes and what it says after.

use std::io::Read;

use gpui::TestAppContext;

use super::*;

fn zip_texts(path: &std::path::Path) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut f = zip.by_index(i).unwrap();
            let mut text = String::new();
            f.read_to_string(&mut text).unwrap();
            (f.name().unwrap().to_string(), text)
        })
        .collect()
}

#[gpui::test]
fn the_help_tab_shows_what_goes_in_and_saves_a_scrubbed_zip(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let log = format!("rustle.{}.jsonl", chrono::Utc::now().date_naive());
    std::fs::write(
        logs.join(&log),
        "{\"fields\":{\"message\":\"logged in\",\"username\":\"jan@firma.be\",\"password\":\"hunter2\"}}\n",
    )
    .unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    view.update(cx, |v, _| v.use_log_dir(logs));
    open_settings_dialog(&view, cx);

    pick(cx, "support-bundle-show");
    assert!(cx.debug_bounds("settings-group-help").is_some(), "the chip is on the Help tab");
    assert!(cx.debug_bounds("support-bundle-preview").is_some(), "the list of what goes in shows");
    pick(cx, "support-bundle-show");
    assert!(cx.debug_bounds("support-bundle-preview").is_none(), "a second click hides it");

    // Closing the save window makes nothing and says nothing.
    pick(cx, "support-bundle-export");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert!(cx.debug_bounds("support-bundle-note").is_none());

    // A name without .zip gets it.
    pick(cx, "support-bundle-export");
    let target = dir.path().join("for-the-bug");
    cx.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    cx.run_until_parked();
    let zip = dir.path().join("for-the-bug.zip");
    let files = zip_texts(&zip);
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names[0], format!("logs/{log}"));
    assert_eq!(&names[1..], ["activity.txt", "settings.json", "system.txt", "README.txt"]);
    let all: String = files.iter().map(|(_, t)| t.as_str()).collect();
    assert!(!all.contains("hunter2") && !all.contains("jan@") && !all.contains("firma.be"), "{all}");
    assert!(all.contains("[address 1]@[server 1]"), "{all}");
    assert!(all.contains("\"sync_minutes\""), "the settings go in");

    assert!(cx.debug_bounds("support-bundle-note").is_some(), "the dialog says where it went");
    let status = view.read_with(cx, |v, _| v.state.status.clone());
    assert!(matches!(&status, Status::Ok(text) if text.contains("for-the-bug.zip")), "{status:?}");
}

#[gpui::test]
fn a_bundle_that_cannot_be_saved_says_why(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    pick(cx, "support-bundle-export");
    let target = dir.path().join("no-such-folder").join("b.zip");
    cx.simulate_new_path_selection(move |_| Some(target));
    cx.run_until_parked();
    let status = view.read_with(cx, |v, _| v.state.status.clone());
    assert!(matches!(&status, Status::Error(text) if text.contains("could not be saved")), "{status:?}");
    assert!(cx.debug_bounds("support-bundle-note").is_some());
}

#[gpui::test]
fn adding_a_zip_extension_never_overwrites_an_unconfirmed_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let zip = dir.path().join("report.zip");
    std::fs::write(&zip, b"previous").unwrap();
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    open_settings_dialog(&view, cx);
    pick(cx, "support-bundle-export");
    let target = dir.path().join("report");
    cx.simulate_new_path_selection(move |_| Some(target));
    cx.run_until_parked();
    assert_eq!(std::fs::read(&zip).unwrap(), b"previous");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    let status = view.read_with(cx, |v, _| v.state.status.clone());
    assert!(matches!(status, Status::Error(_)));
}
