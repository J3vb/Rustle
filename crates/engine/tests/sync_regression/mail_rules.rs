//! Mail rules run by the engine on new mail and on command (see `engine/src/rules.rs`).

use super::*;
use rustle_accounts::CredentialSource;
use rustle_domain::{FolderId, Rule, RuleAction, RuleField};
use rustle_engine::MailBackend;
use rustle_engine::rules::{on_folder, on_new_mail};

pub(crate) fn rule(s: &Setup, field: RuleField, contains: &str, action: RuleAction) {
    s.store
        .save_rule(&Rule { id: None, account: s.account.id, field, contains: contains.into(), action, enabled: true })
        .unwrap();
}

/// New mail that a rule moves away is moved on the server and gets no notice; other
/// new mail still does.
#[test]
fn rules_sort_new_mail_and_moved_mail_gets_no_notice() {
    let s = setup();
    s.server.add_folder("News", None);
    s.server.deliver("INBOX", "Already there", "news@shop.example", 100);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    let news = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "News").unwrap().id;
    rule(&s, RuleField::From, "shop.example", RuleAction::Move(news));
    rule(&s, RuleField::Subject, "invoice", RuleAction::Flag);
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    s.server.deliver("INBOX", "Big sale", "news@shop.example", 200);
    s.server.deliver("INBOX", "Your invoice", "Anna <anna@example.com>", 300);
    let events = events_until(&handle, |e| matches!(e, Event::NewMail { .. }));
    assert_eq!(new_mail_subjects(&events), vec!["Your invoice"], "the moved mail is not news: {events:?}");
    wait_until("the sale moved on the server", || s.server.uids("News").len() == 1);
    wait_until("News shows the sale", || s.store.list_messages(news, 10, 0).unwrap().len() == 1);
    assert_eq!(s.server.uids("INBOX").len(), 2, "the old mail and the invoice stay");
    let invoice = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.subject == "Your invoice");
    assert!(invoice.is_some_and(|m| m.flags.flagged), "flagged by the second rule");
    handle.shutdown();
}

/// Regression: "to Trash" on an account without a Trash folder deleted the mail for
/// good. A rule never deletes for good, so the mail stays.
#[test]
fn a_trash_rule_without_a_trash_folder_leaves_the_mail() {
    let s = setup();
    s.server.deliver("INBOX", "Spam offer", "deals@spam.example", 100);
    let handle = quiet_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    rule(&s, RuleField::From, "spam.example", RuleAction::Trash);
    handle.send(Command::RunRules(s.inbox().id));
    let events = events_until(&handle, |e| matches!(e, Event::RulesRan { .. }));
    assert_eq!(events.last(), Some(&Event::RulesRan { folder: s.inbox().id, acted: 0, error: None }));
    assert_eq!(s.server.uids("INBOX").len(), 1, "still on the server");
    assert_eq!(s.store.list_messages(s.inbox().id, 10, 0).unwrap().len(), 1, "still in the list");
    handle.shutdown();
}

/// With a Trash folder the mail moves there, and the Trash list shows it right away.
#[test]
fn a_trash_rule_moves_mail_to_trash_and_trash_shows_it() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.deliver("INBOX", "Spam offer", "deals@spam.example", 100);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    let trash = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Trash").unwrap().id;
    rule(&s, RuleField::From, "spam.example", RuleAction::Trash);
    handle.send(Command::RunRules(s.inbox().id));
    events_until(&handle, |e| matches!(e, Event::RulesRan { acted: 1, .. }));
    wait_until("the mail is in Trash on the server", || s.server.uids("Trash").len() == 1);
    wait_until("Trash shows the mail", || s.store.list_messages(trash, 10, 0).unwrap().len() == 1);
    assert!(s.server.uids("INBOX").is_empty());
    handle.shutdown();
}

/// When the server refuses the move, the mail comes back in the Inbox list.
#[test]
fn a_failed_rule_move_brings_the_mail_back() {
    let s = setup();
    s.server.add_folder("News", None);
    s.server.deliver("INBOX", "Big sale", "news@shop.example", 100);
    let handle = quiet_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    let news = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "News").unwrap().id;
    rule(&s, RuleField::From, "shop.example", RuleAction::Move(news));
    s.server.fail_actions(true);
    handle.send(Command::RunRules(s.inbox().id));
    events_until(&handle, |e| matches!(e, Event::RulesRan { .. }));
    wait_until("the Inbox shows the mail again", || s.store.list_messages(s.inbox().id, 10, 0).unwrap().len() == 1);
    assert_eq!(s.server.uids("INBOX").len(), 1);
    handle.shutdown();
}

