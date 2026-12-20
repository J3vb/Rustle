//! Regression tests for folder creation, renaming, deletion, and emptying.

use super::*;

fn folder_paths(s: &Setup) -> Vec<String> {
    let mut paths: Vec<String> = s.store.list_folders(s.account.id).unwrap().into_iter().map(|f| f.path).collect();
    paths.sort();
    paths
}

pub(super) fn folder_id(s: &Setup, path: &str) -> rustle_domain::FolderId {
    s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == path).unwrap().id
}

/// The id of a folder the engine is about to store.
fn folder_id_when_there(s: &Setup, path: &str) -> rustle_domain::FolderId {
    wait_until("the folder is stored", || s.store.list_folders(s.account.id).unwrap().iter().any(|f| f.path == path));
    folder_id(s, path)
}

#[tokio::test]
async fn emptying_trash_deletes_everything_also_mail_never_downloaded() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    for i in 0..6 {
        s.server.deliver("Trash", &format!("t{i}"), "a@example.com", i);
    }
    s.server.deliver("INBOX", "keep", "a@example.com", 1);
    s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }).await;
    let trash = s.store.list_folders(s.account.id).unwrap().into_iter().find(|f| f.path == "Trash").unwrap();
    assert_eq!((trash.total, s.store.older_on_server(trash.id).unwrap()), (2, 4));

    let (account, count) = s.pool().empty_folder(trash.id).await.unwrap();
    assert_eq!((account, count), (s.account.id, 6));
    assert_eq!(s.store.count_messages(trash.id).unwrap(), 0);
    assert_eq!(s.store.older_on_server(trash.id).unwrap(), 0);
    assert!(s.server.flags("Trash", 1).is_none() && s.server.flags("Trash", 6).is_none());
    assert!(s.server.flags("INBOX", 1).is_some(), "other folders are left alone");
    s.sync().await;
    assert_eq!(s.store.count_messages(trash.id).unwrap(), 0);
}

/// Review finding: folders could not be made, renamed or deleted from Rustle.
#[tokio::test]
async fn a_new_folder_is_made_on_the_server_at_the_top_or_inside_another() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.sync().await;
    let pool = s.pool();

    let made = pool.create_folder(s.account.id, None, "  Invoices ").await.unwrap();
    let FolderEdit::Created { folder: invoices, name } = made else { panic!("{made:?}") };
    assert_eq!(name, "Invoices", "spaces around the name are dropped");
    assert!(s.server.has_folder("Invoices"));
    assert_eq!(folder_paths(&s), ["INBOX", "Invoices", "Sent"], "shown at once, before any sync");

    // Inside another folder, with letters IMAP has to pack.
    pool.create_folder(s.account.id, Some(invoices), "Privé & werk").await.unwrap();
    assert!(s.server.has_folder("Invoices/Priv&AOk- &- werk"));
    let inside = s.store.folder(folder_id(&s, "Invoices/Priv&AOk- &- werk")).unwrap();
    assert_eq!((inside.display_name().as_str(), inside.depth()), ("Privé & werk", 1));

    // A sync afterwards agrees with what was stored.
    s.sync().await;
    assert_eq!(folder_paths(&s), ["INBOX", "Invoices", "Invoices/Priv&AOk- &- werk", "Sent"]);
    assert_eq!(folder_id(&s, "Invoices"), invoices, "still the same folder");
}

#[tokio::test]
async fn folder_names_that_cannot_work_are_refused_before_the_server_is_asked() {
    let s = setup();
    s.sync().await;
    let pool = s.pool();
    let connects = s.server.connect_count();
    for (name, why) in [
        ("", "Type a name"),
        ("   ", "Type a name"),
        ("a/b", "cannot contain \"/\""),
        ("50%", "cannot contain % or *"),
        ("Sent", "already a folder"),
        ("inbox", "already a folder"),
    ] {
        let error = pool.create_folder(s.account.id, None, name).await.unwrap_err().to_string();
        assert!(error.contains(why), "{name:?} gave: {error}");
    }
    let long = "x".repeat(81);
    assert!(pool.create_folder(s.account.id, None, &long).await.unwrap_err().to_string().contains("too long"));
    assert_eq!(s.server.connect_count(), connects, "the server was never asked");
    assert_eq!(folder_paths(&s), ["INBOX", "Sent"]);

    // The server saying no changes nothing here either.
    s.server.fail_actions(true);
    assert!(pool.create_folder(s.account.id, None, "Work").await.is_err());
    assert_eq!(folder_paths(&s), ["INBOX", "Sent"]);
}

/// Some servers keep every folder inside the Inbox; a new "top" folder has to go there too.
#[tokio::test]
async fn on_a_server_with_everything_inside_the_inbox_new_folders_go_there() {
    let s = setup();
    s.server.remove_folder("Sent");
    s.server.add_folder("INBOX/Sent", Some(FolderRole::Sent));
    s.sync().await;
    s.pool().create_folder(s.account.id, None, "Work").await.unwrap();
    assert!(s.server.has_folder("INBOX/Work"));
    assert_eq!(folder_paths(&s), ["INBOX", "INBOX/Sent", "INBOX/Work"]);
}

