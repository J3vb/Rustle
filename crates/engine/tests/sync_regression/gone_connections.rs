//! Moves, deletes, Empty and New folder on a pooled connection that died or went stale
//! while it waited: a new login does the work at the first click. Once a MOVE or COPY
//! went out it is never sent again (see `SessionPool::run_until_sent`).

use super::*;
use rustle_accounts::CredentialSource;
use rustle_engine::MailBackend;
use rustle_engine::sync::sync_account_kept;

/// How the pooled connection is lost between two clicks.
#[derive(Clone, Copy, Debug)]
enum Gone {
    /// The server closed it a moment after its last use: too soon to be asked "are you there".
    Dropped,
    /// It sat unused and went stale: it still answers "are you there", and says BAD
    /// to opening a folder.
    Stale,
}

async fn lose(s: &Setup, gone: Gone) {
    match gone {
        Gone::Dropped => s.server.drop_connections(),
        Gone::Stale => {
            tokio::time::advance(Duration::from_secs(120)).await;
            s.server.sessions_go_stale();
        }
    }
}

fn mailbox() -> Setup {
    let s = setup();
    s.server.add_folder("Trash", Some(FolderRole::Trash));
    s.server.add_folder("Archive", None);
    for (date, subject) in ["A", "B", "C"].into_iter().enumerate() {
        s.server.deliver("INBOX", subject, "a@example.org", date as i64);
    }
    s.server.deliver("Trash", "Old", "a@example.org", 9);
    s.server.deliver("Trash", "Older", "a@example.org", 8);
    s
}

/// Review 22 Dec 2026 (C3): since 0.3.1 these actions no longer tried once more on a new
/// login. After the app sat idle the first Delete said "Could not move or delete" and
/// the mail came back; a second click worked.
#[tokio::test(start_paused = true)]
async fn moves_and_deletes_work_at_the_first_click_on_a_connection_that_is_gone() {
    for gone in [Gone::Dropped, Gone::Stale] {
        let s = mailbox();
        s.sync().await;
        let (account, pool) = (s.account.id, s.pool());
        let (trash, archive) = (folder_id(&s, "Trash"), folder_id(&s, "Archive"));
        let mut inbox = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
        inbox.sort_by_key(|m| m.uid);
        let old = s.store.list_messages(trash, 10, 0).unwrap().into_iter().find(|m| m.subject == "Old").unwrap();
        // The pool keeps the connection this used.
        pool.fetch_body(inbox[2].id).await.unwrap();
        let mut logins = s.server.connect_count();
        let mut one_new_login = |what: &str| {
            logins += 1;
            assert_eq!(s.server.connect_count(), logins, "{gone:?}, {what}: one new login");
        };

        lose(&s, gone).await;
        pool.delete_messages(&[inbox[0].id]).await.unwrap();
        assert_eq!(s.server.uids("Trash").len(), 3, "{gone:?}: deleted to Trash");
        one_new_login("delete");

        lose(&s, gone).await;
        pool.move_messages(&[inbox[1].id], archive).await.unwrap();
        assert_eq!(s.server.uids("Archive").len(), 1, "{gone:?}: moved");
        one_new_login("move");

        lose(&s, gone).await;
        pool.delete_confirmed(&[old.id], true).await.unwrap();
        assert_eq!(s.server.uids("Trash").len(), 2, "{gone:?}: deleted for good");
        one_new_login("delete for good");

        lose(&s, gone).await;
        assert_eq!(pool.empty_folder(trash).await.unwrap(), (account, 2), "{gone:?}");
        assert!(s.server.uids("Trash").is_empty(), "{gone:?}: emptied");
        one_new_login("empty");

        lose(&s, gone).await;
        pool.create_folder(account, None, "Projects").await.unwrap();
        assert!(s.server.has_folder("Projects"), "{gone:?}: made");
        one_new_login("new folder");
        assert_eq!(s.server.uids("INBOX").len(), 1, "{gone:?}: the third mail was not touched");
    }
}

/// The other half: an answer lost after the COPY went out is not a reason to send it
/// again. A second COPY would leave two copies in the destination.
#[tokio::test]
async fn a_copy_whose_answer_was_lost_is_not_sent_again_on_a_new_login() {
    let s = mailbox();
    s.server.without_move(true);
    s.sync().await;
    let pool = s.pool();
    let mail = s.first_inbox_message();
    pool.fetch_body(mail.id).await.unwrap();
    s.server.lose_answer_of_next_copy();
    let logins = s.server.connect_count();
    let error = pool.move_messages(&[mail.id], folder_id(&s, "Archive")).await.unwrap_err();
    assert!(error.connection_lost(), "{error}");
    assert_eq!(s.server.uids("Archive").len(), 1, "one copy");
    assert_eq!(s.server.connect_count(), logins, "no second try");
}

/// A new login that fails as well ends the action: one extra try, not more.
#[tokio::test]
async fn a_delete_gives_up_after_one_new_login() {
    let s = mailbox();
    s.sync().await;
    let pool = s.pool();
    let mail = s.first_inbox_message();
    pool.fetch_body(mail.id).await.unwrap();
    s.server.lose_connection_on("INBOX", 5);
    let logins = s.server.connect_count();
    let error = pool.delete_messages(&[mail.id]).await.unwrap_err();
    assert!(error.connection_lost(), "{error}");
    assert_eq!(s.server.connect_count(), logins + 1);
    assert_eq!(s.server.uids("INBOX").len(), 3, "nothing left the Inbox");
    assert_eq!(s.store.count_messages(s.inbox().id).unwrap(), 3, "and the list shows it again");
}

/// Review 23 Dec 2026 (ES-3): the timed sync kept a connection that had gone stale, for
/// ever: it answers NOOP, and says BAD to every folder. Only a restart helped.
#[tokio::test]
async fn a_stale_connection_is_not_kept_for_the_next_timed_sync() {
    let s = mailbox();
    let creds = s.creds.credentials(&s.account).await.unwrap();
    let session = s.server.connect(&s.account, &creds).await.unwrap();
    let opts = SyncOptions::default();
    let sync = async |kept| sync_account_kept(&s.store, &s.server, s.creds.as_ref(), &s.account, &opts, kept).await;
    let (first, kept) = sync(Some(session)).await;
    first.unwrap();

    s.server.sessions_go_stale();
    s.server.deliver("Archive", "New in Archive", "a@example.org", 300);
    let (stale, kept) = sync(kept).await;
    assert!(!stale.unwrap().folder_errors.is_empty());
    assert!(kept.is_none(), "not kept");
    let (next, _) = sync(kept).await;
    assert!(next.unwrap().folder_errors.is_empty());
    assert_eq!(s.store.visible_mail_ids(folder_id(&s, "Archive")).unwrap().len(), 1);
}