/// Regression: when a rule's move failed, the new-mail notice still named the mail's
/// old row, which the move had already removed. Such mail gets no notice; it comes
/// back in the Inbox list with the refresh.
#[test]
fn a_failed_rule_move_sends_no_notice_for_a_row_that_is_gone() {
    let s = setup();
    s.server.add_folder("News", None);
    // The first sync, outside the engine: mail after it counts as new.
    tokio::runtime::Runtime::new().unwrap().block_on(s.sync());
    let handle = quiet_engine(&s);
    let news = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "News").unwrap().id;
    rule(&s, RuleField::From, "shop.example", RuleAction::Move(news));
    s.server.deliver("INBOX", "Big sale", "news@shop.example", 200);
    s.server.fail_actions(true);
    handle.send(Command::SyncAccount(s.account.id));
    // After the sync: one refresh for the rules' work, then one when the folders were looked at again.
    let refreshes = std::cell::Cell::new(0);
    let events = events_until(&handle, |e| {
        if matches!(e, Event::FoldersRefreshed { .. }) {
            refreshes.set(refreshes.get() + 1);
        }
        refreshes.get() == 2
    });
    assert_eq!(s.store.list_messages(s.inbox().id, 10, 0).unwrap().len(), 1, "the mail is back in the list");
    assert!(new_mail_subjects(&events).is_empty(), "{events:?}");
    handle.shutdown();
}

/// Rules work on the Inbox only, also when a command names another folder.
#[test]
fn run_rules_refuses_a_folder_that_is_not_an_inbox() {
    let s = setup();
    s.server.deliver("Sent", "My own mail", "me@telenet.be", 100);
    let handle = quiet_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    rule(&s, RuleField::From, "telenet.be", RuleAction::MarkRead);
    let sent = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Sent").unwrap().id;
    handle.send(Command::RunRules(sent));
    let events = events_until(&handle, |e| matches!(e, Event::RulesRan { .. }));
    assert!(matches!(events.last(), Some(Event::RulesRan { acted: 0, error: Some(_), .. })), "{:?}", events.last());
    assert!(s.store.list_messages(sent, 10, 0).unwrap().iter().all(|m| !m.flags.seen));
    handle.shutdown();
}

/// Mail a rule had nothing to do with (already read) is not counted.
#[test]
fn mail_a_rule_changes_nothing_on_is_not_counted() {
    let s = setup();
    s.server.deliver("INBOX", "Newsletter", "news@shop.example", 100);
    let handle = quiet_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    rule(&s, RuleField::From, "shop.example", RuleAction::MarkRead);
    handle.send(Command::RunRules(s.inbox().id));
    events_until(&handle, |e| matches!(e, Event::RulesRan { acted: 1, .. }));
    handle.send(Command::RunRules(s.inbox().id));
    let events = events_until(&handle, |e| matches!(e, Event::RulesRan { .. }));
    assert_eq!(events.last(), Some(&Event::RulesRan { folder: s.inbox().id, acted: 0, error: None }));
    handle.shutdown();
}

#[test]
fn run_rules_on_a_folder_works_on_mail_that_was_already_there() {
    let s = setup();
    s.server.deliver("INBOX", "Old newsletter", "news@shop.example", 100);
    s.server.deliver("INBOX", "From Anna", "anna@example.com", 200);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    rule(&s, RuleField::From, "shop.example", RuleAction::MarkRead);
    handle.send(Command::RunRules(s.inbox().id));
    let events = events_until(&handle, |e| matches!(e, Event::RulesRan { .. }));
    assert_eq!(events.last(), Some(&Event::RulesRan { folder: s.inbox().id, acted: 1, error: None }));
    let read: Vec<_> = s
        .store
        .list_messages(s.inbox().id, 10, 0)
        .unwrap()
        .into_iter()
        .filter(|m| m.flags.seen)
        .map(|m| m.subject)
        .collect();
    assert_eq!(read, vec!["Old newsletter"]);
    handle.shutdown();
}

#[test]
fn run_rules_log_line_holds_no_mail_text() {
    let cmd = Command::RunRules(rustle_domain::FolderId(4));
    assert_eq!(cmd.summary(), "RunRules folder=4");
}

/// An engine without an inbox watch, so nothing but the code under test syncs.
pub(super) fn quiet_engine(s: &Setup) -> rustle_engine::EngineHandle {
    Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    })
}

/// Audit M9: mail that came in while the rules' failed move was being put right went
/// straight to a notice, past the rules.
#[test]
fn mail_found_while_the_rules_put_a_failed_move_right_goes_through_the_rules_too() {
    let s = setup();
    s.server.add_folder("News", None);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    let news = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "News").unwrap().id;
    rule(&s, RuleField::From, "shop.example", RuleAction::Move(news));
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    s.server.next_move_fails_as_mail_arrives("Second sale", "news@shop.example");
    s.server.deliver("INBOX", "Big sale", "news@shop.example", 200);
    // The Inbox look after the failed move finds both: the rules move both this time.
    wait_until("both sales moved by the rule", || s.server.uids("News").len() == 2);
    assert!(s.server.uids("INBOX").is_empty());
    let events = events_until(&handle, |e| matches!(e, Event::FoldersRefreshed { .. }));
    assert!(new_mail_subjects(&events).is_empty(), "no notice for mail the rules moved: {events:?}");
    handle.shutdown();
}

