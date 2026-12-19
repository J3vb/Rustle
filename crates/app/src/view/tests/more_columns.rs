//! The mark columns of the mail list (flag, paperclip, read dot, Junk), Correspondents,
//! "Restore default columns", and text that stays on one line (see `view/message_row.rs`,
//! `view/columns_row.rs` and `view/subject_line.rs`).

use super::*;
use crate::columns::ListColumns;
use rustle_engine::FlagChange;

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn"))
}

fn every_column() -> ListColumns {
    ListColumns {
        flag: true,
        files: true,
        from: true,
        to: true,
        who: true,
        read: true,
        junk: true,
        size: true,
        date: true,
        ..ListColumns::default()
    }
}

/// A big window with a list 900 wide and these columns.
fn open_wide_with(
    cx: &mut TestAppContext,
    store: Store,
    columns: ListColumns,
) -> (Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (view, rec, cx) = open_with(cx, store);
    cx.simulate_resize(gpui::size(px(1900.), px(700.)));
    view.update(cx, |v, cx| {
        v.layout.list_w = 900.;
        v.layout.columns = columns;
        cx.notify();
    });
    cx.run_until_parked();
    rec.take();
    (view, rec, cx)
}

fn flag_commands(rec: &crate::link::Recorder) -> Vec<Command> {
    rec.take().into_iter().filter(|c| matches!(c, Command::SetFlags { .. } | Command::SetFlagsMany { .. })).collect()
}

/// Jeroen: "need to add more columns like these so you can sort on them" (the list of
/// Thunderbird: star, attachment, subject, read dot, correspondents, junk, date).
#[gpui::test]
fn every_column_has_a_name_above_it_in_the_same_place(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let (_view, _rec, cx) = open_wide_with(cx, store, every_column());
    let pairs = [
        ("column-flag", "flag-0"),
        ("column-from", "from-0"),
        ("column-to", "to-0"),
        ("column-who", "who-0"),
        ("column-subject", "subject-0"),
        ("column-read", "read-0"),
        ("column-junk", "junk-0"),
        ("column-size", "size-0"),
        ("column-date", "date-0"),
    ];
    let mut end = 0.;
    for (name, cell) in pairs {
        let (name_at, cell_at) = (bounds(cx, name), bounds(cx, cell));
        assert_eq!(name_at.left(), cell_at.left(), "{name} starts where its column starts");
        assert_eq!(name_at.size.width, cell_at.size.width, "{name} is as wide as its column");
        assert!(f32::from(name_at.left()) >= end, "{name} comes after the column before it");
        end = f32::from(name_at.right());
    }
    // The paperclip has a name too; this mail has no files, so its place is empty.
    assert!(cx.debug_bounds("column-files").is_some());
    assert!(cx.debug_bounds("files-0").is_none());
}

#[gpui::test]
fn the_menu_offers_every_column_and_brings_back_the_default(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("layout.json");
    let (view, _rec, cx) = open_with_layout(cx, store_with_mail(), LayoutFile(Some(file.clone())));
    click(cx, "choose-columns");
    let lines = [
        "menu-column-flag",
        "menu-column-files",
        "menu-column-from",
        "menu-column-to",
        "menu-column-who",
        "menu-column-read",
        "menu-column-junk",
        "menu-column-size",
        "menu-column-date",
        "menu-columns-default",
    ];
    assert_eq!(drawn(cx, &lines), lines);
    assert!(cx.debug_bounds("menu-column-subject").is_none(), "the subject is always shown");

    click(cx, "menu-column-flag");
    for line in ["menu-column-read", "menu-column-who", "menu-column-date"] {
        click(cx, "choose-columns");
        click(cx, line);
    }
    view.update(cx, |v, cx| {
        v.layout.columns.set_width(Column::From, 200.);
        cx.notify();
    });
    let chosen = view.read_with(cx, |v, _| v.layout.columns.clone());
    assert!(chosen.flag && chosen.read && chosen.who && !chosen.date);

    click(cx, "choose-columns");
    let marks = ["menu-column-flag-on", "menu-column-read-on", "menu-column-who-on", "menu-column-date-on"];
    assert_eq!(drawn(cx, &marks), ["menu-column-flag-on", "menu-column-read-on", "menu-column-who-on"]);
    click(cx, "menu-columns-default");
    assert!(cx.debug_bounds("context-menu").is_none());
    assert_eq!(view.read_with(cx, |v, _| v.layout.columns.clone()), ListColumns::default());
    assert_eq!(drawn(cx, &["flag-0", "from-0", "who-0", "read-0", "date-0"]), ["from-0", "date-0"]);

    // The default is what is remembered.
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(Layout::load(&file).columns, ListColumns::default());
}

