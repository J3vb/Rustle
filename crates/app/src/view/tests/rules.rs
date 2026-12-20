//! Mail rules: made from a mail, saved, run on the Inbox.

use super::*;
use rustle_domain::{RuleAction, RuleField};

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn stored_rules(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<rustle_domain::Rule> {
    view.read_with(cx, |v, _| {
        let acc = v.state.accounts[0].account.id;
        v.state.store().rules(acc).unwrap()
    })
}

#[gpui::test]
fn make_a_rule_from_a_mail_moves_that_sender_to_a_folder(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    click(cx, "message-0");
    right_click(cx, "message-0");
    pick(cx, "menu-make-rule");
    assert!(cx.debug_bounds("rule-editor").is_some(), "the editor opens with the sender filled in");

    click(cx, "rule-save");
    assert!(cx.debug_bounds("rules-problem").is_some(), "no action picked yet");
    assert!(stored_rules(&view, cx).is_empty());

    click(cx, "rule-move-0");
    click(cx, "rule-save");
    let rules = stored_rules(&view, cx);
    assert_eq!(rules.len(), 1);
    assert_eq!((rules[0].field, rules[0].contains.as_str()), (RuleField::From, "anna@example.be"));
    assert!(matches!(rules[0].action, RuleAction::Move(_)));
    assert!(cx.debug_bounds("rule-0").is_some(), "listed");

    rec.take();
    click(cx, "rules-run");
    let inbox = view.read_with(cx, |v, _| v.state.selected_folder.unwrap());
    assert_eq!(rec.take(), vec![Command::RunRules(inbox)]);
    assert!(view.read_with(cx, |v, _| v.rules_dialog.is_none()), "closes after Run");
}

#[gpui::test]
fn rules_can_be_turned_off_and_deleted_and_escape_closes(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    store
        .save_rule(&rustle_domain::Rule {
            id: None,
            account: acc,
            field: RuleField::Subject,
            contains: "sale".into(),
            action: RuleAction::MarkRead,
            enabled: true,
        })
        .unwrap();
    let (view, _rec, cx) = open_with(cx, store);
    let name: &'static str = Box::leak(format!("account-{}", acc.0).into_boxed_str());
    right_click(cx, name);
    pick(cx, "menu-rules");
    click(cx, "rule-toggle-0");
    assert!(!stored_rules(&view, cx)[0].enabled);
    let dialog_sees = view.read_with(cx, |v, cx| v.rules_dialog.as_deref().unwrap().read(cx).rules().len());
    assert_eq!(dialog_sees, 1);
    click(cx, "rule-delete-0");
    assert!(stored_rules(&view, cx).is_empty());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.rules_dialog.is_none()));
}

#[gpui::test]
fn saving_a_rule_left_open_during_sync_cannot_restore_a_replaced_destination(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let work = store.upsert_folder(account, "Work", Some("/"), None).unwrap();
    store.set_uid_validity(work, 7).unwrap();
    let id = store
        .save_rule(&rustle_domain::Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        })
        .unwrap();
    let (view, _rec, cx) = open_with(cx, store.clone());
    let name: &'static str = Box::leak(format!("account-{}", account.0).into_boxed_str());
    right_click(cx, name);
    pick(cx, "menu-rules");
    click(cx, "rule-edit-0");
    assert!(store.set_uid_validity(work, 8).unwrap());
    click(cx, "rule-save");
    assert!(cx.debug_bounds("rules-problem").is_some());
    let rule = &stored_rules(&view, cx)[0];
    assert_eq!(rule.id, Some(id));
    assert_eq!(rule.action, RuleAction::DetachedMove);
    assert!(!rule.enabled);
    assert_eq!(store.detached_move_paths(account).unwrap()[&id], "Work");
}

#[gpui::test]
fn saving_a_trash_rule_left_open_during_sync_keeps_it_paused(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    let trash = store.upsert_folder(account, "Trash", Some("/"), Some(rustle_domain::FolderRole::Trash)).unwrap();
    store.set_uid_validity(trash, 7).unwrap();
    let id = store
        .save_rule(&rustle_domain::Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "offer".into(),
            action: RuleAction::Trash,
            enabled: true,
        })
        .unwrap();
    let (view, rec, cx) = open_with(cx, store.clone());
    let name: &'static str = Box::leak(format!("account-{}", account.0).into_boxed_str());
    right_click(cx, name);
    pick(cx, "menu-rules");
    click(cx, "rule-edit-0");
    assert!(store.set_uid_validity(trash, 8).unwrap());
    rec.events.try_send(Event::FoldersRefreshed { account }).unwrap();
    cx.run_until_parked();
    assert!(!stored_rules(&view, cx)[0].enabled);
    click(cx, "rule-save");
    assert!(cx.debug_bounds("rules-problem").is_some());
    let rule = &stored_rules(&view, cx)[0];
    assert_eq!(rule.id, Some(id));
    assert_eq!(rule.action, RuleAction::Trash);
    assert!(!rule.enabled);

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    right_click(cx, name);
    pick(cx, "menu-rules");
    click(cx, "rule-toggle-0");
    assert!(stored_rules(&view, cx)[0].enabled);
}

#[gpui::test]
fn the_engine_answer_is_shown_in_the_status_bar(cx: &mut TestAppContext) {
    let (view, rec, cx) = open_with(cx, store_with_mail());
    let inbox = view.read_with(cx, |v, _| v.state.selected_folder.unwrap());
    rec.events.try_send(Event::RulesRan { folder: inbox, acted: 3, error: None }).unwrap();
    cx.run_until_parked();
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("The rules sorted 3 mails.".into())));
}