#[tokio::test]
async fn renaming_a_folder_keeps_its_mail_and_moves_its_subfolders_along() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.add_folder("Work/2026", None);
    s.server.add_folder("Workshop", None);
    s.server.deliver("Work", "Plan", "a@example.com", 100);
    s.server.deliver("Work/2026", "Budget", "a@example.com", 200);
    s.sync().await;
    let (work, sub) = (folder_id(&s, "Work"), folder_id(&s, "Work/2026"));
    let plan = s.store.list_messages(work, 10, 0).unwrap().remove(0);
    s.store.save_body(plan.id, b"downloaded").unwrap();
    s.server.take_headers_fetched();

    let (account, edit) = s.pool().rename_folder(work, "Clients").await.unwrap();
    assert_eq!(account, s.account.id);
    assert_eq!(edit, rustle_engine::FolderEdit::Renamed { folder: work, name: "Clients".into() });
    assert!(s.server.has_folder("Clients") && s.server.has_folder("Clients/2026") && !s.server.has_folder("Work"));
    assert_eq!(folder_paths(&s), ["Clients", "Clients/2026", "INBOX", "Sent", "Workshop"], "Workshop only looks alike");
    assert_eq!((folder_id(&s, "Clients"), folder_id(&s, "Clients/2026")), (work, sub), "the same folders, renamed");

    // Nothing is downloaded again: the mail and its text are still here.
    s.sync().await;
    assert_eq!(s.server.take_headers_fetched(), 0);
    assert_eq!(s.store.list_messages(work, 10, 0).unwrap()[0].id, plan.id);
    assert!(s.store.get_body(plan.id).unwrap().is_some());
    assert_eq!(s.store.count_messages(sub).unwrap(), 1);

    // A subfolder keeps its place when renamed.
    s.pool().rename_folder(sub, "Last year").await.unwrap();
    assert!(s.server.has_folder("Clients/Last year"));
    // The same name again is fine and asks nothing.
    s.pool().rename_folder(sub, "Last year").await.unwrap();
}

#[tokio::test]
async fn folders_of_the_mail_account_and_taken_names_cannot_be_renamed_to() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.add_folder("Home", None);
    s.sync().await;
    let pool = s.pool();
    let inbox = pool.rename_folder(s.inbox().id, "Mail").await.unwrap_err().to_string();
    assert!(inbox.contains("cannot be renamed"), "{inbox}");
    let taken = pool.rename_folder(folder_id(&s, "Work"), "Home").await.unwrap_err().to_string();
    assert!(taken.contains("already a folder"), "{taken}");
    assert!(pool.rename_folder(folder_id(&s, "Work"), " ").await.is_err());
    assert_eq!(folder_paths(&s), ["Home", "INBOX", "Sent", "Work"]);
    assert!(s.server.has_folder("Work") && s.server.has_folder("INBOX"));
}

#[tokio::test]
async fn deleting_a_folder_puts_its_mail_in_trash_first() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Old", None);
    for i in 0..5 {
        s.server.deliver("Old", &format!("o{i}"), "a@example.com", i);
    }
    // Only the newest two are stored here; the folder on the server holds five.
    s.sync_with(&SyncOptions { initial_window: 2, ..Default::default() }).await;
    let (old, trash) = (folder_id(&s, "Old"), folder_id(&s, "Trash"));

    let (account, edit, landed) = s.pool().delete_folder(old).await.unwrap();
    assert_eq!(account, s.account.id);
    assert_eq!(edit, FolderEdit::Deleted { name: "Old".into(), messages: 5, to_trash: true });
    assert_eq!(landed, Some(trash), "Trash needs a look");
    assert!(!s.server.has_folder("Old"));
    assert_eq!(s.server.uids("Trash").len(), 5, "all of it, also mail never downloaded");
    assert_eq!(folder_paths(&s), ["INBOX", "Sent", "Trash"]);
    s.sync().await;
    assert_eq!(s.store.count_messages(trash).unwrap(), 5);
}

#[tokio::test]
async fn deleting_a_folder_without_a_trash_deletes_its_mail_for_good() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.server.add_folder("Old", None);
    s.server.add_folder("Empty", None);
    s.server.deliver("Old", "bye", "a@example.com", 1);
    s.sync().await;
    let (_, edit, landed) = s.pool().delete_folder_confirmed(folder_id(&s, "Old"), true).await.unwrap();
    assert_eq!(edit, FolderEdit::Deleted { name: "Old".into(), messages: 1, to_trash: false });
    assert_eq!(landed, None);
    let (_, edit, landed) = s.pool().delete_folder_confirmed(folder_id(&s, "Empty"), true).await.unwrap();
    assert_eq!(edit, FolderEdit::Deleted { name: "Empty".into(), messages: 0, to_trash: false });
    assert_eq!(landed, None);
    assert_eq!(folder_paths(&s), ["INBOX", "Sent"]);
}

