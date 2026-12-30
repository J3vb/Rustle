//! Tests of the main window (`view.rs`). Shared helpers live here; each topic has its own file in `view/tests/`.

use std::sync::Arc;

use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext};
use rustle_accounts::{MemorySecrets, OAuthClients, StoredCredentials, preset};
use rustle_domain::{Address, Flags, FolderRole, MessageHeaders, Provider};
use rustle_engine::fake::FakeBackend;
use rustle_engine::{Event, SyncOptions};

use super::list::READ_DELAY;
use super::search::SEARCH_DELAY;
use super::*;

/// The usual test mail, in an account that has a Trash, so Delete doesn't ask first.
fn store_with_mail_and_trash() -> Store {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    store
}

fn store_with_mail() -> Store {
    store_with_mail_from("anna@example.be")
}

/// The usual test mail, sent by `sender`.
fn store_with_mail_from(sender: &str) -> Store {
    let store = Store::open_in_memory().unwrap();
    let acc = store.insert_account(&preset(Provider::Telenet, "me@telenet.be", "Me")).unwrap();
    let inbox = store.upsert_folder(acc, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap();
    store.upsert_folder(acc, "Archive/2026", Some("/"), None).unwrap();
    let msgs: Vec<_> = (1..=30)
        .map(|uid| MessageHeaders {
            uid,
            subject: format!("Subject {uid}"),
            from: Some(Address { name: Some("Anna".into()), email: sender.into() }),
            to: vec![Address { name: None, email: "me@telenet.be".into() }],
            cc: Vec::new(),
            date: 1_797_000_000 + uid as i64,
            flags: Flags { seen: uid % 2 == 0, ..Default::default() },
            size: 2048,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        })
        .collect();
    store.upsert_messages(inbox, &msgs).unwrap();
    store
}

fn store_headers(count: u32) -> Vec<MessageHeaders> {
    (1..=count)
        .map(|uid| MessageHeaders {
            uid,
            subject: format!("Deleted {uid}"),
            from: None,
            to: vec![],
            cc: Vec::new(),
            date: uid as i64,
            flags: Flags { seen: true, ..Default::default() },
            size: 1,
            message_id_header: None,
            has_attachments: false,
            references: Vec::new(),
        })
        .collect()
}

fn open(cx: &mut TestAppContext) -> (gpui::Entity<MailView>, &mut VisualTestContext) {
    let (view, _rec, cx) = open_with(cx, store_with_mail());
    (view, cx)
}

/// The folder list's arrangement as the store holds it now.
fn saved_folder_list(view: &Entity<MailView>, cx: &mut VisualTestContext) -> FolderPrefs {
    view.read_with(cx, |v, _| FolderPrefs::load(v.state.store(), None).0)
}

fn open_with(
    cx: &mut TestAppContext,
    store: Store,
) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    open_with_layout(cx, store, LayoutFile::default())
}

fn open_with_layout(
    cx: &mut TestAppContext,
    store: Store,
    layout: LayoutFile,
) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (link, rec) = EngineLink::recording();
    cx.update(|cx| {
        cx.bind_keys(key_bindings());
        cx.bind_keys(crate::input::key_bindings());
        cx.bind_keys(crate::account_form::key_bindings());
        cx.bind_keys(crate::event_form::key_bindings());
        cx.bind_keys(crate::compose::key_bindings());
        cx.bind_keys(crate::textarea::key_bindings());
        cx.bind_keys(crate::settings_view::key_bindings());
        cx.bind_keys(crate::folder_dialog::key_bindings());
        cx.bind_keys(crate::rules_dialog::key_bindings());
        cx.bind_keys(crate::lock::key_bindings());
        cx.bind_keys(crate::contacts_view::key_bindings());
    });
    let (view, cx) = cx.add_window_view(move |_, cx| MailView::new(store, link, LogBuffer::new(50), layout, cx));
    cx.update(|window, cx| {
        let handle = view.read(cx).focus_handle_clone();
        window.focus(&handle, cx);
    });
    cx.run_until_parked();
    (view, rec, cx)
}