#[tokio::test]
async fn manual_rules_reach_the_oldest_message_even_when_the_first_batch_moves() {
    let s = setup();
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    let oldest = s.server.deliver("INBOX", "Flag this", "a@example.org", 1);
    for date in 2..=5_000 {
        s.server.deliver("INBOX", "Other mail", "a@example.org", date);
    }
    s.server.deliver("INBOX", "Move this", "a@example.org", 5_001);
    s.sync_with(&SyncOptions { initial_window: 5_001, ..Default::default() }).await;
    let inbox = s.inbox().id;
    assert_eq!(s.store.count_messages(inbox).unwrap(), 5_001);
    let archive = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Archive").unwrap().id;
    rule(&s, RuleField::Subject, "Move this", RuleAction::Move(archive));
    rule(&s, RuleField::Subject, "Flag this", RuleAction::Flag);
    let report = rustle_engine::rules::on_folder(&s.store, &s.pool(), inbox).await.unwrap();
    assert_eq!(report.error, None);
    assert_eq!(report.acted, 2);
    assert_eq!(report.moved.len(), 1);
    assert_eq!(report.refresh, [archive]);
    assert!(s.server.flags("INBOX", oldest).unwrap().flagged);
}

#[tokio::test]
async fn an_unavailable_trash_does_not_stop_later_rules() {
    for unselectable in [false, true] {
        let s = setup();
        let uid = s.server.deliver("INBOX", "Offer", "shop@example.org", 1);
        s.sync().await;
        if unselectable {
            s.store.upsert_folder(s.account.id, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
            s.store.set_folder_selectable(s.account.id, "Trash", false).unwrap();
        }
        rule(&s, RuleField::Subject, "offer", RuleAction::Trash);
        rule(&s, RuleField::Subject, "offer", RuleAction::Flag);
        let report = rustle_engine::rules::on_folder(&s.store, &s.pool(), s.inbox().id).await.unwrap();
        assert_eq!(report.error, None);
        assert_eq!(report.acted, 1);
        assert!(report.moved.is_empty());
        assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    }
}

#[test]
fn a_new_delivery_does_not_repeat_a_rule_copy_after_store_was_refused() {
    let s = setup();
    s.server.add_folder("News", None);
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    let news = folder_id(&s, "News");
    rule(&s, RuleField::From, "shop.example", RuleAction::Move(news));
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);

    s.server.refuse_store_after_copy_as_mail_arrives("Third", "friend@example.com");
    s.server.deliver("INBOX", "Sale", "news@shop.example", 200);
    s.server.deliver("INBOX", "Second", "friend@example.com", 300);
    events_until(&handle, |e| matches!(e, Event::NewMail { mail, .. } if mail.iter().any(|m| m.subject == "Third")));
    wait_until("the copied mail is shown", || s.store.count_messages(news).unwrap() == 1);
    assert_eq!(s.server.uids("News"), [1]);
    assert_eq!(s.server.uids("INBOX").len(), 3);
    handle.shutdown();
}

#[tokio::test]
async fn manual_rules_skip_a_pending_move_and_still_move_the_rest_of_the_batch() {
    let s = setup();
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    let pending = s.server.deliver("INBOX", "Sale A", "shop@example.org", 1);
    s.server.deliver("INBOX", "Sale B", "shop@example.org", 2);
    s.sync().await;
    let inbox = s.inbox();
    let archive = folder_id(&s, "Archive");
    rule(&s, RuleField::Subject, "Sale", RuleAction::Move(archive));
    let hidden = s.store.hide_for_move(inbox.id, inbox.uid_validity, &[pending]).unwrap();
    let report = rustle_engine::rules::on_folder(&s.store, &s.pool(), inbox.id).await.unwrap();
    assert_eq!(report.error, None);
    assert_eq!(report.acted, 1);
    assert_eq!(s.server.uids("INBOX"), [pending]);
    assert_eq!(s.server.uids("Archive").len(), 1);
    assert_eq!(s.store.count_messages(inbox.id).unwrap(), 0);
    drop(hidden);
    assert_eq!(s.first_inbox_message().uid, pending);
}