#[tokio::test]
async fn folders_that_must_stay_are_not_deleted() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.add_folder("Work/2026", None);
    s.server.add_folder("Gone", None);
    s.server.deliver("Gone", "still here", "a@example.com", 1);
    s.sync().await;
    let pool = s.pool();
    for path in ["INBOX", "Sent", "Trash"] {
        let error = pool.delete_folder(folder_id(&s, path)).await.unwrap_err().to_string();
        assert!(error.contains("cannot be deleted"), "{path}: {error}");
    }
    let parent = pool.delete_folder(folder_id(&s, "Work")).await.unwrap_err().to_string();
    assert!(parent.contains("folders inside it first"), "{parent}");

    // The server refusing leaves the folder and its mail where they were.
    s.server.fail_actions(true);
    assert!(pool.delete_folder(folder_id(&s, "Gone")).await.is_err());
    s.server.fail_actions(false);
    assert_eq!(folder_paths(&s), ["Gone", "INBOX", "Sent", "Trash", "Work", "Work/2026"]);
    assert_eq!(s.server.uids("Gone").len(), 1);
    assert!(s.server.uids("Trash").is_empty());
}

fn folder_engine(s: &Setup) -> rustle_engine::EngineHandle {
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

#[test]
fn engine_makes_renames_and_deletes_folders_on_command() {
    use rustle_engine::FolderEdit;
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync());
    let handle = folder_engine(&s);
    let account = s.account.id;

    handle.send(Command::CreateFolder { account, parent: None, name: "Work".into() });
    let work = folder_id_when_there(&s, "Work");
    assert_eq!(
        next_events(&handle, 1),
        vec![Event::FolderEdited { account, edit: FolderEdit::Created { folder: work, name: "Work".into() } }]
    );
    handle.send(Command::RenameFolder { folder: s.store.folder(work).unwrap(), name: "Clients".into() });
    assert_eq!(
        next_events(&handle, 1),
        vec![Event::FolderEdited { account, edit: FolderEdit::Renamed { folder: work, name: "Clients".into() } }]
    );
    handle.send(Command::RenameFolder { folder: s.inbox(), name: "Mail".into() });
    let events = next_events(&handle, 1);
    let inbox = s.inbox().id;
    assert!(
        matches!(&events[0], Event::FolderEditFailed { folder: Some(f), error } if *f == inbox && error.contains("cannot be renamed")),
        "{events:?}"
    );

    // Deleting a folder with mail: the mail shows up in Trash without a manual sync.
    s.server.deliver("Clients", "Offer", "a@example.com", 100);
    handle.send(Command::DeleteFolder(s.store.folder(work).unwrap()));
    let events = events_until(&handle, |e| matches!(e, Event::FoldersRefreshed { .. }));
    let deleted = FolderEdit::Deleted { name: "Clients".into(), messages: 1, to_trash: true };
    assert!(events.contains(&Event::FolderEdited { account, edit: deleted }), "{events:?}");
    assert_eq!(s.store.count_messages(folder_id(&s, "Trash")).unwrap(), 1);
    assert!(!s.server.has_folder("Clients"));
    handle.shutdown();
}

#[tokio::test]
async fn only_trash_and_junk_can_be_emptied() {
    let s = setup();
    s.server.deliver("INBOX", "keep", "a@example.com", 1);
    s.sync().await;
    let err = s.pool().empty_folder(s.inbox().id).await.unwrap_err();
    assert!(err.to_string().contains("Only Trash and Junk"), "{err}");
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 1);
    assert!(s.server.flags("INBOX", 1).is_some());
}

#[tokio::test]
async fn replacement_folders_are_never_emptied_renamed_or_deleted() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.sync().await;
    s.server.reset_uid_validity("Trash");
    s.server.reset_uid_validity("Work");
    s.server.deliver("Trash", "keep", "x@example.com", 1);
    s.server.deliver("Work", "keep", "x@example.com", 2);
    let pool = s.pool();
    let work = folder_id(&s, "Work");
    assert!(pool.empty_folder(folder_id(&s, "Trash")).await.is_err());
    assert!(pool.rename_folder(work, "New").await.is_err());
    assert!(pool.delete_folder(work).await.is_err());
    assert_eq!(s.server.uids("Trash"), [1]);
    assert_eq!(s.server.uids("Work"), [1]);
}

#[test]
fn a_sync_during_confirmation_cannot_retarget_folder_commands() {
    let s = setup();
    s.server.add_folder("Junk", Some(FolderRole::Junk));
    s.server.add_folder("Work", None);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync());
    let work = s.store.folder(folder_id(&s, "Work")).unwrap();
    let junk = s.store.folder(folder_id(&s, "Junk")).unwrap();
    for path in ["Junk", "Work"] {
        s.server.reset_uid_validity(path);
        s.server.deliver(path, "keep", "x@example.com", 1);
    }
    rt.block_on(s.sync());
    assert_ne!(s.store.folder(work.id).unwrap().uid_validity, work.uid_validity);
    assert_ne!(s.store.folder(junk.id).unwrap().uid_validity, junk.uid_validity);

    let handle = folder_engine(&s);
    handle.send(Command::RenameFolder { folder: work.clone(), name: "Other".into() });
    assert!(matches!(next_events(&handle, 1)[0], Event::FolderEditFailed { .. }));
    handle.send(Command::ExpungeFolder(work));
    events_until(&handle, |e| matches!(e, Event::FolderEditFailed { .. }));
    handle.send(Command::EmptyFolder(junk));
    events_until(&handle, |e| matches!(e, Event::RelocateFailed { .. }));
    handle.shutdown();
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids("Junk"), [1]);
}