fn center(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Point<gpui::Pixels> {
    cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).center()
}

fn open_calendar(cx: &mut TestAppContext) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (store, ..) = crate::calendar_state::tests::store_with_events();
    open_calendar_of(cx, store)
}

fn open_calendar_of(
    cx: &mut TestAppContext,
    store: Store,
) -> (gpui::Entity<MailView>, crate::link::Recorder, &mut VisualTestContext) {
    let (view, rec, cx) = open_with(cx, store);
    cx.update(|_, cx| cx.bind_keys(crate::calendar_view::key_bindings()));
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.update(cx, |c, cx| {
        c.state.today = chrono::NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        c.state.go_today();
        cx.notify();
    });
    let tab = center(cx, "screen-calendar");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    (view, rec, cx)
}

fn day_titles(view: &Entity<MailView>, cx: &mut VisualTestContext, y: i32, m: u32, d: u32) -> Vec<String> {
    let calendar = view.read_with(cx, |v, _| v.calendar.clone());
    calendar.read_with(cx, |c, _| {
        c.state
            .day(chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap())
            .iter()
            .map(|e| e.occurrence.summary.clone())
            .collect()
    })
}

/// A mail from Ann with a meeting invitation (or its cancellation, or an answer) inside.
fn invite_mail(method: &str, extra: &str) -> Vec<u8> {
    let ics = crate::invite::tests::invite_ics(method, extra);
    format!(
            "From: Ann Peeters <ann@example.org>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
             You are invited to Budget.\r\n--b\r\nContent-Type: text/calendar; method={method}; charset=utf-8\r\n\r\n{ics}--b--\r\n"
        )
        .into_bytes()
}

/// Mail sent by Ann, the organizer of the test meeting.
fn store_with_invites() -> Store {
    store_with_mail_from("ann@example.org")
}

/// The people fixture (two in the address book, three from mail), on the contacts screen.
fn open_contacts(cx: &mut TestAppContext) -> (Entity<MailView>, Store, crate::link::Recorder, &mut VisualTestContext) {
    let store = crate::contacts_state::tests::store_with_people();
    let (view, rec, cx) = open_with(cx, store.clone());
    let tab = center(cx, "screen-contacts");
    cx.simulate_click(tab, Modifiers::none());
    cx.run_until_parked();
    (view, store, rec, cx)
}

fn selected_contact(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |v, cx| v.contacts.read(cx).state.selected().map(|p| p.label().to_string()))
}