#[gpui::test]
fn a_click_on_the_flag_flags_that_row_and_leaves_the_selection(cx: &mut TestAppContext) {
    let columns = ListColumns { flag: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store_with_mail(), columns);
    click(cx, "message-0");
    rec.take();
    let (open, third) = view.read_with(cx, |v, _| (v.state.selected().unwrap().id, v.state.messages[2].id));

    click(cx, "flag-2");
    let flag = |flagged| FlagChange { flagged: Some(flagged), ..Default::default() };
    assert_eq!(flag_commands(&rec), vec![Command::SetFlags { message: third, change: flag(true) }]);
    view.read_with(cx, |v, _| {
        assert!(v.state.messages[2].flags.flagged);
        assert_eq!(v.state.selected().unwrap().id, open, "the open mail stays open");
        assert_eq!(v.state.selection(), vec![open]);
    });

    click(cx, "flag-2");
    assert_eq!(flag_commands(&rec), vec![Command::SetFlags { message: third, change: flag(false) }]);
    view.read_with(cx, |v, _| assert!(!v.state.messages[2].flags.flagged));
}

#[gpui::test]
fn a_click_on_the_dot_marks_read_or_unread(cx: &mut TestAppContext) {
    let columns = ListColumns { read: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store_with_mail(), columns);
    let unread =
        |v: &MailView| v.state.accounts[0].folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().unread;
    // The newest mail (uid 30) is read, the one under it is not.
    let (first, second, before) =
        view.read_with(cx, |v, _| (v.state.messages[0].id, v.state.messages[1].id, unread(v)));
    view.read_with(cx, |v, _| assert!(v.state.messages[0].flags.seen && !v.state.messages[1].flags.seen));

    click(cx, "read-0");
    let seen = |seen| FlagChange { seen: Some(seen), ..Default::default() };
    assert_eq!(flag_commands(&rec), vec![Command::SetFlags { message: first, change: seen(false) }]);
    click(cx, "read-1");
    assert_eq!(flag_commands(&rec), vec![Command::SetFlags { message: second, change: seen(true) }]);
    view.read_with(cx, |v, _| {
        assert!(!v.state.messages[0].flags.seen && v.state.messages[1].flags.seen);
        assert_eq!(unread(v), before, "one more and one less unread in the folder");
        assert_eq!(v.state.selected_message, None, "no mail was opened by it");
    });
    assert!(rec.take().is_empty(), "nothing else was asked of the engine");
}

#[gpui::test]
fn a_click_on_the_junk_mark_moves_the_row_to_junk_and_back(cx: &mut TestAppContext) {
    let (store, inbox, _, junk) = store_with_archive_and_junk();
    let columns = ListColumns { junk: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store, columns);
    click(cx, "message-0");
    rec.take();
    let (open, second) = view.read_with(cx, |v, _| (v.state.selected().unwrap().id, v.state.messages[1].id));

    click(cx, "junk-1");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![second], to: junk }]);
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages.len(), 29);
        assert_eq!(v.state.selected().unwrap().id, open, "the open mail stays open");
    });

    // The open mail itself: the one that takes its place is opened.
    click(cx, "junk-0");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![open], to: junk }]);
    view.read_with(cx, |v, _| {
        let now = v.state.selected().unwrap().id;
        assert!(now != open && matches!(&v.state.body, BodyView::Loading(id) | BodyView::Ready(id, _) if *id == now));
    });

    // In Junk the mark brings a mail back to the Inbox.
    view.update(cx, |v, cx| {
        v.state.select_folder(junk);
        cx.notify();
    });
    cx.run_until_parked();
    rec.take();
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    click(cx, "junk-0");
    assert_eq!(moves_and_deletes(&rec), vec![Command::Move { messages: vec![id], to: inbox }]);
}