#[tokio::test]
async fn changed_mailboxes_keep_their_mail_after_the_uid_search() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    for path in ["Work", "Trash"] {
        s.server.deliver(path, "keep", "x@example.com", 1);
    }
    s.sync().await;
    let pool = s.pool();
    let server = s.server.clone();
    s.server.after_next_uid_list(move || server.reset_uid_validity("Work"));
    assert!(pool.delete_folder(folder_id(&s, "Work")).await.is_err());
    let server = s.server.clone();
    s.server.after_next_uid_list(move || server.reset_uid_validity("Trash"));
    assert!(pool.empty_folder(folder_id(&s, "Trash")).await.is_err());
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids("Trash"), [1]);
}

#[tokio::test]
async fn replacing_a_folder_after_its_uid_list_does_not_authorize_permanent_deletion() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "old", "x@example.com", 1);
    s.sync().await;
    let server = s.server.clone();
    // Keep the exact same UID set. Only UIDVALIDITY reveals the replacement.
    s.server.after_next_uid_list(move || server.reset_uid_validity("Work"));
    assert!(s.pool().delete_folder_confirmed(folder_id(&s, "Work"), true).await.is_err());
    assert_eq!(s.server.uids("Work"), [1]);
}

#[tokio::test]
async fn deleting_to_trash_stops_if_trash_disappeared_before_confirmation() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "keep", "x@example.com", 1);
    s.sync().await;
    let work = folder_id(&s, "Work");
    s.server.remove_folder("Trash");
    s.sync().await;
    assert!(s.pool().delete_folder(work).await.is_err());
    assert_eq!(s.server.uids("Work"), [1]);
}

#[tokio::test]
async fn deleting_a_parent_checks_for_children_created_since_sync() {
    for permanent in [true, false] {
        let s = setup();
        s.server.allow_parent_delete();
        if !permanent {
            s.server.add_folder("Trash", Some(FolderRole::Trash));
        }
        s.server.add_folder("Work", None);
        s.server.deliver("Work", "parent", "x@example.com", 1);
        s.sync().await;
        s.server.add_folder("Work/New", None);
        s.server.deliver("Work/New", "child", "x@example.com", 2);
        let work = folder_id(&s, "Work");
        let err = s.pool().delete_folder_confirmed(work, permanent).await.unwrap_err();
        assert!(err.to_string().contains("folders inside it first"), "{err}");
        assert_eq!(s.server.uids("Work"), [1]);
        assert_eq!(s.server.uids("Work/New"), [1]);
        assert!(s.store.pending_folder_renames(s.account.id).unwrap().is_empty());
        if !permanent {
            assert!(s.server.uids("Trash").is_empty());
        }
    }
}

#[tokio::test]
async fn a_child_created_during_the_move_is_restored_with_its_parent() {
    let s = setup();
    s.server.allow_parent_delete();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "parent", "x@example.com", 1);
    s.sync().await;
    let (server, store, account) = (s.server.clone(), s.store.clone(), s.account.id);
    // The second UID list checks the renamed mailbox after the move.
    s.server.after_next_uid_list(move || {
        let other = server.clone();
        server.after_next_uid_list(move || {
            let temporary = store.pending_folder_renames(account).unwrap().remove(0).1;
            other.add_container(&format!("{temporary}/New"));
        });
    });
    assert!(s.pool().delete_folder(folder_id(&s, "Work")).await.is_err());
    assert!(s.server.has_folder("Work"));
    assert!(s.server.has_folder("Work/New"));
    assert_eq!(s.server.uids("Trash"), [1]);
    assert!(s.store.pending_folder_renames(account).unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_rename_leaves_the_folder_and_mail_in_place() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "keep", "x@example.com", 1);
    s.sync().await;
    s.server.refuse_folder_rename();
    let work = folder_id(&s, "Work");
    assert!(s.pool().delete_folder(work).await.is_err());
    assert_eq!(s.server.uids("Work"), [1]);
    assert!(s.server.uids("Trash").is_empty());
    assert_eq!(s.store.count_messages(work).unwrap(), 1);
    assert!(s.store.pending_folder_renames(s.account.id).unwrap().is_empty());
}

#[tokio::test]
async fn mail_arriving_during_a_folder_delete_is_safe() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "original", "x@example.com", 1);
    s.sync().await;
    let server = s.server.clone();
    s.server.after_next_uid_list(move || {
        server.deliver("Work", "late", "x@example.com", 2);
    });
    let err = s.pool().delete_folder(folder_id(&s, "Work")).await.unwrap_err();
    assert!(err.to_string().contains("Trash"), "{err}");
    assert_eq!(s.server.uids("Work"), [2]);
    assert_eq!(s.server.uids("Trash"), [1]);
}

#[tokio::test]
async fn a_refused_delete_returns_only_the_confirmed_moves_from_trash() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver("Trash", "unrelated", "x@example.com", 1);
    s.server.deliver("Work", "keep", "x@example.com", 2);
    s.sync().await;
    let work = folder_id(&s, "Work");
    let server = s.server.clone();
    s.server.after_next_uid_list(move || {
        let other = server.clone();
        server.after_next_uid_list(move || {
            other.deliver("Trash", "late", "x@example.com", 3);
        });
    });
    s.server.refuse_folder_delete();
    let err = s.pool().delete_folder(work).await.unwrap_err();
    assert!(err.to_string().contains("restored"), "{err}");
    assert_eq!(s.server.uids("Trash"), [1, 3]);
    assert_eq!(s.server.uids("Work"), [2]);
    s.sync().await;
    assert_eq!(s.store.list_messages(work, 10, 0).unwrap()[0].subject, "keep");
}