#[tokio::test]
async fn manual_rules_claim_only_available_rows_after_waiting_for_flags() {
    for pending in [false, true] {
        let s = setup();
        s.server.add_folder("Archive", Some(FolderRole::Archive));
        let a = s.server.deliver("INBOX", "Sale A", "shop@example.org", 1);
        s.server.deliver("INBOX", "Sale B", "shop@example.org", 2);
        s.sync().await;
        let inbox = s.inbox();
        let b = s.first_inbox_message().id;
        rule(&s, RuleField::Subject, "Sale", RuleAction::Move(folder_id(&s, "Archive")));

        // Poll the rules first. They read both rows and then wait for B's flag.
        let pool = s.pool();
        let flag = pool.start_flags(b, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
        let rules = rustle_engine::rules::on_folder(&s.store, &pool, inbox.id);
        let change = async {
            let hidden = if pending {
                Some(s.store.hide_for_move(inbox.id, inbox.uid_validity, &[a]).unwrap())
            } else {
                s.server.expunge("INBOX", a);
                s.store.delete_uids(inbox.id, &[a]).unwrap();
                None
            };
            pool.send_flags(flag).await.unwrap();
            hidden
        };
        let (report, hidden) = tokio::join!(biased; rules, change);
        let report = report.unwrap();
        assert_eq!(report.error, None);
        assert_eq!(report.acted, 1);
        assert_eq!(report.moved, [b]);
        assert_eq!(s.server.uids("Archive"), [1]);
        assert!(s.server.flags("Archive", 1).unwrap().flagged);
        assert_eq!(s.store.count_messages(inbox.id).unwrap(), 0);
        drop(hidden);
        assert_eq!(s.store.count_messages(inbox.id).unwrap(), u32::from(pending));
    }
}

#[tokio::test]
async fn automatic_rules_claim_only_available_arrivals_and_recheck_notices() {
    for (pending, move_b) in [(false, true), (true, true), (false, false)] {
        let s = setup();
        s.server.add_folder("Archive", Some(FolderRole::Archive));
        s.sync().await;
        let inbox = s.inbox();
        let archive = folder_id(&s, "Archive");
        rule(&s, RuleField::Subject, "Sale", RuleAction::Move(archive));
        let a = s.server.deliver("INBOX", "Sale A", "shop@example.org", 1);
        let subject = if move_b { "Sale B" } else { "Invoice B" };
        s.server.deliver("INBOX", subject, "shop@example.org", 2);
        let arrivals = s.sync().await.new_mail;
        assert_eq!(arrivals.len(), 2);
        let b = s.first_inbox_message().id;

        let pool = s.pool();
        let flag = pool.start_flags(b, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
        let rules = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, arrivals);
        let change = async {
            let hidden = if pending {
                Some(s.store.hide_for_move(inbox.id, inbox.uid_validity, &[a]).unwrap())
            } else {
                s.server.expunge("INBOX", a);
                s.store.delete_uids(inbox.id, &[a]).unwrap();
                None
            };
            pool.send_flags(flag).await.unwrap();
            hidden
        };
        let ((notices, report), hidden) = tokio::join!(biased; rules, change);
        assert_eq!(report.error, None);
        assert!(report.failed.is_empty() && report.retry.is_empty());
        assert_eq!(report.acted, usize::from(move_b));
        if move_b {
            assert!(notices.is_empty());
            assert_eq!(report.moved, [b]);
            assert_eq!(report.refresh, [archive]);
            assert_eq!(s.server.uids("Archive"), [1]);
            assert!(s.server.flags("Archive", 1).unwrap().flagged);
        } else {
            assert_eq!(notices.len(), 1);
            assert_eq!(notices[0].message, b);
            assert!(s.server.uids("Archive").is_empty());
        }
        drop(hidden);
        assert!(s.sync().await.new_mail.is_empty());
    }
}

#[tokio::test]
async fn a_recreated_rule_destination_is_paused_even_without_a_pending_rename() {
    for inbox_only in [false, true] {
        let s = setup();
        s.server.add_folder("Work", None);
        s.server.deliver("Work", "before", "a@example.org", 1);
        s.sync().await;
        let account = s.account.id;
        let work = folder_id(&s, "Work");
        rule(&s, RuleField::Subject, "plan", RuleAction::Move(work));
        let (shown, generation) = s.store.rules_with_validity(account).unwrap().remove(0);
        let saved = shown.id.unwrap();

        // Another client replaces the mailbox between syncs, reusing its name.
        s.server.remove_folder("Work");
        s.server.add_folder("Work", None);
        s.server.reset_uid_validity("Work");
        s.server.deliver("Work", "replacement", "b@example.org", 2);
        let uid = s.server.deliver("INBOX", "plan", "a@example.org", 3);
        let pool = s.pool();
        let inbox = s.inbox().id;
        let report = if inbox_only {
            pool.refresh_folders(account, &[inbox], &SyncOptions::default()).await.unwrap()
        } else {
            s.sync().await
        };
        assert_eq!(report.new_mail.len(), 1);
        assert!(s.store.pending_folder_renames(account).unwrap().is_empty());
        let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, account, report.new_mail).await;
        assert!(rules.moved.is_empty());
        if !inbox_only {
            assert_eq!(notices.len(), 1);
        }
        let paused = &s.store.rules(account).unwrap()[0];
        assert_eq!(paused.id, Some(saved));
        assert_eq!(paused.action, RuleAction::DetachedMove);
        assert!(!paused.enabled);
        assert_eq!(s.store.detached_move_paths(account).unwrap()[&saved], "Work");
        // An open editor must not overwrite the pause, even if the cached
        // destination still has the old generation after an Inbox-only sync.
        assert!(s.store.save_rule_as_shown(&shown, Some((work, generation)), Some(&shown)).is_err());
        let manual = rustle_engine::rules::on_folder(&s.store, &pool, inbox).await.unwrap();
        assert!(manual.moved.is_empty());
        assert_eq!(s.server.uids("INBOX"), [uid]);
        assert_eq!(s.server.uids("Work"), [1]);
    }
}

#[tokio::test]
async fn a_rule_waits_for_the_first_known_destination_generation() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.fail_folder(Some("Work"));
    s.server.deliver("INBOX", "plan", "a@example.org", 1);
    s.sync().await;
    let work = folder_id(&s, "Work");
    assert_eq!(s.store.folder(work).unwrap().uid_validity, None);
    rule(&s, RuleField::Subject, "plan", RuleAction::Move(work));
    let pool = s.pool();
    let inbox = s.inbox().id;
    let before = rustle_engine::rules::on_folder(&s.store, &pool, inbox).await.unwrap();
    assert!(before.moved.is_empty());
    assert_eq!(before.error, None);
    s.server.fail_folder(None);
    s.sync().await;
    assert_eq!(s.store.rules(s.account.id).unwrap()[0].action, RuleAction::Move(work));
    let after = rustle_engine::rules::on_folder(&s.store, &pool, inbox).await.unwrap();
    assert_eq!(after.moved.len(), 1);
    assert_eq!(s.server.uids("Work"), [1]);
}