#[gpui::test]
fn without_a_junk_folder_the_junk_column_is_empty(cx: &mut TestAppContext) {
    let columns = ListColumns { junk: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store_with_mail(), columns);
    assert!(cx.debug_bounds("column-junk").is_some());
    assert!(cx.debug_bounds("junk-0").is_none());
    assert!(view.update(cx, |v, _| v.state.toggle_spam_at(0)).is_empty());
    assert!(rec.take().is_empty());
}

/// A closed conversation is one row: its marks speak for, and change, all its mail.
#[gpui::test]
fn the_marks_of_a_closed_conversation_are_for_all_its_mail(cx: &mut TestAppContext) {
    let columns = ListColumns { flag: true, read: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store_with_conversation(), columns);
    let ids = view.read_with(cx, |v, _| v.state.drag_ids(0));
    assert_eq!(ids.len(), 3);

    click(cx, "flag-0");
    let change = FlagChange { flagged: Some(true), ..Default::default() };
    assert_eq!(flag_commands(&rec), vec![Command::SetFlagsMany { messages: ids.clone(), change }]);
    assert!(matches!(view.read_with(cx, |v, _| v.state.thread_row(0)), ThreadRow::Lead { flagged: true, .. }));

    // One of the three is unread: the dot marks all read, the next click all unread.
    click(cx, "read-0");
    let change = FlagChange { seen: Some(true), ..Default::default() };
    assert_eq!(flag_commands(&rec), vec![Command::SetFlagsMany { messages: ids.clone(), change }]);
    click(cx, "read-0");
    let change = FlagChange { seen: Some(false), ..Default::default() };
    assert_eq!(flag_commands(&rec), vec![Command::SetFlagsMany { messages: ids, change }]);
    assert!(matches!(view.read_with(cx, |v, _| v.state.thread_row(0)), ThreadRow::Lead { unread: 3, open: false, .. }));
}

/// Review: the row of a closed conversation shows a flag when any of its mail has one,
/// so a click on that flag takes it off. It used to flag the rest first.
#[gpui::test]
fn a_click_on_a_shown_flag_takes_it_off_the_whole_conversation(cx: &mut TestAppContext) {
    let columns = ListColumns { flag: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store_with_conversation(), columns);
    let ids = view.read_with(cx, |v, _| v.state.drag_ids(0));
    // Flag one older mail of the three, then close the conversation again.
    click(cx, "thread-arrow-0");
    click(cx, "flag-2");
    click(cx, "thread-arrow-0");
    rec.take();
    assert!(matches!(
        view.read_with(cx, |v, _| v.state.thread_row(0)),
        ThreadRow::Lead { flagged: true, open: false, .. }
    ));

    click(cx, "flag-0");
    let change = FlagChange { flagged: Some(false), ..Default::default() };
    assert_eq!(flag_commands(&rec), vec![Command::SetFlagsMany { messages: ids, change }]);
    assert!(matches!(view.read_with(cx, |v, _| v.state.thread_row(0)), ThreadRow::Lead { flagged: false, .. }));
}