#[tokio::test]
async fn a_refused_delete_cannot_move_unidentified_or_renumbered_trash_mail() {
    for (renumbered, refused) in [(false, false), (true, false), (false, true)] {
        let s = setup();
        s.server.add_folder("Trash", Some(FolderRole::Trash));
        s.server.add_folder("Work", None);
        s.server.deliver("Work", "keep", "x@example.com", 1);
        s.sync().await;
        s.server.refuse_folder_delete();
        if renumbered {
            let server = s.server.clone();
            s.server.after_next_uid_list(move || {
                let other = server.clone();
                server.after_next_uid_list(move || {
                    other.expunge("Trash", 1);
                    other.reset_uid_validity("Trash");
                    other.deliver("Trash", "unrelated", "x@example.com", 2);
                });
            });
        } else if refused {
            s.server.refuse_moves_from("Trash");
        } else {
            s.server.without_uidplus(true);
        }
        let err = s.pool().delete_folder(folder_id(&s, "Work")).await.unwrap_err();
        assert!(err.to_string().contains("Trash"), "{err}");
        assert!(s.server.has_folder("Work"));
        assert!(s.server.uids("Work").is_empty());
        assert_eq!(s.server.uids("Trash"), [1]);
    }
}

#[tokio::test]
async fn a_failed_store_after_copy_never_returns_a_duplicate_from_trash() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "keep", "x@example.com", 1);
    s.sync().await;
    s.server.without_move(true);
    s.server.refuse_store_after_copy_as_mail_arrives("late", "x@example.com");
    let err = s.pool().delete_folder(folder_id(&s, "Work")).await.unwrap_err();
    assert!(err.to_string().contains("Trash"), "{err}");
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids("Trash"), [1]);
}

#[tokio::test]
async fn losing_the_connection_after_rename_restores_the_original_folder_and_rules() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    for offline in [false, true] {
        let s = setup();
        s.server.add_folder("Work", None);
        s.server.deliver("Work", "keep", "x@example.com", 1);
        s.sync().await;
        let work = folder_id(&s, "Work");
        let rule = Rule {
            id: None,
            account: s.account.id,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        };
        let saved = s.store.save_rule(&rule).unwrap();
        let pool = s.pool();
        if !offline {
            pool.refresh_folders(s.account.id, &[work], &SyncOptions::default()).await.unwrap();
        }
        s.server.disconnect_after_rename(offline);
        assert!(pool.delete_folder_confirmed(work, true).await.is_err());
        if offline {
            assert!(!s.server.has_folder("Work"));
            let pending = s.store.pending_folder_renames(s.account.id).unwrap();
            assert_eq!(pending.len(), 1);
            s.server.deliver(&pending[0].1, "late", "x@example.com", 2);
            s.server.unreachable(false);
        } else {
            assert!(s.server.has_folder("Work"), "restored on reconnect");
        }
        drop(pool);
        s.sync().await;
        assert_eq!(folder_paths(&s), ["INBOX", "Sent", "Work"]);
        assert_eq!(folder_id(&s, "Work"), work);
        assert_eq!(s.server.uids("Work").len(), if offline { 2 } else { 1 });
        assert_eq!(s.store.rules(s.account.id).unwrap()[0].id, Some(saved));
        assert!(s.store.pending_folder_renames(s.account.id).unwrap().is_empty());
    }
}

async fn interrupt_removal(s: &Setup) -> (rustle_domain::FolderId, String) {
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "original", "x@example.com", 1);
    s.sync().await;
    let work = folder_id(s, "Work");
    s.server.disconnect_after_rename(true);
    assert!(s.pool().delete_folder_confirmed(work, true).await.is_err());
    let temporary = s.store.pending_folder_renames(s.account.id).unwrap().remove(0).1;
    s.server.unreachable(false);
    s.server.fail_folder(Some(&temporary));
    (work, temporary)
}