#[tokio::test]
async fn a_rule_waiting_for_flags_cannot_follow_a_replaced_destination() {
    let s = setup();
    s.server.add_folder("Work", None);
    let uid = s.server.deliver("INBOX", "plan", "a@example.org", 1);
    s.sync().await;
    let work = folder_id(&s, "Work");
    rule(&s, RuleField::Subject, "plan", RuleAction::Move(work));
    let pool = s.pool();
    let id = s.first_inbox_message().id;
    let flag = pool.start_flags(id, rustle_engine::FlagChange { flagged: Some(true), ..Default::default() });
    let rules = rustle_engine::rules::on_folder(&s.store, &pool, s.inbox().id);
    let replace = async {
        s.server.remove_folder("Work");
        s.server.add_folder("Work", None);
        s.server.reset_uid_validity("Work");
        s.sync().await;
        pool.send_flags(flag).await.unwrap();
    };
    let (result, ()) = tokio::join!(biased; rules, replace);
    assert!(result.unwrap().moved.is_empty());
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert!(s.server.uids("Work").is_empty());
}

/// The destination is no longer the folder the rule was made for: the rule counts as
/// switched off. (A server that only refuses to open the folder is another case: see
/// `rule_retries.rs`.)
#[tokio::test]
async fn a_replaced_destination_keeps_later_rules_and_the_unread_notice() {
    for action in [RuleAction::Trash, RuleAction::Move(FolderId(0))] {
        let s = setup();
        s.server.add_folder("Trash", Some(FolderRole::Trash));
        s.sync().await;
        let account = s.account.id;
        let pool = s.pool();
        let inbox = s.inbox().id;
        let action = if action == RuleAction::Trash { action } else { RuleAction::Move(folder_id(&s, "Trash")) };
        rule(&s, RuleField::Subject, "offer", action);
        rule(&s, RuleField::Subject, "offer", RuleAction::Flag);
        s.server.reset_uid_validity("Trash");
        let uid = s.server.deliver("INBOX", "Offer", "shop@example.org", 1);
        let batch = pool.refresh_folders(account, &[inbox], &SyncOptions::default()).await.unwrap();
        assert_eq!(batch.new_mail.len(), 1);
        let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &pool, account, batch.new_mail).await;
        assert!(report.moved.is_empty());
        assert_eq!(s.server.uids("INBOX"), [uid]);
        assert!(s.server.uids("Trash").is_empty());
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].message, s.first_inbox_message().id);
        assert!(s.server.flags("INBOX", uid).unwrap().flagged);
        let trash = folder_id(&s, "Trash");
        assert_eq!(report.troubles, [rustle_engine::rules::RuleTrouble::Unavailable(trash)]);
        assert!(s.sync().await.new_mail.is_empty());
    }
}

#[tokio::test]
async fn a_rejected_reconnect_does_not_consume_committed_inbox_arrivals() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    rule(&s, RuleField::Subject, "Invoice", RuleAction::Flag);
    let uid = s.server.deliver("INBOX", "Invoice", "a@example.org", 1);
    let server = s.server.clone();
    s.server.after_next_uid_list(move || server.reject_login(true));
    s.server.lose_connection_on("Sent", 1);
    let err =
        sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await.unwrap_err();
    assert!(err.is_auth());
    let saved = s.first_inbox_message().id;

    // New sync options and pool, as after restarting and signing in again.
    s.server.reject_login(false);
    let arrivals = s.sync().await.new_mail;
    let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, arrivals).await;
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].message, saved);
    assert_eq!(report.acted, 1);
    assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    assert!(s.sync().await.new_mail.is_empty());
}

#[tokio::test]
async fn every_delivery_after_an_empty_sync_runs_rules_even_beyond_the_initial_window() {
    let s = setup();
    let opts = SyncOptions { initial_window: 2, ..Default::default() };
    s.sync_with(&opts).await;
    rule(&s, RuleField::Subject, "Invoice", RuleAction::Flag);
    let first = s.server.deliver("INBOX", "Invoice", "a@example.org", 1);
    s.server.deliver("INBOX", "Next", "a@example.org", 2);
    s.server.deliver("INBOX", "Last", "a@example.org", 3);
    let arrivals = s.sync_with(&opts).await.new_mail;
    let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, arrivals).await;
    assert!(s.server.flags("INBOX", first).unwrap().flagged);
    assert_eq!(report.acted, 1);
    assert_eq!(notices.len(), 3);
    assert_eq!(s.store.older_on_server(s.inbox().id).unwrap(), 0);
    assert!(s.sync_with(&opts).await.new_mail.is_empty());
}

