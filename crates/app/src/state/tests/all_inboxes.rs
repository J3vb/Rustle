//! Tests for "All inboxes" and for notices that open mail in it.

use super::*;

/// Jeroen's design (Night refined): one "All inboxes" row with the Inbox of every account.
#[test]
fn all_inboxes_shows_every_inbox_together() {
    let (store, acc, inbox, sent) = store_with_mail();
    let mut s = MailState::new(store.clone());
    assert!(!s.has_all_inboxes(), "one account: its Inbox is enough");
    s.select_all_inboxes();
    assert!(!s.all_inboxes);

    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let other_sent = store.upsert_folder(other, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store.upsert_messages(other_inbox, &[headers(1, 15), headers(2, 25)]).unwrap();
    store.upsert_messages(other_sent, &[headers(3, 99)]).unwrap();
    store.upsert_messages(sent, &[headers(4, 98)]).unwrap();
    s.reload();
    assert!(s.has_all_inboxes());
    assert_eq!(s.all_inbox_counts(), (4, 4));

    s.select_all_inboxes();
    assert!(s.all_inboxes);
    let dates: Vec<i64> = s.messages.iter().map(|m| m.date).collect();
    assert_eq!(dates, vec![25, 20, 15, 10], "newest first, no Sent mail");
    assert_eq!(s.account_name_of(s.messages[0].folder_id).as_deref(), Some("You"));
    assert_eq!(s.footer(), ListFooter::None);
    assert!(!s.can_mark_all_read(), "not one folder");

    // New mail in any inbox shows up after a reload.
    store.upsert_messages(other_inbox, &[headers(5, 30)]).unwrap();
    s.reload();
    assert_eq!(s.messages[0].date, 30);

    // A search and back: still all inboxes.
    s.set_search("s1");
    s.set_search("");
    assert!(s.all_inboxes);
    assert_eq!(s.messages.len(), 5);

    // A folder click leaves it.
    s.select_folder(inbox);
    assert!(!s.all_inboxes);
    assert_eq!(s.messages.len(), 2);
    s.select_all_inboxes();
    s.select_folder(inbox);
    assert_eq!(s.messages.len(), 2, "also when that folder was open before");

    // New mail from All inboxes, nothing open: the account on top, not the folder from before.
    s.select_folder(other_sent);
    assert_eq!(s.sender_account(None), Some(other));
    s.select_all_inboxes();
    assert_eq!(s.sender_account(None), Some(s.accounts[0].account.id));
    s.select_folder(inbox);

    // A notice for Inbox mail opens it right here.
    s.select_all_inboxes();
    let newest = s.messages[2].clone();
    assert!(s.show_message(newest.folder_id, newest.id));
    assert!(s.all_inboxes);
    assert_eq!(s.selected().map(|m| m.id), Some(newest.id));

    // Archive, Spam and Move work on mail of one account: a mix of both is refused, nothing moves.
    store.upsert_folder(acc, "Spam", Some("/"), Some(FolderRole::Junk)).unwrap();
    store.upsert_folder(other, "Spam", Some("/"), Some(FolderRole::Junk)).unwrap();
    s.reload();
    s.select_all_inboxes();
    s.select_message(1);
    s.select_range_to(2);
    let folders: HashSet<FolderId> = s.messages[1..3].iter().map(|m| m.folder_id).collect();
    assert_eq!(folders.len(), 2, "one of each account");
    assert_eq!(s.spam_action(), None, "no Spam button for a mix");
    assert!(s.move_targets().is_empty(), "no Move menu for a mix");
    assert!(s.toggle_spam().is_empty());
    assert!(matches!(&s.status, Status::Error(e) if e.contains("same account")), "Spam says why");
    s.status = Status::Idle;
    assert!(s.move_selected(sent).is_empty());
    assert!(matches!(&s.status, Status::Error(e) if e.contains("same account")));
    assert_eq!(s.messages.len(), 5, "nothing left the list");
    s.select_folder(inbox);

    // Alt+Up from the first folder reaches the row, Alt+Down leaves it.
    s.move_folder(-1);
    assert!(s.all_inboxes);
    assert!(!s.move_folder(-1), "nothing above it");
    assert!(s.all_inboxes);
    s.move_folder(1);
    assert!(!s.all_inboxes);
    // Both accounts closed: the row is still reachable, and Alt+Down has nowhere to go.
    let ids: Vec<AccountId> = s.accounts.iter().map(|t| t.account.id).collect();
    ids.iter().for_each(|id| s.toggle_account(*id));
    s.move_folder(1);
    assert!(!s.all_inboxes, "down from a hidden folder does not go up");
    s.move_folder(-1);
    assert!(s.all_inboxes, "up from a hidden folder");
    s.move_folder(1);
    assert!(s.all_inboxes);
    ids.iter().for_each(|id| s.toggle_account(*id));
    s.select_folder(inbox);

    // The open mail stays open when the folder from before is gone.
    s.select_folder(sent);
    s.select_all_inboxes();
    s.select_message(1);
    let open = s.selected().map(|m| m.id);
    store.remove_folder(sent).unwrap();
    s.reload();
    assert!(s.all_inboxes);
    assert_eq!(s.selected().map(|m| m.id), open);

    // Down to one account again: the row goes, the list is that account's Inbox,
    // also when another folder was open before.
    s.select_folder(other_sent);
    s.select_all_inboxes();
    store.delete_account(other).unwrap();
    s.reload();
    assert!(!s.all_inboxes);
    assert_eq!(s.selected_folder, Some(inbox));
    assert_eq!(s.messages.len(), 2);
}

/// The first account's Inbox goes away: All inboxes closes on the Inbox that is left.
#[test]
fn all_inboxes_closes_on_the_inbox_that_is_left() {
    let (store, _, inbox, _) = store_with_mail();
    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let mut s = MailState::new(store.clone());
    s.select_all_inboxes();
    s.select_message(0);
    s.select_range_to(1);
    store.remove_folder(inbox).unwrap();
    // A flag change re-reads the folders only: that is enough to see the row is gone.
    let first = s.messages[0].id;
    s.apply_event(&Event::FlagsUpdated { message: first, flags: Flags::default() });
    assert!(!s.all_inboxes);
    assert_eq!(s.selected_folder, Some(other_inbox));
    assert_eq!(s.selection_len(), 0, "marks of the old list are gone");
}

/// Three accounts, one Inbox goes: a flag refresh takes its mail off All inboxes.
#[test]
fn all_inboxes_drops_the_mail_of_an_inbox_that_went() {
    let (store, _, _, _) = store_with_mail();
    let mut more = Vec::new();
    for email in ["b@telenet.be", "c@telenet.be"] {
        let acc = store.insert_account(&preset(Provider::Telenet, email, email)).unwrap();
        let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
        store.upsert_messages(inbox, &[headers(1, 50)]).unwrap();
        more.push(inbox);
    }
    let mut s = MailState::new(store.clone());
    s.select_all_inboxes();
    assert_eq!(s.messages.len(), 4);
    store.remove_folder(more[1]).unwrap();
    let first = s.messages[0].id;
    s.apply_event(&Event::FlagsUpdated { message: first, flags: Flags::default() });
    assert!(s.all_inboxes);
    assert_eq!(s.messages.len(), 3, "C's mail went");
    assert!(s.messages.iter().all(|m| m.folder_id != more[1]));
    // A new Inbox shows up the same way.
    // A known account gets a second Inbox (accounts themselves come with a full reload).
    let e_inbox = store.upsert_folder(s.accounts[1].account.id, "Second", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_messages(e_inbox, &[headers(9, 70)]).unwrap();
    s.apply_event(&Event::FlagsUpdated { message: first, flags: Flags::default() });
    assert_eq!(s.messages[0].folder_id, e_inbox);
}

/// A notice for Inbox mail too far down in All inboxes: it opens in its own Inbox.
#[test]
fn a_notice_too_far_down_in_all_inboxes_opens_in_its_own_inbox() {
    let (store, _, inbox, _) = store_with_mail();
    let busy: Vec<MessageHeaders> =
        (100..100 + MESSAGE_PAGE * 12).map(|uid| headers(uid, 1_000_000 + uid as i64)).collect();
    store.upsert_messages(inbox, &busy).unwrap();
    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    let quiet = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let old: Vec<MessageHeaders> = (1..=MESSAGE_PAGE * 2).map(|uid| headers(uid, uid as i64 + 100)).collect();
    store.upsert_messages(quiet, &old).unwrap();
    let wanted = store.list_messages(quiet, 1, MESSAGE_PAGE + MESSAGE_PAGE / 2).unwrap().remove(0);
    let mut s = MailState::new(store);
    s.select_all_inboxes();
    assert!(s.show_message(quiet, wanted.id));
    assert!(!s.all_inboxes);
    assert_eq!(s.selected_folder, Some(quiet));
    assert_eq!(s.selected().map(|m| m.id), Some(wanted.id));
}

/// Alt+Up/Down from a folder in a closed account, without the All inboxes row.
#[test]
fn folder_keys_from_a_hidden_folder_with_one_account() {
    let (store, acc, _, sent) = store_with_mail();
    let mut s = MailState::new(store);
    s.select_folder(sent);
    s.toggle_account(acc);
    assert!(!s.move_folder(-1), "nothing on screen to go to");
    assert!(!s.move_folder(1));
    assert_eq!(s.selected_folder, Some(sent));
    s.toggle_account(acc);
    assert!(s.move_folder(-1));
    assert_ne!(s.selected_folder, Some(sent));
}

/// Search results keep the store's order (date, then row) when a row leaves the list.
#[test]
fn search_results_keep_their_order_when_a_row_leaves() {
    let (store, _, inbox, sent) = store_with_mail();
    // Same date in two folders; the higher uid gets the lower row id.
    store.upsert_messages(sent, &[headers(9, 50)]).unwrap();
    store.upsert_messages(inbox, &[headers(3, 50), headers(4, 60)]).unwrap();
    let mut s = MailState::new(store.clone());
    s.set_search("s");
    let wanted: Vec<MessageId> = store.search("s", 50).unwrap().iter().map(|m| m.id).collect();
    let shown: Vec<MessageId> = s.messages.iter().map(|m| m.id).collect();
    assert_eq!(shown, wanted);
    s.select_message(0);
    s.take_out(&[wanted[0]]);
    // What opening or closing a conversation does too.
    s.rearrange(None);
    let after: Vec<MessageId> = s.messages.iter().map(|m| m.id).collect();
    assert_eq!(after, wanted[1..]);
}

/// A notice for mail that a sync moved since: it opens where the mail is now.
#[test]
fn a_notice_follows_mail_that_moved() {
    let (store, _, inbox, sent) = store_with_mail();
    store.upsert_messages(sent, &[headers(7, 5)]).unwrap();
    let other = store.insert_account(&preset(Provider::Custom, "work@example.org", "Work")).unwrap();
    store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let mut s = MailState::new(store.clone());
    s.select_all_inboxes();
    let gone = s.messages[0].clone();
    store.delete_uids(inbox, &[gone.uid]).unwrap();
    s.reload();
    assert!(!s.show_message(inbox, gone.id));
    assert!(s.all_inboxes);
    assert_eq!(s.status, Status::Ok("That mail was moved or deleted".into()));

    let moved = store.list_messages(sent, 1, 0).unwrap().remove(0);
    assert!(s.show_message(inbox, moved.id), "the notice still names the Inbox");
    assert_eq!(s.selected_folder, Some(sent));
    assert_eq!(s.selected().map(|m| m.id), Some(moved.id));
    // Deleted elsewhere and now in Trash: not opened there, the status says why.
    let trash = store.upsert_folder(s.accounts[0].account.id, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store.upsert_messages(trash, &[headers(8, 6)]).unwrap();
    s.reload();
    let binned = store.list_messages(trash, 1, 0).unwrap().remove(0);
    assert!(!s.show_message(inbox, binned.id));
    assert_eq!(s.selected_folder, Some(sent));
    assert_eq!(s.status, Status::Ok("That mail was moved or deleted".into()));
    // A move on the server: the row is deleted and the mail is new elsewhere. The notice's
    // folder opens, as before, and the status says why nothing is selected.
    assert!(!s.show_message(inbox, MessageId(99_999)));
    assert_eq!(s.selected_folder, Some(inbox));
    assert_eq!(s.status, Status::Ok("That mail was moved or deleted".into()));
}

/// Two accounts with the same sender name: All inboxes tells them apart by the mail
/// provider, and by the start of the address when that is the same too. The
/// screenshot showed whole addresses cut off ("someone.long.na…").
#[test]
fn accounts_with_the_same_name_are_told_apart_by_a_short_name() {
    let (store, _, inbox, _) = store_with_mail();
    let other = store.insert_account(&preset(Provider::Telenet, "work@telenet.be", "Me")).unwrap();
    let work = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let gmail = store.insert_account(&preset(Provider::Gmail, "someone.long.name@gmail.com", "Me")).unwrap();
    let google = store.upsert_folder(gmail, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let s = MailState::new(store);
    assert_eq!(s.account_name_of(inbox).as_deref(), Some("me"), "two Telenet accounts");
    assert_eq!(s.account_name_of(work).as_deref(), Some("work"));
    assert_eq!(s.account_name_of(google).as_deref(), Some("Gmail"));
}

/// Review: two short names that still meet (same name, same provider, same start of
/// the address) told nothing apart. Those rows say the whole address.
#[test]
fn short_names_that_still_meet_fall_back_to_the_address() {
    let (store, _, inbox, _) = store_with_mail();
    let com = store.insert_account(&preset(Provider::Custom, "me@outlook.com", "Me")).unwrap();
    let be = store.insert_account(&preset(Provider::Custom, "me@outlook.be", "Me")).unwrap();
    let work = store.insert_account(&preset(Provider::Telenet, "work@example.org", "work")).unwrap();
    let folders: Vec<_> = [com, be, work]
        .into_iter()
        .map(|acc| store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap())
        .collect();
    let s = MailState::new(store);
    assert_eq!(s.account_name_of(folders[0]).as_deref(), Some("me@outlook.com"));
    assert_eq!(s.account_name_of(folders[1]).as_deref(), Some("me@outlook.be"));
    assert_eq!(s.account_name_of(inbox).as_deref(), Some("Telenet"), "its provider is its own");
    assert_eq!(s.account_name_of(folders[2]).as_deref(), Some("work"), "a unique name stays");
}

#[test]
fn the_provider_is_the_word_before_the_top_domain() {
    assert_eq!(super::super::all_inboxes::provider_word("a@gmail.com"), "Gmail");
    assert_eq!(super::super::all_inboxes::provider_word("b@mail.telenet.be"), "Telenet");
    assert_eq!(super::super::all_inboxes::provider_word("c@localhost"), "Localhost");
    assert_eq!(super::super::all_inboxes::provider_word("no-domain"), "");
    assert_eq!(super::super::all_inboxes::provider_word("d@é.be"), "É");
    assert_eq!(super::super::all_inboxes::provider_word("e@yahoo.co.uk"), "Yahoo", "review: not \"Co\"");
    assert_eq!(super::super::all_inboxes::provider_word("f@bigpond.com.au"), "Bigpond");
    assert_eq!(super::super::all_inboxes::provider_word("g@co.uk"), "Co");
}

/// Own replies in All inboxes: every account's answers show in its own conversations,
/// and the mail of the other Inbox still counts as mail of the list.
#[test]
fn all_inboxes_shows_the_answers_of_every_account() {
    let (store, inbox, sent) = store_with_conversation();
    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let other_sent = store.upsert_folder(other, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    store.upsert_messages(other_inbox, &[talk(1, 35, "Trip", "<t@y>", &[])]).unwrap();
    store.upsert_messages(other_sent, &[talk(1, 45, "Re: Trip", "<u@me>", &["<t@y>"])]).unwrap();
    store.upsert_messages(sent, &[talk(9, 60, "Re: Plan", "<me@x>", &["<a@x>", "<b@x>"])]).unwrap();
    let mut s = MailState::new(store);
    s.reload();
    s.select_all_inboxes();
    assert_eq!(subjects(&s), [("Re: Plan", 50), ("Trip", 35), ("s2", 20), ("s1", 10)]);
    assert_eq!(s.loaded_len(), 6, "both Inboxes count, sent answers don't");
    assert!(
        matches!(s.thread_row(1), ThreadRow::Lead { count: 2, .. }),
        "the other account's answer is in its conversation"
    );

    s.set_thread_open(1, true);
    assert_eq!(s.messages[2].subject, "Re: Trip");
    assert!(s.lives_elsewhere(&s.messages[2]) && !s.lives_elsewhere(&s.messages[1]));
    assert!(s.loaded().any(|m| m.folder_id == inbox) && s.loaded().any(|m| m.folder_id == other_sent));
}