#[tokio::test]
async fn a_refused_recovery_keeps_syncing_and_protects_both_folder_names() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = setup();
    let (work, temporary) = interrupt_removal(&s).await;
    let original = s.store.list_messages(work, 10, 0).unwrap().remove(0);
    s.store.save_body(original.id, b"saved").unwrap();
    let rule = Rule {
        id: None,
        account: s.account.id,
        field: RuleField::Subject,
        contains: "plan".into(),
        action: RuleAction::Move(work),
        enabled: true,
    };
    let saved = s.store.save_rule(&rule).unwrap();
    s.server.add_folder("New", None);
    s.server.deliver("New", "new folder", "x@example.com", 2);
    for bad in [false, true] {
        s.server.fail_as_not_understood(bad);
        s.server.deliver("INBOX", "arrived", "x@example.com", 3);
        let report = s.sync().await;
        assert_eq!(report.folder_errors.len(), 1);
        assert_eq!(report.folder_errors[0].0, "Work");
        assert_eq!(report.new_mail.len(), 1);
        assert_eq!(s.store.count_messages(folder_id(&s, "New")).unwrap(), 1);
        assert_eq!(folder_paths(&s), ["INBOX", "New", "Sent", "Work"]);
        assert_eq!(folder_id(&s, "Work"), work);
        assert_eq!(s.store.pending_folder_renames(s.account.id).unwrap().len(), 1);
        // The original name can be taken between failed recovery attempts.
        s.server.add_folder("Work", None);
        s.server.reset_uid_validity("Work");
    }
    let report = s.pool().refresh_folders(s.account.id, &[work], &SyncOptions::default()).await.unwrap();
    assert_eq!(report.folder_errors.len(), 1);
    assert!(s.store.get_body(original.id).unwrap().is_some());
    s.server.fail_folder(None);
    s.sync().await;
    assert_eq!(folder_id(&s, &temporary), work);
    assert_ne!(folder_id(&s, "Work"), work);
    assert!(s.store.get_body(original.id).unwrap().is_some());
    assert_eq!(s.store.rules(s.account.id).unwrap()[0].id, Some(saved));
    assert!(s.store.pending_folder_renames(s.account.id).unwrap().is_empty());
}

#[tokio::test]
async fn a_deferred_recovery_does_not_block_an_explicit_server_change() {
    let s = setup();
    let (_, temporary) = interrupt_removal(&s).await;
    let account = s.account.id;
    let mut imap = s.account.config.imap.clone();
    imap.host = "new.example.org".into();
    let switch = || s.store.set_servers(account, &imap, &s.account.config.smtp);
    assert!(switch().is_err(), "recovery has not inspected the old server yet");
    assert_eq!(s.sync().await.folder_errors.len(), 1);
    switch().unwrap();
    assert!(s.store.pending_folder_renames(account).unwrap().is_empty());
    assert!(s.store.list_folders(account).unwrap().is_empty());
    assert_eq!(s.server.uids(&temporary), [1]);
}

#[tokio::test]
async fn recovery_keeps_a_reused_name_separate_from_the_original_mailbox() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "original", "x@example.com", 1);
    s.sync().await;
    let work = folder_id(&s, "Work");
    s.server.disconnect_after_rename(true);
    assert!(s.pool().delete_folder_confirmed(work, true).await.is_err());
    let temporary = s.store.pending_folder_renames(s.account.id).unwrap().remove(0).1;
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "replacement", "x@example.com", 2);
    s.server.unreachable(false);
    s.sync().await;
    assert_ne!(folder_id(&s, "Work"), work);
    assert_eq!(folder_id(&s, &temporary), work);
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids(&temporary), [1]);
}

#[tokio::test]
async fn recovery_never_renames_a_replacement_at_the_temporary_path() {
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let work = folder_id(&s, "Work");
    s.server.disconnect_after_rename(true);
    assert!(s.pool().delete_folder_confirmed(work, true).await.is_err());
    let temporary = s.store.pending_folder_renames(s.account.id).unwrap().remove(0).1;
    s.server.reset_uid_validity(&temporary);
    s.server.deliver(&temporary, "replacement", "x@example.com", 1);
    s.server.unreachable(false);
    s.sync().await;
    assert!(!s.server.has_folder("Work"));
    assert_eq!(s.server.uids(&temporary), [1]);
}

#[test]
fn a_confirmed_create_survives_losing_the_first_examine_and_is_refreshed() {
    let s = setup();
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    rt.block_on(s.sync());
    s.server.lose_connection_on("Work", 1);
    let handle = folder_engine(&s);
    let account = s.account.id;
    handle.send(Command::CreateFolder { account, parent: None, name: "Work".into() });
    let events = events_until(&handle, |e| matches!(e, Event::FoldersRefreshed { .. }));
    let folder = folder_id(&s, "Work");
    let edit = rustle_engine::FolderEdit::Created { folder, name: "Work".into() };
    assert_eq!(events[0], Event::FolderEdited { account, edit });
    assert!(s.store.folder(folder).unwrap().uid_validity.is_some());
    assert!(s.server.has_folder("Work"));
    handle.shutdown();
}

#[tokio::test]
async fn an_unreadable_new_folder_is_visible_but_has_no_trusted_generation() {
    let s = setup();
    s.sync().await;
    s.server.fail_folder(Some("Work"));
    let pool = s.pool();
    let edit = pool.create_folder(s.account.id, None, "Work").await.unwrap();
    let folder = folder_id(&s, "Work");
    assert_eq!(edit, rustle_engine::FolderEdit::Created { folder, name: "Work".into() });
    assert_eq!(s.store.folder(folder).unwrap().uid_validity, None);
    s.server.fail_folder(None);
    assert!(pool.delete_folder_confirmed(folder, true).await.is_err());
    s.sync().await;
    assert_eq!(folder_id(&s, "Work"), folder);
    assert!(s.store.folder(folder).unwrap().uid_validity.is_some());
}