/// After 500 mails moved, the destination is replaced (the rule is off, and later rules
/// see the last mail) or the server refuses to open it (the rule keeps the last mail
/// for another try: no later rule, and no notice yet).
#[tokio::test]
async fn a_failed_second_destination_check_keeps_rules_and_notice_for_the_unsent_mail() {
    for changed in [true, false] {
        let s = setup();
        s.server.add_folder("Work", None);
        s.sync().await;
        let work = folder_id(&s, "Work");
        rule(&s, RuleField::Subject, "Offer", RuleAction::Move(work));
        rule(&s, RuleField::Subject, "Offer", RuleAction::Flag);
        for date in 1..=500 {
            s.server.deliver("INBOX", "Offer", "shop@example.org", date);
        }
        let last = s.server.deliver("INBOX", "Offer 501", "shop@example.org", 501);
        let arrivals = s.sync().await.new_mail;
        assert_eq!(arrivals.len(), 501);

        // Hold the first MOVE after both folders were checked. Only the next
        // destination check sees the failure, after the first 500 have moved.
        let pool = s.pool();
        let gate = s.server.hold_moves();
        let rules = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, arrivals);
        tokio::pin!(rules);
        assert!(futures::poll!(&mut rules).is_pending());
        let server = s.server.clone();
        s.server.before_next_examine(move || {
            assert_eq!(server.uids("Work").len(), 500);
            if changed {
                server.reset_uid_validity("Work");
            } else {
                server.fail_folder(Some("Work"));
            }
        });
        gate.add_permits(2);
        let (notices, report) = rules.await;
        assert_eq!(s.server.uids("Work").len(), 500);
        assert_eq!(s.server.uids("INBOX"), [last]);
        assert_eq!(report.moved.len(), 500);
        if changed {
            assert!(s.server.flags("INBOX", last).unwrap().flagged);
            assert_eq!(notices.len(), 1);
            assert_eq!(notices[0].subject, "Offer 501");
            assert!(report.failed.is_empty() && report.retry.is_empty());
            assert!(s.sync().await.new_mail.is_empty());
        } else {
            let unsent = s.first_inbox_message().id;
            assert!(!s.server.flags("INBOX", last).unwrap().flagged, "the move rule is still the last one");
            assert!(notices.is_empty(), "{notices:?}");
            assert_eq!((report.failed, report.retry), (vec![unsent], vec![unsent]));
            let queued: Vec<_> = s.sync().await.new_mail.into_iter().map(|n| n.message).collect();
            assert_eq!(queued, [unsent], "it waits for another try");
        }
    }
}

#[tokio::test]
async fn an_expunged_arrival_does_not_cancel_store_for_the_rest_of_a_rule_batch() {
    let s = setup();
    s.sync().await;
    let inbox = s.inbox().id;
    rule(&s, RuleField::Subject, "Invoice", RuleAction::Flag);
    let gone = s.server.deliver("INBOX", "Invoice A", "a@example.org", 1);
    let kept = s.server.deliver("INBOX", "Invoice B", "a@example.org", 2);
    let arrivals = s.sync().await.new_mail;
    assert_eq!(arrivals.len(), 2);

    // Another connection sees the expunge while this batch is opening the Inbox.
    let server = s.server.clone();
    let store = s.store.clone();
    s.server.before_next_examine(move || {
        server.expunge("INBOX", gone);
        store.delete_uids(inbox, &[gone]).unwrap();
    });
    let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, arrivals).await;
    assert!(s.server.flags("INBOX", kept).unwrap().flagged);
    assert!(s.first_inbox_message().flags.flagged);
    assert_eq!(report.acted, 1);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].subject, "Invoice B");
}

#[tokio::test]
async fn a_removed_destination_while_waiting_for_flags_keeps_later_rules_and_the_notice() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let work = folder_id(&s, "Work");
    rule(&s, RuleField::Subject, "plan", RuleAction::Move(work));
    rule(&s, RuleField::Subject, "plan", RuleAction::Flag);
    let uid = s.server.deliver("INBOX", "Plan", "a@example.org", 1);
    let arrivals = s.sync().await.new_mail;
    let pool = s.pool();
    let id = s.first_inbox_message().id;
    let flag = pool.start_flags(id, rustle_engine::FlagChange { seen: Some(false), ..Default::default() });
    let rules = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, arrivals);
    let remove = async {
        s.server.remove_folder("Work");
        s.sync().await;
        assert!(s.store.folder(work).is_err());
        pool.send_flags(flag).await.unwrap();
    };
    let ((notices, report), ()) = tokio::join!(biased; rules, remove);
    assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    assert!(report.moved.is_empty() && report.failed.is_empty() && report.retry.is_empty());
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].message, id);
}

#[tokio::test]
async fn full_sync_pauses_trash_rules_when_trash_is_replaced() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.sync().await;
    rule(&s, RuleField::Subject, "offer", RuleAction::Trash);
    rule(&s, RuleField::Subject, "offer", RuleAction::Flag);
    s.server.reset_uid_validity("Trash");
    assert!(s.sync().await.folder_errors.is_empty());
    let saved = s.store.rules(s.account.id).unwrap();
    assert!(!saved[0].enabled);
    assert!(saved[1].enabled);

    let uid = s.server.deliver("INBOX", "Offer", "shop@example.org", 1);
    let arrivals = s.sync().await.new_mail;
    let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, arrivals).await;
    assert!(report.moved.is_empty());
    assert!(s.server.uids("Trash").is_empty());
    assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    assert_eq!(notices.len(), 1);
}

