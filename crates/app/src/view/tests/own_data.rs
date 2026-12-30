//! Settings > Accounts and folders > Back up your own data.

use gpui::TestAppContext;
use rustle_storage::OwnData;

use super::*;

#[gpui::test]
fn the_export_button_writes_a_file_that_reads_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let store = store_with_mail();
    store.save_template("Thanks", "Thank you.").unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    open_settings_dialog(&view, cx);

    pick(cx, "own-data-export");
    assert!(cx.did_prompt_for_new_path());
    let target = dir.path().join("mine.json");
    cx.simulate_new_path_selection({
        let target = target.clone();
        move |_| Some(target)
    });
    cx.run_until_parked();

    let text = std::fs::read_to_string(&target).unwrap();
    assert!(text.contains("Thank you."));
    OwnData::from_json(&text).unwrap();
    assert!(cx.debug_bounds("own-data-note").is_some(), "the dialog says it was saved");
    let status = view.read_with(cx, |v, _| v.state.status.clone());
    assert!(matches!(&status, Status::Ok(text) if text == "Saved mine.json."), "{status:?}");
}

#[gpui::test]
fn the_import_button_adds_what_the_file_holds(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mine.json");
    let old = store_with_mail();
    old.save_template("Thanks", "Thank you.").unwrap();
    std::fs::write(&file, old.export_own_data().unwrap().to_json().unwrap()).unwrap();

    let store = store_with_mail();
    let (view, _rec, cx) = open_with(cx, store.clone());
    open_settings_dialog(&view, cx);

    pick(cx, "own-data-import");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response({
        let file = file.clone();
        move |_| Some(vec![file])
    });
    cx.run_until_parked();

    let status = view.read_with(cx, |v, _| v.state.status.clone());
    assert!(matches!(&status, Status::Ok(text) if text == "Added 1 item."), "{status:?}");
    assert_eq!(store.export_own_data().unwrap().to_json().unwrap(), std::fs::read_to_string(&file).unwrap());
}
