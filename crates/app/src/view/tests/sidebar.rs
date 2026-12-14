//! The folder list (see `view/sidebar.rs`): the "All inboxes" row.

use super::*;

fn list_title(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, _| v.folder_title())
}

/// Jeroen's design (Night refined): one row above the accounts with the Inbox of every account.
#[gpui::test]
fn all_inboxes_shows_the_mail_of_every_inbox(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    assert!(cx.debug_bounds("all-inboxes").is_some(), "two accounts: the row is there");
    assert_eq!(drawn(cx, &["all-inboxes-unread"]), ["all-inboxes-unread"], "unread mail of both inboxes");

    click(cx, "all-inboxes");
    view.read_with(cx, |v, _| {
        assert!(v.state.all_inboxes);
        assert_eq!(v.state.messages.len(), 4, "3 in Home's Inbox, 1 in Work");
        assert_eq!(v.state.all_inbox_counts(), (3, 4));
    });
    assert_eq!(list_title(&view, cx), "All inboxes");

    click(cx, "folder-INBOX");
    view.read_with(cx, |v, _| {
        assert!(!v.state.all_inboxes);
        assert_eq!(v.state.messages.len(), 3);
    });
    assert_eq!(list_title(&view, cx), "INBOX");
}

#[gpui::test]
fn one_account_has_no_all_inboxes_row(cx: &mut TestAppContext) {
    let store = Store::open_in_memory().unwrap();
    let acc = store.insert_account(&preset(Provider::Custom, "me@example.com", "Home")).unwrap();
    store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    let (_view, _rec, cx) = open_with(cx, store);
    assert!(cx.debug_bounds("sidebar").is_some());
    assert!(cx.debug_bounds("all-inboxes").is_none());
}