#[tokio::test]
async fn a_count_only_sync_or_cancelled_rules_leave_deliveries_for_the_next_run() {
    for cancel in [false, true] {
        let s = setup();
        s.server.add_folder("Work", None);
        s.sync().await;
        rule(&s, RuleField::Subject, "Invoice", RuleAction::Flag);
        let uid = s.server.deliver("INBOX", "Invoice", "a@example.org", 1);
        let server = s.server.clone();
        s.server.after_next_uid_list(move || server.reject_login(true));
        s.server.lose_connection_on("Sent", 1);
        let opts = SyncOptions::default();
        let err = sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &opts).await.unwrap_err();
        assert!(err.is_auth());
        let saved = s.first_inbox_message().id;
        s.server.reject_login(false);

        // A successful CLI sync only reads counts. The app can also shut down
        // while automatic rules wait for an earlier flag change.
        let report = s.sync().await;
        assert_eq!(report.new_messages, 0);
        if cancel {
            let pool = s.pool();
            let _hold = pool.start_flags(saved, rustle_engine::FlagChange { seen: Some(false), ..Default::default() });
            let rules = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail);
            tokio::pin!(rules);
            assert!(futures::poll!(&mut rules).is_pending());
        }
        let arrivals = s.sync().await.new_mail;
        let (notices, report) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, arrivals).await;
        assert!(s.server.flags("INBOX", uid).unwrap().flagged);
        assert_eq!(report.acted, 1);
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].message, saved);
        assert!(s.sync().await.new_mail.is_empty());
    }
}

#[test]
fn closing_during_move_capability_preserves_the_delivery_for_restart() {
    let s = setup();
    s.server.without_idle(true);
    s.server.add_folder("Work", None);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(folder_id(&s, "Work")));
    let uid = s.server.deliver("INBOX", "Plan", "a@example.org", 1);

    let (asked, _resume) = s.server.hold_next_move_capability();
    let engine = watching_engine(&s);
    engine.send(Command::SyncAccount(s.account.id));
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), asked).await.unwrap().unwrap() });
    engine.shutdown();
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert!(s.server.uids("Work").is_empty());

    s.server.deliver("INBOX", "Second", "a@example.org", 2);
    let engine = watching_engine(&s);
    engine.send(Command::SyncAccount(s.account.id));
    let events = events_until(&engine, |e| matches!(e, Event::NewMail { .. }));
    engine.shutdown();

    assert_eq!(new_mail_subjects(&events), ["Second"]);
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids("INBOX"), [uid + 1]);
    assert!(rt.block_on(s.sync()).new_mail.is_empty());
}

#[test]
fn closing_after_a_rule_copy_does_not_dispatch_it_again_on_restart() {
    let s = setup();
    s.server.without_idle(true);
    s.server.without_move(true);
    s.server.add_folder("Work", None);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(folder_id(&s, "Work")));
    let uid = s.server.deliver("INBOX", "Plan", "a@example.org", 1);

    s.server.lose_answer_of_next_copy();
    let applied = s.server.stall_next_move_reply();
    let engine = watching_engine(&s);
    engine.send(Command::SyncAccount(s.account.id));
    rt.block_on(async { tokio::time::timeout(Duration::from_secs(5), applied).await.unwrap().unwrap() });
    engine.shutdown();
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert_eq!(s.server.uids("Work"), [1]);

    s.server.deliver("INBOX", "Second", "a@example.org", 2);
    let engine = watching_engine(&s);
    engine.send(Command::SyncAccount(s.account.id));
    let events = events_until(&engine, |e| matches!(e, Event::NewMail { .. }));
    engine.shutdown();

    assert_eq!(new_mail_subjects(&events), ["Second"]);
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids("INBOX"), [uid, uid + 1]);
    assert!(rt.block_on(s.sync()).new_mail.is_empty());
}

#[tokio::test]
async fn a_removed_destination_after_examine_keeps_later_rules_and_the_notice() {
    check_late_move_refusal(false).await;
}

#[tokio::test]
async fn missing_move_capabilities_keep_later_rules_and_the_notice() {
    check_late_move_refusal(true).await;
}

async fn check_late_move_refusal(still_exists: bool) {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let work = folder_id(&s, "Work");
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(work));
    rule(&s, RuleField::Subject, "Plan", RuleAction::Flag);
    let uid = s.server.deliver("INBOX", "Plan", "a@example.org", 1);
    let arrivals = s.sync().await.new_mail;
    let pool = s.pool();
    let (selected, resume) = s.server.hold_next_select();
    if still_exists {
        s.server.without_move(true);
        s.server.without_uidplus(true);
    }
    let rules = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, arrivals);
    let during_select = async {
        tokio::time::timeout(Duration::from_secs(5), selected).await.unwrap().unwrap();
        assert!(s.store.folder(work).is_ok());
        if !still_exists {
            s.server.remove_folder("Work");
            assert!(s.sync().await.folder_errors.is_empty());
            assert!(s.store.folder(work).is_err());
        }
        resume.send(()).unwrap();
    };
    let ((notices, report), ()) = tokio::join!(rules, during_select);

    assert!(report.moved.is_empty() && report.failed.is_empty() && report.retry.is_empty());
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert!(s.server.uids("Work").is_empty());
    assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].subject, "Plan");
    assert!(s.sync().await.new_mail.is_empty());
}