/// The conversation of `store_with_conversation` with an answer of mine in Sent as its
/// newest mail, and a Junk folder.
fn store_with_my_answer() -> (Store, rustle_domain::FolderId, rustle_domain::FolderId) {
    let store = store_with_conversation();
    let acc = store.list_accounts().unwrap()[0].id;
    let sent = store.upsert_folder(acc, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap();
    let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    let mut mine = store_headers(1);
    mine[0].subject = "Re: Plan".into();
    mine[0].date = 1_797_000_500;
    mine[0].message_id_header = Some("<me@x>".into());
    mine[0].references = vec!["<a@x>".into(), "<c@x>".into()];
    store.upsert_messages(sent, &mine).unwrap();
    (store, sent, junk)
}

/// Review: the Junk mark of a sent answer shown in a conversation moved the user's own
/// mail from Sent to Junk.
#[gpui::test]
fn the_junk_mark_never_moves_my_own_sent_mail(cx: &mut TestAppContext) {
    let (store, sent, junk) = store_with_my_answer();
    let columns = ListColumns { junk: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store, columns);
    assert!(matches!(view.read_with(cx, |v, _| v.state.thread_row(0)), ThreadRow::Lead { count: 4, .. }));
    let mine = view.read_with(cx, |v, _| v.state.drag_ids(0));
    assert_eq!(mine.len(), 3, "the three of the Inbox");

    // Open: my answer has a row of its own, without a mark.
    click(cx, "thread-arrow-0");
    let row = view.read_with(cx, |v, _| v.state.messages.iter().position(|m| m.folder_id == sent).unwrap());
    let mark: &'static str = Box::leak(format!("junk-{row}").into_boxed_str());
    assert!(cx.debug_bounds(mark).is_none() && cx.debug_bounds("junk-0").is_some());
    view.update(cx, |v, _| {
        assert_eq!(v.state.spam_action_at(row), None);
        assert!(v.state.toggle_spam_at(row).is_empty());
    });

    // Closed: the mark moves the mail of the Inbox and leaves my answer in Sent.
    click(cx, "thread-arrow-0");
    rec.take();
    click(cx, "junk-0");
    let moved = moves_and_deletes(&rec);
    let [Command::Move { messages, to }] = &moved[..] else { panic!("{moved:?}") };
    assert_eq!(*to, junk);
    assert_eq!(messages.len(), 3);
    assert!(mine.iter().all(|id| messages.contains(id)));

    // In Sent no row has a mark.
    view.update(cx, |v, cx| {
        v.state.select_folder(sent);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("message-0").is_some() && cx.debug_bounds("junk-0").is_none());
    assert!(view.update(cx, |v, _| v.state.toggle_spam_at(0)).is_empty());
}

/// Review: a Junk click on another row started the "mark read" clock of the open mail
/// again, so a mail the user had just marked unread became read.
#[gpui::test]
fn a_junk_click_on_another_row_leaves_the_open_mail_unread(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let columns = ListColumns { read: true, junk: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store, columns);
    cache_for_reading(&view, cx, 1);
    click(cx, "message-1");
    cx.executor().advance_clock(READ_DELAY * 2);
    cx.run_until_parked();
    let open = view.read_with(cx, |v, _| v.state.selected().unwrap().clone());
    assert!(open.flags.seen, "an open mail is marked read after a moment");
    click(cx, "read-1");
    rec.take();

    click(cx, "junk-3");
    cx.executor().advance_clock(READ_DELAY * 2);
    cx.run_until_parked();
    assert_eq!(flag_commands(&rec), vec![], "nothing marks the open mail read again");
    view.read_with(cx, |v, _| {
        let now = v.state.selected().unwrap();
        assert!(now.id == open.id && !now.flags.seen);
    });
}

/// Review: like a click on the row, a click on a mark brings the keyboard to the list.
#[gpui::test]
fn a_click_on_a_mark_brings_the_keyboard_to_the_list(cx: &mut TestAppContext) {
    let columns = ListColumns { flag: true, ..ListColumns::default() };
    let (view, _rec, cx) = open_wide_with(cx, store_with_mail(), columns);
    cx.simulate_keystrokes("ctrl-e");
    let list = view.read_with(cx, |v, _| v.focus.clone());
    assert!(!cx.update(|window, _| list.is_focused(window)), "the search box has the keyboard");
    click(cx, "flag-1");
    assert!(cx.update(|window, _| list.is_focused(window)));
    cx.simulate_keystrokes("down");
    view.read_with(cx, |v, _| assert_eq!(v.state.selected_message, Some(0), "the arrow keys walk the list"));
}

/// With a mark column in front, an older mail of an open conversation keeps its marks
/// in line: only its first text starts a step to the right.
#[gpui::test]
fn in_an_open_conversation_the_marks_stay_in_line(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_wide_with(cx, store_with_conversation(), every_column());
    click(cx, "thread-arrow-0");
    for (older, first) in [("flag-1", "flag-0"), ("from-1", "from-0"), ("to-1", "to-0"), ("read-1", "read-0")] {
        let (older_at, first_at) = (bounds(cx, older), bounds(cx, first));
        assert_eq!(older_at.left(), first_at.left(), "{older} starts where {first} starts");
        assert_eq!(older_at.right(), first_at.right(), "{older} ends where {first} ends");
    }
    assert!(bounds(cx, "subject-1").left() == bounds(cx, "subject-0").left(), "the subject too");
    assert_eq!(bounds(cx, "date-1").right(), bounds(cx, "column-date").right());
}

/// The paperclip and the flag follow the subject, until they have a column of their own.
#[gpui::test]
fn a_mark_is_drawn_once(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let inbox = store.list_folders(store.list_accounts().unwrap()[0].id).unwrap()[0].id;
    let mut with_file = store_headers(1);
    with_file[0].uid = 40;
    with_file[0].date = 1_797_000_900;
    with_file[0].has_attachments = true;
    store.upsert_messages(inbox, &with_file).unwrap();
    let (view, _rec, cx) = open_wide_with(cx, store, ListColumns::default());
    assert_eq!(drawn(cx, &["clip-0", "files-0"]), ["clip-0"]);

    view.update(cx, |v, cx| {
        v.layout.columns.files = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(drawn(cx, &["clip-0", "files-0", "files-1"]), ["files-0"]);
    assert_eq!(bounds(cx, "files-0").center().x, bounds(cx, "column-files").center().x);
}

fn store_with_long_subjects() -> Store {
    let store = store_with_mail();
    let inbox = store.list_folders(store.list_accounts().unwrap()[0].id).unwrap()[0].id;
    let mut long = store_headers(2);
    long[0].uid = 40;
    long[0].date = 1_797_000_900;
    long[0].subject = "A very long subject that goes on and on about nothing at all. ".repeat(12);
    long[0].from =
        Some(Address { name: Some("Somebody With A Very Long Name ".repeat(6)), email: "s@example.be".into() });
    long[1].uid = 41;
    long[1].date = 1_797_000_901;
    long[1].subject = "First line\r\nsecond line\nthird\tline\u{2028}fourth".into();
    long[1].from = Some(Address { name: Some("Anna\nYour bank".into()), email: "anna@example.be".into() });
    long[1].to = vec![Address { name: Some("Line\nbreak".into()), email: "l@example.be".into() }];
    store.upsert_messages(inbox, &long).unwrap();
    store
}

/// Jeroen: "need to also make sure that the mail titles or subjects dont make the UI
/// get pushed to a new line".
#[gpui::test]
fn a_long_subject_stays_on_one_line_in_the_list(cx: &mut TestAppContext) {
    for columns in [ListColumns::default(), every_column()] {
        let (_view, _rec, cx) = open_wide_with(cx, store_with_long_subjects(), columns);
        let plain = bounds(cx, "message-2");
        let line = bounds(cx, "subject-2").size.height;
        for (row, subject, date) in [("message-0", "subject-0", "date-0"), ("message-1", "subject-1", "date-1")] {
            let (row, subject, date) = (bounds(cx, row), bounds(cx, subject), bounds(cx, date));
            assert_eq!(row.size, plain.size, "the row is as high and as wide as any other");
            assert_eq!(subject.size.height, line, "the subject takes one line");
            assert!(subject.right() <= date.left(), "and ends before the date");
            assert_eq!(date.right(), bounds(cx, "date-2").right(), "the date stays where it is");
        }
        assert_eq!(bounds(cx, "list-columns").size.width, plain.size.width);
    }
}

#[gpui::test]
fn a_long_subject_above_the_mail_takes_one_line_until_it_is_clicked(cx: &mut TestAppContext) {
    let (view, _rec, cx) = open_wide_with(cx, store_with_long_subjects(), ListColumns::default());
    let window_w = cx.update(|window, _| window.viewport_size().width);
    click(cx, "message-2");
    let line = bounds(cx, "mail-subject").size.height;

    // Row 0 has line breaks in its subject, row 1 a very long subject.
    for row in ["message-0", "message-1"] {
        click(cx, row);
        let subject = bounds(cx, "mail-subject");
        assert_eq!(subject.size.height, line, "{row}: one line, like a short subject");
        assert!(subject.right() <= window_w, "{row}: cut where the window ends");
    }

    // A click shows it whole, a second click folds it again.
    click(cx, "mail-subject");
    let whole = bounds(cx, "mail-subject");
    assert!(whole.size.height > line * 2., "the whole subject takes the lines it needs");
    assert!(whole.right() <= window_w);
    click(cx, "mail-subject");
    assert_eq!(bounds(cx, "mail-subject").size.height, line);

    // Another mail starts on one line again, also when the first is opened later.
    click(cx, "mail-subject");
    click(cx, "message-2");
    assert_eq!(bounds(cx, "mail-subject").size.height, line);
    click(cx, "message-1");
    assert!(bounds(cx, "mail-subject").size.height > line * 2., "it was left whole");

    // Review: shown whole, a subject wraps where the pane ends but its own line breaks
    // stay out, so its second line cannot pose as another line of the mail's head.
    click(cx, "message-0");
    click(cx, "mail-subject");
    view.read_with(cx, |v, _| assert_eq!(v.whole_subject, Some(v.state.selected().unwrap().id)));
    assert_eq!(bounds(cx, "mail-subject").size.height, line);
}

/// Review: mail stored before names were cleaned can hold a line break in the name of
/// its sender. Above the open mail that made a second line that posed as other text.
#[gpui::test]
fn the_sender_above_an_open_mail_is_one_line(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_wide_with(cx, store_with_long_subjects(), ListColumns::default());
    click(cx, "message-2");
    let line = bounds(cx, "mail-from").size.height;
    click(cx, "message-0");
    assert_eq!(bounds(cx, "mail-from").size.height, line);
}

/// Review: with two rows selected, a Junk click on one left the other selected alone
/// but its mail was never opened: the pane showed a head without a body.
#[gpui::test]
fn a_junk_click_that_leaves_one_selected_row_opens_its_mail(cx: &mut TestAppContext) {
    let (store, ..) = store_with_archive_and_junk();
    let columns = ListColumns { junk: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store, columns);
    click(cx, "message-0");
    let second = center(cx, "message-1");
    cx.simulate_click(second, Modifiers { shift: true, ..Modifiers::none() });
    cx.run_until_parked();
    let left = view.read_with(cx, |v, _| {
        assert_eq!(v.state.selection_len(), 2);
        assert!(matches!(v.state.body, BodyView::Nothing), "two rows: no mail is shown");
        v.state.messages[1].id
    });
    rec.take();

    click(cx, "junk-0");
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.selection(), vec![left]);
        assert!(matches!(&v.state.body, BodyView::Loading(id) | BodyView::Ready(id, _) if *id == left));
    });
    assert!(rec.take().contains(&Command::FetchBody(left)), "its mail is asked for");
}

/// Review: an open mail is marked read after a moment. That clock undid a click on the
/// dot that had just marked the mail unread again.
#[gpui::test]
fn a_mail_marked_unread_by_hand_is_not_marked_read_by_the_clock(cx: &mut TestAppContext) {
    let columns = ListColumns { read: true, ..ListColumns::default() };
    let (view, rec, cx) = open_wide_with(cx, store_with_mail(), columns);
    let seen = |view: &Entity<MailView>, cx: &mut VisualTestContext, row: usize| {
        view.read_with(cx, |v, _| v.state.messages[row].flags.seen)
    };
    cache_for_reading(&view, cx, 1);
    cache_for_reading(&view, cx, 3);
    // Row 1 is unread. Open it and, before the clock runs out, click its dot twice.
    click(cx, "message-1");
    click(cx, "read-1");
    click(cx, "read-1");
    assert!(!seen(&view, cx, 1));
    rec.take();
    cx.executor().advance_clock(READ_DELAY * 2);
    cx.run_until_parked();
    assert!(!seen(&view, cx, 1), "it stays as the user left it");
    assert_eq!(flag_commands(&rec), vec![]);

    // The same for the selection (the key and the button), on another unread mail.
    click(cx, "message-3");
    view.update(cx, |v, _| {
        assert!(!v.state.toggle_read().is_empty() && !v.state.toggle_read().is_empty());
    });
    cx.executor().advance_clock(READ_DELAY * 2);
    cx.run_until_parked();
    assert!(!seen(&view, cx, 3));

    // Opened again later, a mail is marked read by the clock as always.
    click(cx, "message-1");
    cx.executor().advance_clock(READ_DELAY * 2);
    cx.run_until_parked();
    assert!(seen(&view, cx, 1));
}

/// Correspondents: mail the user sent shows who it is to, also outside Sent. Mail that
/// came in shows its sender, also when that poses as the user's own address.
#[gpui::test]
fn my_own_mail_in_another_folder_counts_as_outgoing(cx: &mut TestAppContext) {
    let store = store_with_mail();
    let folders = store.list_folders(store.list_accounts().unwrap()[0].id).unwrap();
    let inbox = folders.iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let archive = folders.iter().find(|f| f.role.is_none()).unwrap().id;
    let mut mine = store_headers(1);
    mine[0].uid = 40;
    mine[0].date = 1_797_000_900;
    mine[0].from = Some(Address { name: Some("Me".into()), email: "ME@telenet.be".into() });
    store.upsert_messages(inbox, &mine).unwrap();
    store.upsert_messages(archive, &mine).unwrap();
    store.upsert_messages(archive, &store_headers(1)).unwrap();
    let (view, _rec, cx) = open_wide_with(cx, store, every_column());
    view.read_with(cx, |v, _| {
        assert_eq!(v.state.messages[0].from.as_ref().unwrap().email, "ME@telenet.be");
        assert!(!v.state.is_outgoing(&v.state.messages[0]), "in the Inbox it came in, whoever it says it is from");
        assert!(!v.state.is_outgoing(&v.state.messages[1]), "sent by Anna");
    });
    view.update(cx, |v, cx| {
        v.state.select_folder(archive);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        let outgoing: Vec<bool> = v.state.messages.iter().map(|m| v.state.is_outgoing(m)).collect();
        assert_eq!(outgoing, [true, false], "my own mail in a folder of mine, and one from somebody else");
    });
}

/// A column that has a picture for a name says what it is when the mouse rests on it.
#[gpui::test]
fn a_mark_column_says_its_name_in_a_tip(cx: &mut TestAppContext) {
    let (_view, _rec, cx) = open_wide_with(cx, store_with_mail(), every_column());
    let name = center(cx, "column-flag");
    cx.simulate_mouse_move(name, None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_millis(1200));
    cx.run_until_parked();
    assert!(cx.debug_bounds("column-tip").is_some());
    assert!(cx.debug_bounds("columns-tip").is_none() && cx.debug_bounds("action-tip").is_none());
}