/// Two accounts. The first has an Inbox with subfolders two levels deep and unread mail
/// in them; the second only has an Inbox, called "Work" so the two can be told apart.
fn store_with_folder_tree() -> Store {
    let store = Store::open_in_memory().unwrap();
    let home = store.insert_account(&preset(Provider::Custom, "me@example.com", "Home")).unwrap();
    let work = store.insert_account(&preset(Provider::Custom, "work@example.com", "Work mail")).unwrap();
    let fill = |folder, unread: u32, read: u32| {
        let mut mails = store_headers(unread + read);
        for m in mails.iter_mut().take(unread as usize) {
            m.flags.seen = false;
        }
        store.upsert_messages(folder, &mails).unwrap();
    };
    fill(store.upsert_folder(home, "INBOX", Some("/"), Some(FolderRole::Inbox)).unwrap(), 2, 1);
    fill(store.upsert_folder(home, "INBOX/Jobs", Some("/"), None).unwrap(), 1, 1);
    fill(store.upsert_folder(home, "INBOX/Jobs/Old", Some("/"), None).unwrap(), 4, 0);
    fill(store.upsert_folder(home, "Sent", Some("/"), Some(FolderRole::Sent)).unwrap(), 0, 5);
    store.upsert_folder(home, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    fill(store.upsert_folder(work, "Work", Some("/"), Some(FolderRole::Inbox)).unwrap(), 1, 0);
    store
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn event_form_of(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<Entity<EventForm>> {
    view.read_with(cx, |v, _| v.event_form.as_deref().cloned())
}

const RAW_WITH_ATTACHMENT: &[u8] = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nHello Jeroen,\r\n\r\nSee attached.\r\n--b\r\nContent-Type: application/pdf; name=\"factuur.pdf\"\r\nContent-Disposition: attachment; filename=\"factuur.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

const RAW_WITH_PHOTO: &[u8] = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nPhoto of the print.\r\n--b\r\nContent-Type: image/png; name=\"print.png\"\r\nContent-Disposition: attachment; filename=\"print.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC\r\n--b\r\nContent-Type: application/pdf; name=\"specs.pdf\"\r\nContent-Disposition: attachment; filename=\"specs.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--b--\r\n";

fn raw_with_pdf() -> Vec<u8> {
    let mut raw = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"b\"\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\nThe plan.\r\n--b\r\nContent-Type: application/pdf; name=\"plan.pdf\"\r\nContent-Disposition: attachment; filename=\"plan.pdf\"\r\nContent-Transfer-Encoding: 8bit\r\n\r\n".to_vec();
    raw.extend(crate::pdf::tests::sample_pdf());
    raw.extend_from_slice(b"\r\n--b--\r\n");
    raw
}

fn form_of(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<Entity<AccountForm>> {
    view.read_with(cx, |v, _| v.form.as_deref().cloned())
}

fn compose_of(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Option<Entity<ComposeView>> {
    view.read_with(cx, |v, _| v.compose.as_deref().cloned())
}

fn double_click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_click(at, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent {
        position: at,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_event(gpui::MouseUpEvent {
        position: at,
        modifiers: Modifiers::none(),
        button: MouseButton::Left,
        click_count: 2,
    });
    cx.run_until_parked();
}

/// Only the second click of a double-click, on what is under the mouse now: the first
/// one opened or moved this button there.
fn second_click(cx: &mut VisualTestContext, selector: &'static str) {
    let position = center(cx, selector);
    let (modifiers, button, click_count) = (Modifiers::none(), MouseButton::Left, 2);
    cx.simulate_event(gpui::MouseDownEvent { position, modifiers, button, click_count, first_mouse: false });
    cx.simulate_event(gpui::MouseUpEvent { position, modifiers, button, click_count });
    cx.run_until_parked();
}

/// The one-mail windows of the main window: each mail's id, its view, and a context to click and type in it.
fn own_windows(
    view: &Entity<MailView>,
    cx: &mut VisualTestContext,
) -> Vec<(MessageId, Entity<MailView>, VisualTestContext)> {
    let open = view.read_with(cx, |v, _| v.reader_windows());
    open.into_iter()
        .filter_map(|(id, window)| {
            let reader = cx.update(|_, cx| window.entity(cx)).ok()?;
            Some((id, reader, VisualTestContext::from_window(window.into(), cx)))
        })
        .collect()
}

/// A delete waits for a possible undo before it goes to the engine: let that time pass.
pub(super) fn undo_time_passes(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(super::delete::UNDO_TIME + Duration::from_millis(50));
    cx.run_until_parked();
}

fn moves_and_deletes(rec: &crate::link::Recorder) -> Vec<Command> {
    rec.take()
        .into_iter()
        .filter(|c| matches!(c, Command::Move { .. } | Command::Delete(_) | Command::Expunge(_)))
        .collect()
}

pub(super) fn search_text(view: &Entity<MailView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |v, cx| v.search.read(cx).text().to_string())
}

/// Simulate a completed download before testing reading, replying or the read timer.
fn cache_for_reading(view: &Entity<MailView>, cx: &mut VisualTestContext, row: usize) {
    view.read_with(cx, |v, _| {
        v.state.store().save_body(v.state.messages[row].id, b"Subject: Test\r\n\r\nHello").unwrap();
    });
}

/// Open the first message with a stored body and return its id.
fn open_first_with_body(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, raw: &[u8]) -> MessageId {
    let id = view.read_with(cx, |v, _| v.state.messages[0].id);
    view.read_with(cx, |v, _| v.state.store().save_body(id, raw).unwrap());
    let row = center(cx, "message-0");
    cx.simulate_click(row, Modifiers::none());
    cx.run_until_parked();
    id
}

/// A point just inside the letter at `offset` of a body line.
fn letter(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext, line: usize, offset: usize) -> Point<Pixels> {
    view.read_with(cx, |v, _| {
        let layouts = v.body_layouts.borrow();
        let (_, layout) = layouts.iter().find(|(l, _)| *l == line).expect("line drawn");
        let p = layout.position_for_index(offset).expect("offset in line");
        gpui::point(p.x + px(1.), p.y + px(6.))
    })
}

fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
}

fn stored_drafts(view: &Entity<MailView>, cx: &mut VisualTestContext) -> Vec<rustle_domain::SavedDraft> {
    view.read_with(cx, |v, _| v.state.store().list_drafts().unwrap())
}

/// A message that just arrived in the inbox: stored like a sync stores it, then announced.
fn deliver_new(store: &Store, uid: u32, from: &str, subject: &str) -> rustle_domain::NewMail {
    let acc = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let added = store
        .upsert_messages(
            inbox,
            &[MessageHeaders {
                uid,
                subject: subject.into(),
                from: Some(Address { name: Some(from.into()), email: "sender@example.com".into() }),
                to: vec![],
                cc: Vec::new(),
                date: 1_797_100_000 + uid as i64,
                flags: Flags::default(),
                size: 100,
                message_id_header: None,
                has_attachments: false,
                references: Vec::new(),
            }],
        )
        .unwrap();
    rustle_domain::NewMail { message: added[0].1, folder: inbox, from: from.into(), subject: subject.into() }
}

fn open_settings_dialog(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) {
    let button = center(cx, "settings-button");
    cx.simulate_click(button, Modifiers::none());
    assert!(view.read_with(cx, |v, _| v.settings_view.is_some()));
}

fn pick(cx: &mut VisualTestContext, chip: &'static str) {
    // A setting sits on one tab of the Settings dialog: open its tab first, as a user would.
    if cx.debug_bounds(chip).is_none() && cx.debug_bounds("settings-tabs").is_some() {
        // A tab ends a search: a test that searched must find its chip among the results.
        let searching =
            cx.debug_bounds("settings-search-results").is_some() || cx.debug_bounds("settings-nothing-found").is_some();
        assert!(!searching, "{chip} is not among the search results");
        for group in crate::settings_view::GROUPS {
            let selector = format!("settings-tab-{}", crate::settings_view::selector_of(group));
            let tab = center(cx, Box::leak(selector.into_boxed_str()));
            cx.simulate_click(tab, Modifiers::none());
            cx.run_until_parked();
            if cx.debug_bounds(chip).is_some() {
                break;
            }
        }
    }
    // The list of settings can be longer than the window: scroll down to the chip.
    if let (Some(body), Some(target)) = (cx.debug_bounds("settings-body"), cx.debug_bounds(chip))
        && target.bottom() > body.bottom()
    {
        cx.simulate_event(gpui::ScrollEvent {
            position: body.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), body.bottom() - target.bottom() - px(20.))),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    let at = center(cx, chip);
    cx.simulate_click(at, Modifiers::none());
    cx.run_until_parked();
}

fn height(cx: &mut VisualTestContext, selector: &'static str) -> f32 {
    f32::from(cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} not drawn")).size.height)
}

fn store_with_archive_and_junk() -> (Store, rustle_domain::FolderId, rustle_domain::FolderId, rustle_domain::FolderId) {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    let archive = store.upsert_folder(acc, "Archive", Some("/"), Some(FolderRole::Archive)).unwrap();
    let junk = store.upsert_folder(acc, "Junk", Some("/"), Some(FolderRole::Junk)).unwrap();
    store.upsert_messages(junk, &store_headers(2)).unwrap();
    (store, inbox, archive, junk)
}

/// The 30 single mails of `store_with_mail`, and on top a conversation of three:
/// "Plan", and two answers to it. Has a Trash folder, so Delete does not ask.
fn store_with_conversation() -> Store {
    let store = store_with_mail();
    let acc = store.list_accounts().unwrap()[0].id;
    let inbox = store.list_folders(acc).unwrap().into_iter().find(|f| f.role == Some(FolderRole::Inbox)).unwrap().id;
    store.upsert_folder(acc, "Trash", Some("/"), Some(FolderRole::Trash)).unwrap();
    let talk = |uid: u32, subject: &str, own: &str, answers: &[&str], seen: bool| MessageHeaders {
        uid,
        subject: subject.into(),
        from: Some(Address { name: Some("Bert".into()), email: "bert@example.be".into() }),
        to: vec![Address { name: None, email: "me@telenet.be".into() }],
        cc: Vec::new(),
        date: 1_797_000_100 + uid as i64,
        flags: Flags { seen, ..Default::default() },
        size: 2048,
        message_id_header: Some(own.into()),
        has_attachments: false,
        references: answers.iter().map(|s| s.to_string()).collect(),
    };
    store
        .upsert_messages(
            inbox,
            &[
                talk(31, "Plan", "<a@x>", &[], true),
                talk(32, "Re: Plan", "<b@x>", &["<a@x>"], false),
                talk(33, "Re: Plan", "<c@x>", &["<a@x>", "<b@x>"], true),
            ],
        )
        .unwrap();
    store
}

const RAW_WITH_WEB_PICTURE: &[u8] = b"From: Anna <anna@example.be>\r\nSubject: Subject 30\r\nMIME-Version: 1.0\r\nContent-Type: text/html\r\n\r\n<p>Hello</p><img src=\"https://img.example.be/banner.png\">\r\n";

fn fetches(rec: &crate::link::Recorder) -> Vec<Command> {
    rec.take().into_iter().filter(|c| matches!(c, Command::FetchImages { .. })).collect()
}

fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = center(cx, selector);
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

fn drawn(cx: &mut VisualTestContext, selectors: &[&'static str]) -> Vec<&'static str> {
    selectors.iter().copied().filter(|s| cx.debug_bounds(s).is_some()).collect()
}

fn asked(view: &gpui::Entity<MailView>, cx: &mut VisualTestContext) -> Option<FolderAsk> {
    view.read_with(cx, |v, cx| v.folder_dialog.as_ref().map(|d| d.read(cx).ask().clone()))
}

mod a11y;
mod account_colours;
mod account_dialog;
mod accounts;
mod actions;
mod agenda;
mod archive_spam;
mod autostart;
mod away;
mod bcc_signature;
mod body_text;
mod calendar;
mod calendar_address;
mod calendar_card;
mod close_question;
mod column_sort;
mod columns;
mod compose;
mod compose_window;
mod contacts;
mod conversations;
mod delete;
mod dialog_tab;
mod double_click;
mod drafts;
mod event_form;
mod filing;
mod folder_buttons;
mod invite_sender;
mod invites;
mod link_hover;
mod list;
mod log_panel;
mod look;
mod mail_file;
mod menus;
mod more_columns;
mod notice_buttons;
mod notice_privacy;
mod notices;
mod office;
mod own_contacts;
mod own_data;
mod own_window;
mod pdf;
mod phone;
mod picture_check;
mod problems;
mod quick_filter;
mod quick_keys;
mod reading;
mod reminders;
mod remove_account;
mod rules;
mod safe_link;
mod saved_searches;
mod scam;
mod search;
mod search_bar;
mod search_panel;
mod search_suggest;
mod server_drafts;
mod settings;
mod sidebar;
mod snooze;
mod support_bundle;
mod tags;
mod tasks;
mod templates;
mod top_bar;
mod tray;
mod unsubscribe;
mod updates;
mod web;
mod web_calendars;
mod web_pictures;
mod window_place;
mod writing;