#[tokio::test]
async fn deleting_a_nonempty_folder_without_a_safe_move_stops_before_rename() {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Work", None);
    s.server.add_folder("Empty", None);
    s.server.without_move(true);
    s.server.without_uidplus(true);
    s.sync().await;
    // The local count still says zero. The server's contents decide.
    s.server.deliver("Work", "keep", "x@example.com", 1);
    let pool = s.pool();
    let work = folder_id(&s, "Work");
    let err = pool.delete_folder(work).await.unwrap_err().to_string();
    assert!(err.contains("MOVE or UIDPLUS"), "{err}");
    assert_eq!(s.server.rename_count(), 0, "even a reverted rename can change subscriptions");
    assert!(s.store.pending_folder_renames(s.account.id).unwrap().is_empty());
    assert_eq!(s.server.uids("Work"), [1]);
    assert!(s.server.uids("Trash").is_empty());

    pool.delete_folder(folder_id(&s, "Empty")).await.unwrap();
    assert!(!s.server.has_folder("Empty"));
    s.server.without_uidplus(false);
    pool.delete_folder(work).await.unwrap();
    assert_eq!(s.server.uids("Trash"), [1]);
}

#[tokio::test]
async fn an_unverified_rename_cannot_redirect_a_rule_or_a_manual_move() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = setup();
    let (work, temporary) = interrupt_removal(&s).await;
    s.store
        .save_rule(&Rule {
            id: None,
            account: s.account.id,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        })
        .unwrap();
    // Another client reused the old name before the temporary mailbox could be verified.
    s.server.add_folder("Work", None);
    s.server.deliver("Work", "replacement", "x@example.com", 2);
    let uid = s.server.deliver("INBOX", "plan", "friend@example.com", 3);
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    let pool = s.pool();
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail).await;
    assert_eq!(notices.len(), 1);
    assert!(rules.moved.is_empty());
    let inbox = s.inbox().id;
    let manual = rustle_engine::rules::on_folder(&s.store, &pool, inbox).await.unwrap();
    assert!(manual.moved.is_empty());
    assert!(pool.move_messages(&[notices[0].message], work).await.is_err());
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids(&temporary), [1]);

    s.server.fail_folder(None);
    s.sync().await;
    assert_eq!(folder_id(&s, &temporary), work);
    let manual = rustle_engine::rules::on_folder(&s.store, &pool, inbox).await.unwrap();
    assert_eq!(manual.moved, [notices[0].message]);
    assert_eq!(s.server.uids("Work"), [1]);
    assert_eq!(s.server.uids(&temporary), [1, 2]);
}

#[tokio::test]
async fn renaming_a_parent_preserves_child_recovery_and_rule_protection_across_restart() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("child-recovery.db");
    let key = rustle_storage::DbKey::generate().unwrap();
    let mut s = setup();
    s.store = Store::open(&path, &key).unwrap();
    let account = s.account.id;
    assert_eq!(s.store.insert_account(&s.account.config).unwrap(), account);
    s.server.add_folder("P", None);
    s.server.add_folder("P/Work", None);
    s.server.deliver("P/Work", "original", "x@example.com", 1);
    s.sync().await;
    let parent = folder_id(&s, "P");
    let work = folder_id(&s, "P/Work");
    s.store
        .save_rule(&Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        })
        .unwrap();

    s.server.disconnect_after_rename(true);
    assert!(s.pool().delete_folder_confirmed(work, true).await.is_err());
    let temporary = s.store.pending_folder_renames(account).unwrap().remove(0).1;
    s.server.unreachable(false);
    s.server.fail_folder(Some(&temporary));
    assert_eq!(s.sync().await.folder_errors.len(), 1);
    s.server.add_folder("P/Work", None);
    // Even a matching UIDVALIDITY at the reused path cannot bypass recovery.
    assert!(s.pool().rename_folder(work, "Other").await.is_err());
    s.server.reset_uid_validity("P/Work");
    s.server.deliver("P/Work", "replacement", "x@example.com", 2);
    s.pool().rename_folder(parent, "Q").await.unwrap();
    let renamed = temporary.replacen("P/", "Q/", 1);
    assert!(s.server.has_folder(&renamed));
    s.server.fail_folder(Some(&renamed));

    drop(s.store);
    s.store = Store::open(&path, &key).unwrap();
    assert_eq!(s.store.pending_folder_renames(account).unwrap(), [(work, renamed.clone())]);
    let uid = s.server.deliver("INBOX", "plan", "friend@example.com", 3);
    let report = s.sync().await;
    assert_eq!(report.folder_errors.len(), 1);
    let pool = s.pool();
    let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, account, report.new_mail).await;
    assert!(rules.moved.is_empty());
    assert_eq!(notices.len(), 1);
    assert!(pool.move_messages(&[notices[0].message], work).await.is_err());
    assert_eq!(s.server.uids("INBOX"), [uid]);
    assert_eq!(s.server.uids("Q/Work"), [1]);

    s.server.fail_folder(None);
    assert!(s.sync().await.folder_errors.is_empty());
    assert_eq!(folder_id(&s, &renamed), work);
    assert_ne!(folder_id(&s, "Q/Work"), work);
    assert_eq!(s.store.rules(account).unwrap()[0].action, RuleAction::Move(work));
    assert!(s.store.pending_folder_renames(account).unwrap().is_empty());
}

