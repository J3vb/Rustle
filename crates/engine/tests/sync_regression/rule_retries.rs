//! A rule whose move could not be sent keeps its mail. No later rule takes it, the rule
//! tries again at a later look at the Inbox, and after the last try the mail gets its
//! notice (see `engine/src/rules.rs`).

use super::mail_rules::rule;
use super::*;
use rustle_domain::{RuleAction, RuleField};
use rustle_engine::rules::{RuleTrouble, RulesReport, on_folder, on_new_mail};

/// Ways a move can fail before anything was sent.
#[derive(Clone, Copy, Debug)]
enum Trouble {
    /// A plain no to opening the destination.
    Refused,
    /// The pooled connection breaks off, and so does the new login after it.
    Lost,
    /// "I do not understand" (BAD) to opening the destination.
    NotUnderstood,
}

const TROUBLES: [Trouble; 3] = [Trouble::Refused, Trouble::Lost, Trouble::NotUnderstood];

fn make_trouble(s: &Setup, trouble: Trouble) {
    match trouble {
        Trouble::Refused => s.server.fail_folder(Some("Work")),
        Trouble::Lost => s.server.lose_connection_on("Work", 2),
        Trouble::NotUnderstood => {
            s.server.fail_folder(Some("Work"));
            s.server.fail_as_not_understood(true);
        }
    }
}

fn end_trouble(s: &Setup) {
    s.server.fail_folder(None);
    s.server.fail_as_not_understood(false);
}

/// "From the boss: move to Work", then "from the company: to Trash".
fn work_then_trash() -> Setup {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s
}

fn add_work_then_trash_rules(s: &Setup) {
    rule(s, RuleField::From, "boss@example.org", RuleAction::Move(folder_id(s, "Work")));
    rule(s, RuleField::From, "example.org", RuleAction::Trash);
}

/// Review 22 Dec 2026 (C1, E5): every error while checking a rule's destination counted
/// as "this folder is not available", also a connection that broke off or a server that
/// said "try later". The mail then went on to the next rule that matched, which can be
/// "to Trash". A rule that moves is the last one for its mail: when its move cannot be
/// sent, the mail stays where it is and the same rule tries again later.
#[tokio::test(start_paused = true)]
async fn a_move_that_could_not_be_sent_never_falls_through_to_a_later_trash_rule() {
    for trouble in TROUBLES {
        let s = work_then_trash();
        s.sync().await;
        add_work_then_trash_rules(&s);
        let (account, inbox, pool) = (s.account.id, s.inbox().id, s.pool());
        let uid = s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
        // The pool has used its connection before, as in the running app.
        let batch = pool.refresh_folders(account, &[inbox], &SyncOptions::default()).await.unwrap();
        assert_eq!(batch.new_mail.len(), 1);
        make_trouble(&s, trouble);
        let (notices, report) = on_new_mail(&s.store, &pool, account, batch.new_mail).await;
        assert_eq!(s.server.uids("INBOX"), [uid], "{trouble:?}: the mail stays where it is");
        assert!(s.server.uids("Trash").is_empty(), "{trouble:?}: never to Trash");
        assert!(s.server.uids("Work").is_empty() && report.moved.is_empty(), "{trouble:?}");
        assert_eq!(report.retry, [s.first_inbox_message().id], "{trouble:?}: safe to try again");
        assert!(notices.is_empty(), "{trouble:?}: the rule gets another try first: {notices:?}");

        // The server works again. After the pause the same rule moves the mail.
        end_trouble(&s);
        tokio::time::advance(Duration::from_secs(61)).await;
        let arrivals = s.sync().await.new_mail;
        assert_eq!(arrivals.len(), 1, "{trouble:?}: still queued for its rule");
        let (notices, report) = on_new_mail(&s.store, &pool, account, arrivals).await;
        assert_eq!((s.server.uids("Work").len(), report.moved.len()), (1, 1), "{trouble:?}");
        assert!(s.server.uids("INBOX").is_empty() && s.server.uids("Trash").is_empty(), "{trouble:?}");
        assert!(notices.is_empty(), "{trouble:?}: moved mail gets no notice");
        assert!(s.sync().await.new_mail.is_empty(), "{trouble:?}");
    }
}

/// The same for "Run rules on the Inbox now": up to 500 mails a batch went to Trash.
#[tokio::test]
async fn running_the_rules_by_hand_never_trashes_mail_whose_move_could_not_be_sent() {
    for trouble in TROUBLES {
        let s = work_then_trash();
        let first = s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
        let second = s.server.deliver("INBOX", "Budget", "boss@example.org", 2);
        s.sync().await;
        add_work_then_trash_rules(&s);
        let pool = s.pool();
        pool.fetch_body(s.first_inbox_message().id).await.unwrap();
        make_trouble(&s, trouble);
        let report = on_folder(&s.store, &pool, s.inbox().id).await.unwrap();
        assert_eq!(s.server.uids("INBOX"), [first, second], "{trouble:?}: the mail stays where it is");
        assert!(s.server.uids("Trash").is_empty(), "{trouble:?}: never to Trash");
        assert!(report.error.is_some() && report.acted == 0, "{trouble:?}: {report:?}");
        assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 2, "{trouble:?}: shown again");
    }
}

