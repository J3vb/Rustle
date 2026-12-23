//! N (next unread) in big lists: it reads further down only while an unread mail
//! of the view is not loaded yet, and then only as far as that mail.

use super::*;

use rustle_storage::{ListOrder, QuickFilter, SortBy};

const PAGE: u32 = MESSAGE_PAGE;

/// Mail `uid` of date `uid` (a higher one is newer), read unless `uid` is in `unread`.
fn mails(uids: impl Iterator<Item = u32>, unread: &[u32]) -> Vec<MessageHeaders> {
    uids.map(|uid| MessageHeaders {
        flags: Flags { seen: !unread.contains(&uid), ..Default::default() },
        ..headers(uid, i64::from(uid))
    })
    .collect()
}

/// One account, an Inbox with mail 1 to `count`.
fn inbox_of(count: u32, unread: &[u32]) -> (Store, AccountId, FolderId, FolderId) {
    let (store, account, inbox, sent) = store_with_mail();
    store.delete_uids(inbox, &[1, 2]).unwrap();
    store.upsert_messages(inbox, &mails(1..=count, unread)).unwrap();
    (store, account, inbox, sent)
}

/// The state with the cursor on row 5 and nothing read from the store yet.
fn at_row_five(mut s: MailState) -> MailState {
    s.select_message(5);
    s.list_reads.clear();
    s
}

fn open_uid(s: &MailState) -> u32 {
    s.selected().unwrap().uid
}

/// SPEED-1: an unread mail above the cursor made N read the whole folder first.
#[test]
fn an_unread_mail_above_the_cursor_is_found_without_reading_further() {
    let (store, ..) = inbox_of(PAGE * 6, &[PAGE * 6]);
    let mut s = at_row_five(MailState::new(store));
    assert_eq!(s.select_next_unread(), Some(0));
    assert_eq!(s.list_reads, Vec::<usize>::new());
    assert_eq!(s.loaded_len(), PAGE as usize);
}

/// SPEED-1: an old unread mail was reached by reading 1000, 2000, 4000...
#[test]
fn an_old_unread_mail_is_read_up_to_in_one_go() {
    // That mail has 2995 rows above it: the sixth page.
    let (store, ..) = inbox_of(PAGE * 10, &[PAGE * 4 + 5]);
    let mut s = at_row_five(MailState::new(store));
    assert!(s.select_next_unread().is_some());
    assert_eq!(open_uid(&s), PAGE * 4 + 5);
    assert_eq!(s.list_reads.len(), 1, "one read: {:?}", s.list_reads);
    assert_eq!(s.loaded_len(), PAGE as usize * 6, "up to the page that holds it, not the whole folder");
}

#[test]
fn further_down_comes_before_the_top_and_then_from_the_top_without_reading() {
    let top = PAGE * 4;
    let (store, ..) = inbox_of(top, &[top, 700, 3]);
    let mut s = at_row_five(MailState::new(store));
    for uid in [700, 3, top] {
        assert!(s.select_next_unread().is_some());
        assert_eq!(open_uid(&s), uid);
    }
    assert_eq!(s.list_reads.len(), 2, "one read down to each old mail, none to wrap: {:?}", s.list_reads);
}

#[test]
fn an_unread_mail_just_past_the_page_is_found() {
    for uid_from_top in [PAGE - 1, PAGE, PAGE + 1, PAGE * 2 - 1, PAGE * 2] {
        let count = PAGE * 3;
        let (store, ..) = inbox_of(count, &[count - uid_from_top]);
        let mut s = at_row_five(MailState::new(store));
        assert_eq!(s.select_next_unread(), Some(uid_from_top as usize));
        assert_eq!(open_uid(&s), count - uid_from_top);
        assert!(s.list_reads.len() <= 1, "{uid_from_top}: {:?}", s.list_reads);
    }
}

