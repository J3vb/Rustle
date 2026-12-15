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

/// Review finding: Alt+Up/Down ended the search but left the words in the box.
#[gpui::test]
fn a_folder_key_empties_the_search_box(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_with(cx, store_with_folder_tree());
    view.update_in(cx, |v, window, cx| {
        v.search.update(cx, |input, cx| input.set_text("Subject", cx));
        v.state.set_search("Subject");
        v.next_folder(&NextFolder, window, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, cx| {
        assert!(v.search.read(cx).text().is_empty());
        assert!(v.state.search.is_none());
    });
}

/// All inboxes is no folder: after a restart it opens again, not the folder from before it.
#[gpui::test]
fn all_inboxes_opens_again_after_a_restart(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (_view, _rec, cx) = open_with_layout(cx, store_with_folder_tree(), LayoutFile(Some(file.clone())));
    click(cx, "folder-Sent");
    click(cx, "all-inboxes");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert!(Layout::load(&file).all_inboxes);

    let (link, _rec) = EngineLink::recording();
    let again = cx.update(|_, cx| {
        cx.new(|cx| {
            let mut v =
                MailView::new(store_with_folder_tree(), link, LogBuffer::new(50), LayoutFile(Some(file.clone())), cx);
            v.open_last_folder();
            v
        })
    });
    again.read_with(cx, |v, _| assert!(v.state.all_inboxes));
}

/// A notice whose mail is gone opens nothing: the list starts at its top, not where it was.
#[gpui::test]
fn a_notice_for_gone_mail_starts_the_list_at_the_top(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let account = store.list_accounts().unwrap()[0].id;
    cx.update(crate::notify::identify);
    let (view, rec, cx) = open_with(cx, store.clone());
    let mail = deliver_new(&store, 31, "Bart", "Quote");
    rec.events.try_send(Event::NewMail { account, mail: vec![mail.clone()] }).unwrap();
    cx.run_until_parked();
    let tag = cx.shown_system_notifications()[0].tag.to_string();
    store.delete_uids(mail.folder, &[31]).unwrap();
    view.update(cx, |v, _| v.list_scroll.0.borrow_mut().deferred_scroll_to_item = None);
    let scroll = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.open_from_notice(&tag, None, window, cx);
            // Read before the next frame uses it up.
            v.list_scroll.0.borrow().deferred_scroll_to_item.map(|d| d.item_index)
        })
    });
    assert_eq!(scroll, Some(0));
    view.read_with(cx, |v, _| assert_eq!(v.state.status, Status::Ok("That mail was moved or deleted".into())));
}