/// A connection that died a moment after its last use is replaced by a new login, and
/// the rule moves the mail at once: no later rule, no wait.
#[tokio::test]
async fn a_rule_move_on_a_connection_that_is_gone_works_on_a_new_login() {
    let s = work_then_trash();
    s.sync().await;
    add_work_then_trash_rules(&s);
    let (account, inbox, pool) = (s.account.id, s.inbox().id, s.pool());
    s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    let batch = pool.refresh_folders(account, &[inbox], &SyncOptions::default()).await.unwrap();
    s.server.drop_connections();
    let logins = s.server.connect_count();
    let (notices, report) = on_new_mail(&s.store, &pool, account, batch.new_mail).await;
    assert_eq!((s.server.uids("Work").len(), report.moved.len()), (1, 1));
    assert!(s.server.uids("INBOX").is_empty() && s.server.uids("Trash").is_empty());
    assert_eq!(s.server.connect_count(), logins + 1, "one new login");
    assert!(notices.is_empty() && report.error.is_none(), "{report:?}");
}

/// Review 22 Dec 2026 (C6): when a rule's move failed before anything was sent, the mail
/// stayed unread in the Inbox without a notice, and the rule never ran on it again. It
/// now stays queued: three tries in all, a minute or more apart, and then its notice.
#[tokio::test(start_paused = true)]
async fn mail_a_rule_could_not_move_gets_its_notice_after_the_last_try() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(folder_id(&s, "Work")));
    let (account, pool) = (s.account.id, s.pool());
    let uid = s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    s.server.fail_folder(Some("Work"));
    for round in 1..=3 {
        let arrivals = s.sync().await.new_mail;
        assert_eq!(arrivals.len(), 1, "round {round}: still queued");
        if round > 1 {
            // The look at the Inbox right after a failure does not use up a try.
            s.server.take_examined();
            let (notices, report) = on_new_mail(&s.store, &pool, account, arrivals.clone()).await;
            let resting = RulesReport { waiting: vec![arrivals[0].message], ..Default::default() };
            assert!(notices.is_empty() && report == resting, "round {round}: {report:?}");
            assert!(!s.server.take_examined().contains(&"Work".to_string()), "round {round}: it rests");
            tokio::time::advance(Duration::from_secs(61)).await;
        }
        let (notices, report) = on_new_mail(&s.store, &pool, account, arrivals).await;
        assert_eq!(report.failed.len(), 1, "round {round}");
        let told = if round < 3 { vec![] } else { vec![RuleTrouble::GaveUp(folder_id(&s, "Work"))] };
        assert_eq!(report.troubles, told, "round {round}: told once Rustle gives up");
        if round < 3 {
            assert!(notices.is_empty(), "round {round}: {notices:?}");
        } else {
            assert_eq!(notices.len(), 1, "after the last try the mail is news");
            assert_eq!(notices[0].subject, "Plan");
        }
    }
    assert!(s.sync().await.new_mail.is_empty(), "no fourth try");
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert!(s.server.uids("Work").is_empty());
}

/// A mail the user read while its rule waited needs no notice any more.
#[tokio::test(start_paused = true)]
async fn mail_read_while_its_rule_waited_gets_no_notice() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(folder_id(&s, "Work")));
    let (account, pool) = (s.account.id, s.pool());
    let uid = s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    s.server.fail_folder(Some("Work"));
    let mut seen = Vec::new();
    for round in 1..=3 {
        let mut report = s.sync().await;
        let mut arrivals = std::mem::take(&mut report.new_mail);
        arrivals.append(&mut report.read_arrivals);
        assert_eq!(arrivals.len(), 1, "round {round}: still queued");
        seen.extend(on_new_mail(&s.store, &pool, account, arrivals).await.0);
        s.server.set_flags("INBOX", uid, Flags { seen: true, ..Default::default() });
        tokio::time::advance(Duration::from_secs(61)).await;
    }
    assert!(seen.is_empty(), "{seen:?}");
    assert!(s.sync().await.read_arrivals.is_empty(), "acknowledged after the last try");
}