#[tokio::test]
async fn losing_the_temporary_folder_never_redirects_old_moves_to_a_replacement() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    for disappeared in [true, false] {
        let s = setup();
        let (work, temporary) = interrupt_removal(&s).await;
        let account = s.account.id;
        let rule = Rule {
            id: None,
            account,
            field: RuleField::Subject,
            contains: "plan".into(),
            action: RuleAction::Move(work),
            enabled: true,
        };
        let saved = s.store.save_rule(&rule).unwrap();
        assert_eq!(s.sync().await.folder_errors.len(), 1);
        if disappeared {
            s.server.remove_folder(&temporary);
        } else {
            s.server.reset_uid_validity(&temporary);
        }
        s.server.add_folder("Work", None);
        s.server.reset_uid_validity("Work");
        s.server.deliver("Work", "replacement", "x@example.com", 2);

        // A refusal at the old name is inconclusive. Keep the cached mail and the rule.
        s.server.fail_folder(Some("Work"));
        assert_eq!(s.sync().await.folder_errors.len(), 1);
        assert_eq!(s.store.count_messages(work).unwrap(), 1);
        assert_eq!(s.store.rules(account).unwrap()[0].action, RuleAction::Move(work));
        assert_eq!(s.store.pending_folder_renames(account).unwrap().len(), 1);

        s.server.fail_folder(None);
        let uid = s.server.deliver("INBOX", "plan", "friend@example.com", 3);
        let report = s.sync().await;
        assert!(report.folder_errors.is_empty());
        assert_ne!(folder_id(&s, "Work"), work);
        assert!(s.store.pending_folder_renames(account).unwrap().is_empty());
        let paused = &s.store.rules(account).unwrap()[0];
        assert_eq!(paused.id, Some(saved));
        assert_eq!(paused.action, RuleAction::DetachedMove);
        assert!(!paused.enabled);
        assert_eq!(s.store.detached_move_paths(account).unwrap()[&saved], "Work");

        let pool = s.pool();
        let (notices, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, account, report.new_mail).await;
        assert!(rules.moved.is_empty());
        assert_eq!(notices.len(), 1);
        assert!(pool.move_messages(&[notices[0].message], work).await.is_err());
        assert_eq!(s.server.uids("INBOX"), [uid]);
        assert_eq!(s.server.uids("Work"), [1]);
        if !disappeared {
            assert_eq!(s.server.uids(&temporary), [1]);
        }
    }
}

#[tokio::test]
async fn a_new_archive_at_the_old_name_syncs_without_inheriting_move_rules() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = setup();
    let (work, temporary) = interrupt_removal(&s).await;
    let account = s.account.id;
    let rule = Rule {
        id: None,
        account,
        field: RuleField::Subject,
        contains: "plan".into(),
        action: RuleAction::Move(work),
        enabled: true,
    };
    s.store.save_rule(&rule).unwrap();
    assert_eq!(s.sync().await.folder_errors.len(), 1);
    s.server.remove_folder(&temporary);
    s.server.fail_folder(None);
    s.server.add_folder("Work", Some(FolderRole::Archive));
    s.server.reset_uid_validity("Work");
    s.server.deliver("Work", "replacement", "x@example.com", 2);

    assert!(s.sync().await.folder_errors.is_empty());
    let archive = folder_id(&s, "Work");
    assert_ne!(archive, work);
    assert_eq!(s.store.folder(archive).unwrap().role, Some(FolderRole::Archive));
    assert_eq!(s.store.list_messages(archive, 1, 0).unwrap()[0].subject, "replacement");
    assert!(s.store.pending_folder_renames(account).unwrap().is_empty());
    let paused = &s.store.rules(account).unwrap()[0];
    assert_eq!(paused.action, RuleAction::DetachedMove);
    assert!(!paused.enabled);

    s.server.deliver("Work", "more", "x@example.com", 3);
    let report = s.pool().refresh_folders(account, &[archive], &SyncOptions::default()).await.unwrap();
    assert!(report.folder_errors.is_empty());
    assert_eq!(s.store.count_messages(archive).unwrap(), 2);
}

#[tokio::test]
async fn an_already_restored_folder_keeps_its_id_and_move_rules() {
    use rustle_domain::{Rule, RuleAction, RuleField};
    let s = setup();
    s.server.add_folder("Work", None);
    s.sync().await;
    let work = folder_id(&s, "Work");
    let rule = Rule {
        id: None,
        account: s.account.id,
        field: RuleField::Subject,
        contains: "plan".into(),
        action: RuleAction::Move(work),
        enabled: true,
    };
    s.store.save_rule(&rule).unwrap();
    // The server restored Work, but its reply never reached the local store.
    let folder = s.store.folder(work).unwrap();
    s.store.begin_folder_rename(&folder, "Work-Rustle-1").unwrap();
    s.store.set_rename_deferred(work, "Work-Rustle-1", true).unwrap();
    s.server.deliver("INBOX", "plan", "friend@example.com", 3);
    let report = s.sync().await;
    assert!(report.folder_errors.is_empty());
    assert_eq!(folder_id(&s, "Work"), work);
    assert!(s.store.pending_folder_renames(s.account.id).unwrap().is_empty());
    let pool = s.pool();
    let (_, rules) = rustle_engine::rules::on_new_mail(&s.store, &pool, s.account.id, report.new_mail).await;
    assert_eq!(rules.moved.len(), 1);
    assert_eq!(s.server.uids("Work"), [1]);
}