/// An unread mail the quick filter leaves out is not in this view.
#[test]
fn an_unread_mail_outside_the_quick_filter_is_not_looked_for() {
    let (store, _, inbox, _) = inbox_of(PAGE * 3, &[]);
    let other = MessageHeaders { subject: "other".into(), ..headers(PAGE * 3 + 1, 1) };
    store.upsert_messages(inbox, &[other]).unwrap();
    let mut s = MailState::new(store);
    s.set_quick_filter(QuickFilter { text: "s".into(), ..Default::default() });
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

#[test]
fn an_unread_mail_of_the_quick_filter_further_down_is_found() {
    let (store, ..) = inbox_of(PAGE * 5, &[PAGE * 2 + 1]);
    let mut s = MailState::new(store);
    s.set_quick_filter(QuickFilter { text: "s".into(), ..Default::default() });
    let mut s = at_row_five(s);
    assert!(s.select_next_unread().is_some());
    assert_eq!(open_uid(&s), PAGE * 2 + 1);
    assert_eq!(s.list_reads.len(), 1, "{:?}", s.list_reads);
    assert!(s.loaded_len() < PAGE as usize * 5);
}

/// Mail whose delete waits for an undo is not in the list, so it is not looked for.
#[test]
fn a_held_unread_mail_is_not_looked_for() {
    let (store, _, inbox, _) = inbox_of(PAGE * 3, &[3]);
    let held = store.list_messages(inbox, PAGE * 3, 0).unwrap().iter().find(|m| m.uid == 3).unwrap().id;
    let mut s = MailState::new(store);
    s.hold_back(&[held]);
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// A snoozed unread mail is not in the list either.
#[test]
fn a_snoozed_unread_mail_is_not_looked_for() {
    let (store, _, inbox, _) = inbox_of(PAGE * 3, &[3]);
    let snoozed = store.list_messages(inbox, PAGE * 3, 0).unwrap().iter().find(|m| m.uid == 3).unwrap().id;
    store.snooze(&[snoozed], i64::MAX).unwrap();
    let mut s = at_row_five(MailState::new(store));
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// Sorted on another column, "further down" is in that order.
#[test]
fn in_another_order_only_the_rows_up_to_the_unread_mail_are_read() {
    let (store, ..) = inbox_of(PAGE * 6, &[PAGE + 100]);
    let mut s = MailState::new(store);
    // Oldest first: mail `uid` is number `uid` from the top.
    s.set_list_order(ListOrder { by: SortBy::Date, ascending: true });
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), Some((PAGE + 99) as usize));
    assert_eq!(open_uid(&s), PAGE + 100);
    assert_eq!(s.list_reads.len(), 1, "{:?}", s.list_reads);
    assert_eq!(s.loaded_len(), PAGE as usize * 2);
}

/// Unread mail folded in a conversation: a row further down is opened at it, and one
/// whose newest mail is on the page needs no reading.
#[test]
fn unread_mail_folded_in_a_conversation_is_found() {
    let count = PAGE * 4;
    let (store, _, inbox, _) = inbox_of(count, &[]);
    let read = Flags { seen: true, ..Default::default() };
    // A conversation far down: its older mail is unread.
    let far = [
        talk(count + 1, 20, "Far", "<f1@x>", &[]),
        MessageHeaders { flags: read, ..talk(count + 2, 21, "Re: Far", "<f2@x>", &["<f1@x>"]) },
    ];
    // A conversation with its newest mail on top and an unread one older than all.
    let near = [
        talk(count + 3, 1, "Near", "<n1@x>", &[]),
        MessageHeaders { flags: read, ..talk(count + 4, i64::from(count) + 10, "Re: Near", "<n2@x>", &["<n1@x>"]) },
    ];
    store.upsert_messages(inbox, &far).unwrap();
    store.upsert_messages(inbox, &near).unwrap();
    let mut s = MailState::new(store);
    s.select_message(0);
    s.list_reads.clear();
    // The unread mail of the top conversation: loaded with it.
    assert!(s.select_next_unread().is_some());
    assert_eq!(open_uid(&s), count + 3);
    assert_eq!(s.list_reads, Vec::<usize>::new());
    assert!(s.select_next_unread().is_some());
    assert_eq!(open_uid(&s), count + 1);
    assert_eq!(s.list_reads.len(), 1, "one read down to the far one: {:?}", s.list_reads);
}

/// Every Inbox together: further down means further down the mixed list.
#[test]
fn all_inboxes_reads_only_as_far_as_the_unread_mail() {
    let (store, ..) = inbox_of(PAGE * 3, &[]);
    let other = store.insert_account(&preset(Provider::Telenet, "you@telenet.be", "You")).unwrap();
    let other_inbox = store.upsert_folder(other, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    // Dates between those of the first Inbox; one unread, about 1800 rows down.
    store.upsert_messages(other_inbox, &mails(1..=PAGE * 3, &[PAGE + 100])).unwrap();
    let mut s = MailState::new(store);
    s.select_all_inboxes();
    let mut s = at_row_five(s);
    assert!(s.select_next_unread().is_some());
    assert_eq!(s.selected().unwrap().folder_id, other_inbox);
    assert_eq!(open_uid(&s), PAGE + 100);
    assert_eq!(s.list_reads.len(), 1, "{:?}", s.list_reads);
    assert!(s.loaded_len() < PAGE as usize * 6);
    // And with that one read, nothing is left: N reads nothing.
    s.list_reads.clear();
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// SPEED-2: N in search results with nothing unread read the matches again and again.
#[test]
fn a_search_with_nothing_unread_is_not_read_further() {
    let (store, ..) = inbox_of(PAGE * 3, &[]);
    let mut s = MailState::new(store);
    s.set_search("s");
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// `is:read` results hold no unread mail, whatever the store has.
#[test]
fn a_search_for_read_mail_is_not_read_further() {
    let (store, ..) = inbox_of(PAGE * 3, &[3]);
    let mut s = MailState::new(store);
    s.set_search("s is:read");
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// An unread mail that the search words do not match is not in the results.
#[test]
fn a_search_does_not_look_for_unread_mail_it_does_not_match() {
    let (store, _, inbox, _) = inbox_of(PAGE * 3, &[]);
    store.upsert_messages(inbox, &[MessageHeaders { subject: "other".into(), ..headers(PAGE * 3 + 1, 1) }]).unwrap();
    let mut s = MailState::new(store);
    s.set_search("subject:s");
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

#[test]
fn an_unread_search_result_further_down_is_read_up_to_in_one_go() {
    let top = PAGE * 6;
    let (store, ..) = inbox_of(top, &[top, PAGE * 2]);
    let mut s = MailState::new(store);
    s.set_search("s");
    let mut s = at_row_five(s);
    assert!(s.select_next_unread().is_some());
    assert_eq!(open_uid(&s), PAGE * 2);
    assert_eq!(s.list_reads.len(), 1, "{:?}", s.list_reads);
    assert!(s.loaded_len() < top as usize);
    s.list_reads.clear();
    assert_eq!(s.select_next_unread(), Some(0), "then from the top");
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// Search shows one copy of a mail. An unread copy of a mail that is listed as read
/// is not a result of its own.
#[test]
fn an_unread_copy_of_a_listed_result_is_not_looked_for() {
    let count = PAGE * 3;
    let (store, account, inbox, _) = inbox_of(count, &[]);
    let all = store.upsert_folder(account, "All", Some("/"), Some(FolderRole::All)).unwrap();
    let copy = |seen| MessageHeaders {
        flags: Flags { seen, ..Default::default() },
        ..talk(count + 1, i64::from(count) + 1, "s copy", "<copy@x>", &[])
    };
    store.upsert_messages(inbox, &[copy(true)]).unwrap();
    store.upsert_messages(all, &[copy(false)]).unwrap();
    let mut s = MailState::new(store);
    s.set_search("s");
    let mut s = at_row_five(s);
    assert_eq!(s.select_next_unread(), None);
    assert_eq!(s.list_reads, Vec::<usize>::new());
}

/// SPEED-1, the notice: in another order, opening a mail of a notice read the whole folder.
#[test]
fn a_notice_mail_far_down_a_sorted_list_reads_only_up_to_it() {
    let count = PAGE * 16;
    let (store, _, inbox, _) = inbox_of(count, &[]);
    let wanted = store.list_messages(inbox, count, 0).unwrap().iter().find(|m| m.uid == PAGE * 12).unwrap().id;
    let mut s = MailState::new(store);
    s.set_list_order(ListOrder { by: SortBy::Date, ascending: true });
    assert!(s.show_message(inbox, wanted));
    assert_eq!(s.selected().unwrap().id, wanted);
    assert_eq!(s.loaded_len(), PAGE as usize * 13);
}