/// The server took the MOVE and said no (a full folder, say). Nothing moved, so the rule
/// may try again: the mail goes back in the queue it had left when the MOVE went out.
#[tokio::test(start_paused = true)]
async fn a_move_the_server_refused_is_tried_again_at_a_later_look() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(folder_id(&s, "Work")));
    let (account, pool) = (s.account.id, s.pool());
    s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    let arrivals = s.sync().await.new_mail;
    s.server.fail_actions(true);
    let (notices, report) = on_new_mail(&s.store, &pool, account, arrivals).await;
    assert!(notices.is_empty() && report.moved.is_empty(), "{report:?}");
    assert_eq!(report.retry.len(), 1);

    s.server.fail_actions(false);
    tokio::time::advance(Duration::from_secs(61)).await;
    let arrivals = s.sync().await.new_mail;
    assert_eq!(arrivals.len(), 1, "queued again");
    let (notices, report) = on_new_mail(&s.store, &pool, account, arrivals).await;
    assert_eq!((s.server.uids("Work").len(), report.moved.len()), (1, 1));
    assert!(notices.is_empty() && s.server.uids("INBOX").is_empty());
}

/// A COPY went out and its answer was lost: the copy may be there. The rule never sends
/// another one, not on a new login and not at a later look.
#[tokio::test(start_paused = true)]
async fn a_rule_copy_whose_answer_was_lost_is_never_sent_again() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.without_move(true);
    s.sync().await;
    rule(&s, RuleField::Subject, "Plan", RuleAction::Move(folder_id(&s, "Work")));
    let (account, inbox, pool) = (s.account.id, s.inbox().id, s.pool());
    let uid = s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    let batch = pool.refresh_folders(account, &[inbox], &SyncOptions::default()).await.unwrap();
    s.server.lose_answer_of_next_copy();
    let logins = s.server.connect_count();
    let (notices, report) = on_new_mail(&s.store, &pool, account, batch.new_mail).await;
    assert_eq!(s.server.uids("Work").len(), 1, "the copy arrived");
    assert_eq!(s.server.connect_count(), logins, "no second try on a new login");
    assert!(report.retry.is_empty() && report.failed.len() == 1, "{report:?}");
    assert!(report.troubles.is_empty(), "the mail may well have moved: {report:?}");
    assert!(notices.is_empty(), "it may have moved: the look at the folders shows where it is");

    tokio::time::advance(Duration::from_secs(61)).await;
    let arrivals = s.sync().await.new_mail;
    assert!(arrivals.is_empty(), "not queued again");
    assert_eq!((s.server.uids("Work").len(), s.server.uids("INBOX")), (1, vec![uid]));
}

/// The whole way through the engine. The inbox watch looks at the Inbox again and again,
/// and finds the mail still queued each time: that must not become a run of tries.
#[test]
fn the_inbox_watch_does_not_hammer_a_destination_that_refuses() {
    let s = work_then_trash();
    let handle = watching_engine(&s);
    handle.send(Command::SyncAccount(s.account.id));
    events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    add_work_then_trash_rules(&s);
    wait_until("the inbox is being watched", || s.server.idle_counts().1 == 1);
    s.server.fail_folder(Some("Work"));
    s.server.take_examined();
    let uid = s.server.deliver("INBOX", "Plan", "boss@example.org", 1);
    let waits = s.server.idle_counts().0;
    wait_until("the watch looked at the Inbox a few more times", || s.server.idle_counts().0 >= waits + 4);
    handle.send(Command::SyncAccount(s.account.id));
    let events = events_until(&handle, |e| matches!(e, Event::SyncFinished { .. }));
    assert!(new_mail_subjects(&events).is_empty(), "no notice while the rule still has tries: {events:?}");
    let asked = s.server.take_examined().iter().filter(|path| *path == "Work").count();
    assert_eq!(asked, 2, "one try by the rule and one look by the sync, then the mail rests");
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert!(s.server.uids("Trash").is_empty() && s.server.uids("Work").is_empty());
    handle.shutdown();
}

/// Review 23 Dec 2026 (ES-2): renaming a rule's folder while new mail came in counted as
/// "the folder is not available", and the mail went on to the next rule: to Trash.
#[tokio::test(start_paused = true)]
async fn renaming_a_rules_folder_does_not_send_its_mail_to_the_next_rule() {
    let s = work_then_trash();
    s.sync().await;
    add_work_then_trash_rules(&s);
    let (account, work, pool) = (s.account.id, folder_id(&s, "Work"), Arc::new(s.pool()));
    s.server.deliver("INBOX", "Contract", "boss@example.org", 200);
    let arrivals = s.sync().await.new_mail;
    s.server.slow_open(Some(Duration::from_millis(100)));
    let renaming = tokio::spawn({
        let pool = pool.clone();
        async move { pool.rename_folder(work, "Work 2027").await }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    let (_, report) = on_new_mail(&s.store, &pool, account, arrivals).await;
    renaming.await.unwrap().unwrap();
    assert!(s.server.uids("Trash").is_empty(), "never to Trash: {report:?}");
    assert_eq!(report.retry.len(), 1, "the rule tries again");

    s.server.slow_open(None);
    tokio::time::advance(Duration::from_secs(61)).await;
    let arrivals = s.sync().await.new_mail;
    on_new_mail(&s.store, &pool, account, arrivals).await;
    assert_eq!(s.server.uids("Work 2027").len(), 1, "moved to the folder under its new name");
}