#[tokio::test]
async fn a_fresh_delivery_survives_an_error_fetching_the_older_rebuild_page() {
    let s = setup();
    s.server.without_idle(true);
    let oldest = s.server.deliver("INBOX", "Oldest", "a@example.org", 1);
    s.sync().await;
    s.store.snooze(&[s.first_inbox_message().id], 500).unwrap();
    rule(&s, RuleField::Subject, "Invoice", RuleAction::Flag);
    for date in 2..=2001 {
        s.server.deliver("INBOX", "Older invoice", "b@example.org", date);
    }
    s.server.reset_uid_validity("INBOX");
    s.server.refuse_next_header_fetch_for(oldest);
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    assert_eq!(report.folder_errors[0].0, "INBOX");
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 2000);
    assert!(report.new_mail.is_empty());
    assert!(s.store.take_due_snoozes(500).unwrap().is_empty());

    let uid = s.server.deliver("INBOX", "Invoice", "a@example.org", 2002);
    let report = s.sync().await;
    assert!(report.folder_errors.is_empty());
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, report.new_mail).await;
    assert_eq!(rules.acted, 1);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].subject, "Invoice");
    assert!(s.server.flags("INBOX", uid).unwrap().flagged);
    assert!(!s.server.flags("INBOX", uid - 1).unwrap().flagged);
    let due = s.store.take_due_snoozes(500).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(s.store.message_location(due[0]).unwrap().uid, oldest);
    assert!(s.sync().await.new_mail.is_empty());
}

#[tokio::test]
async fn renumbering_preserves_the_notice_and_rule_exception_for_an_uncertain_return() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    s.server.deliver_without_id("Trash", "Offer", "shop@example.org", 2);
    s.sync().await;
    let archive = folder_id(&s, "Archive");
    rule(&s, RuleField::Subject, "Offer", RuleAction::Move(archive));
    let back = s.store.list_messages(folder_id(&s, "Trash"), 1, 0).unwrap()[0].id;
    let fresh = s.server.deliver("INBOX", "Offer today", "shop@example.org", 1);
    s.server.lose_answer_of_next_copy();
    assert!(s.pool().move_messages(&[back], s.inbox().id).await.unwrap_err().connection_lost());

    let server = s.server.clone();
    s.server.after_next_uid_list(move || server.reject_login(true));
    s.server.lose_connection_on("Sent", 1);
    let result = sync_account(&s.store, &s.server, s.creds.as_ref(), &s.account, &SyncOptions::default()).await;
    assert!(result.unwrap_err().is_auth());
    let returned = s.first_inbox_message();
    assert_eq!(returned.subject, "Offer");
    assert!(returned.message_id_header.is_none());

    s.server.reject_login(false);
    s.server.reset_uid_validity("INBOX");
    let report = s.sync().await;
    let restored = s.first_inbox_message();
    assert_ne!(restored.id, returned.id);
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &s.pool(), s.account.id, report.new_mail).await;
    assert_eq!(rules.moved.len(), 1, "only the newly delivered Offer should move");
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].message, restored.id);
    assert_eq!(s.server.uids("INBOX"), [fresh + 1]);
    assert_eq!(s.server.uids("Archive"), [1]);
    assert!(s.sync().await.new_mail.is_empty());
}

/// Round 8: a mail a rule moved, moved back to the Inbox on the phone, counted as new mail
/// and was moved again. Rules act on new mail.
#[tokio::test]
async fn a_mail_moved_back_to_the_inbox_elsewhere_is_left_there_by_the_rules() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let (account, pool) = (s.account.id, s.pool());
    rule(&s, RuleField::From, "boss@example.org", RuleAction::Move(folder_id(&s, "Work")));
    s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    on_new_mail(&s.store, &pool, account, s.sync().await.new_mail).await;
    let moved = s.server.uids("Work");
    assert_eq!(moved.len(), 1);

    let creds = s.creds.credentials(&s.account).await.unwrap();
    let mut phone = s.server.connect(&s.account, &creds).await.unwrap();
    phone.select("Work").await.unwrap();
    phone.move_messages(&moved, "INBOX").await.unwrap();
    // A rule added since does not make it new mail either.
    rule(&s, RuleField::Subject, "plan", RuleAction::Flag);
    s.server.deliver("INBOX", "Budget", "boss@example.org", 2);
    let arrivals = s.sync().await.new_mail;
    assert_eq!(arrivals.len(), 2);
    let (notices, report) = on_new_mail(&s.store, &pool, account, arrivals).await;
    assert_eq!(report.moved.len(), 1, "only the mail that is new");
    assert_eq!(notices.iter().map(|n| n.subject.as_str()).collect::<Vec<_>>(), ["Plan"]);
    let kept = s.first_inbox_message();
    assert_eq!((kept.subject.as_str(), kept.flags.flagged), ("Plan", false));

    // Asked for by hand, the rules run on it as before.
    let report = on_folder(&s.store, &pool, s.inbox().id).await.unwrap();
    assert_eq!(report.moved.len(), 1);
    assert_eq!(s.server.uids("Work").len(), 2);
}
