//! Colour tags: set here and on the server, and read back by the sync.

use super::mail_rules::quiet_engine;
use super::*;

/// A tag set in Rustle lands on the server and stays when another flag changes;
/// a tag set elsewhere (another client, Gmail on the web) comes in with the sync.
#[test]
fn tags_go_to_the_server_and_come_back_from_it() {
    let s = setup();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let uid = s.server.deliver("INBOX", "Trip", "anna@example.com", 100);
    let other = s.server.deliver("INBOX", "Bill", "bank@example.com", 200);
    rt.block_on(s.sync());
    let m = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.uid == uid).unwrap();
    let handle = quiet_engine(&s);
    handle.send(Command::SetFlags {
        message: m.id,
        change: rustle_engine::FlagChange { tag: Some((8, true)), ..Default::default() },
    });
    events_until(&handle, |e| matches!(e, Event::FlagsUpdated { .. }));
    assert!(s.server.flags("INBOX", uid).unwrap().has_tag(8), "Travel is on the server");
    handle.send(Command::SetFlags {
        message: m.id,
        change: rustle_engine::FlagChange { seen: Some(true), ..Default::default() },
    });
    events_until(&handle, |e| matches!(e, Event::FlagsUpdated { .. }));
    let on_server = s.server.flags("INBOX", uid).unwrap();
    assert!(on_server.seen && on_server.has_tag(8), "reading it kept the tag");
    handle.shutdown();

    s.server.set_flags("INBOX", other, Flags::default().with_tag(7, true));
    rt.block_on(s.sync());
    let bill = s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().find(|m| m.uid == other).unwrap();
    assert!(bill.flags.has_tag(7), "Money came in from the server");
    assert_eq!(Flags::from_bits(bill.flags.to_bits()), bill.flags);
}

/// Review: on a server without CONDSTORE, a folder where no mail came or went only
/// asked for unread and flagged, so a tag set or taken off elsewhere never came in.
#[tokio::test]
async fn without_modseq_tags_set_elsewhere_still_come_in() {
    let s = setup();
    s.server.without_modseq(true);
    let a = s.server.deliver("INBOX", "A", "a@example.com", 100);
    let b = s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.server.set_flags("INBOX", b, Flags::default().with_tag(1, true));
    s.sync().await;
    s.server.take_sync_work();

    s.server.set_flags("INBOX", a, Flags::default().with_tag(4, true));
    s.server.set_flags("INBOX", b, Flags::default());
    let r = s.sync().await;
    assert_eq!(r.unchanged_folders, 2, "no mail came or went");
    let (_, flag_fetches, _) = s.server.take_sync_work();
    assert_eq!(flag_fetches, 1, "one fetch, for the tagged mail only");
    let msgs = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    let tags = |uid: u32| msgs.iter().find(|m| m.uid == uid).unwrap().flags.tags;
    assert_eq!(tags(a), 1 << 4, "Later came in");
    assert_eq!(tags(b), 0, "Work went away");
}

/// Merge with main's flag queue: a tag change that failed takes back only its own tag;
/// another tag set in the meantime stays.
#[test]
fn a_failed_tag_change_takes_back_only_its_own_tag() {
    let s = setup();
    let rt = tokio::runtime::Runtime::new().unwrap();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(30)));
    s.server.fail_actions(true);
    let work = rustle_engine::FlagChange { tag: Some((1, true)), ..Default::default() };
    let travel_arrives = async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = s.store.message_flags(m.id).unwrap();
        s.store.set_message_flags(m.id, now.with_tag(8, true)).unwrap();
    };
    let (failed, ()) = rt.block_on(async { tokio::join!(pool.set_flags(m.id, work), travel_arrives) });
    assert!(failed.is_err());
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(!flags.has_tag(1) && flags.has_tag(8), "Work taken back, Travel stays: {flags:?}");
}

/// Two tags, one right after the other: both stay, here and on the server.
#[test]
fn two_quick_tag_changes_on_one_mail_both_stay() {
    let s = setup();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let uid = s.server.deliver("INBOX", "A", "a@example.com", 100);
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let pool = s.pool();
    s.server.slow_open(Some(Duration::from_millis(20)));
    let work = rustle_engine::FlagChange { tag: Some((1, true)), ..Default::default() };
    let later = rustle_engine::FlagChange { tag: Some((4, true)), ..Default::default() };
    let (a, b) = rt.block_on(async { tokio::join!(pool.set_flags(m.id, work), pool.set_flags(m.id, later)) });
    a.unwrap();
    b.unwrap();
    let flags = s.store.message_flags(m.id).unwrap();
    assert!(flags.has_tag(1) && flags.has_tag(4), "{flags:?}");
    let server = s.server.flags("INBOX", uid).unwrap();
    assert!(server.has_tag(1) && server.has_tag(4), "{server:?}");
}

/// Every flag is read again from the server, a minute and more after the last change here.
fn a_later_full_look() -> SyncOptions {
    SyncOptions { skip_unchanged: false, local_flags_seconds: 0, ..Default::default() }
}

fn tag_change(tag: u8, on: bool) -> rustle_engine::FlagChange {
    rustle_engine::FlagChange { tag: Some((tag, on)), ..Default::default() }
}

/// The tags shown for the only mail in `folder`.
fn tags_in(s: &Setup, folder: &str) -> u16 {
    let mails = s.store.list_messages(folder_id(s, folder), 10, 0).unwrap();
    assert_eq!(mails.len(), 1, "one mail in {folder}");
    mails[0].flags.tags
}

/// WILD-1: Outlook keeps no keywords (no `\*` in PERMANENTFLAGS), and the next sync
/// took the server's "no tag" as the truth: every colour tag vanished within minutes.
#[tokio::test]
async fn wild1_a_tag_the_server_cannot_keep_stays_on_this_pc() {
    let s = setup();
    s.server.without_keywords(true);
    s.server.deliver("INBOX", "Plan", "anna@example.com", 100);
    s.sync().await;
    let pool = s.pool();
    let m = s.first_inbox_message();
    pool.set_flags(m.id, tag_change(1, true)).await.unwrap();
    assert_eq!(s.server.keyword_stores(), 0, "nothing is sent that the server would drop");

    s.sync_with(&a_later_full_look()).await;
    assert_eq!(tags_in(&s, "INBOX"), 1 << 1, "flag sync");
    assert_eq!(s.store.search("tag:work", 10).unwrap().len(), 1, "search by tag finds it");
    let quiet = s.sync_with(&a_later_full_look()).await;
    assert_eq!(quiet.flag_changes, 0, "a kept tag is not a change");

    s.server.reset_uid_validity("INBOX");
    s.sync_with(&a_later_full_look()).await;
    assert_eq!(tags_in(&s, "INBOX"), 1 << 1, "the folder read all over again");

    // Read and unread are still the server's.
    let uid = s.server.uids("INBOX")[0];
    s.server.set_flags("INBOX", uid, Flags { seen: true, flagged: true, ..Default::default() });
    s.sync_with(&a_later_full_look()).await;
    let flags = s.first_inbox_message().flags;
    assert!(flags.seen && flags.flagged && flags.has_tag(1), "{flags:?}");
}

/// WILD-1: the mail moved to another folder keeps its tags, and a tag taken off stays off.
#[tokio::test]
async fn wild1_a_tag_kept_here_moves_with_the_mail_and_can_be_taken_off() {
    let s = setup();
    s.server.without_keywords(true);
    s.server.add_folder("Archive", Some(FolderRole::Archive));
    s.server.deliver("INBOX", "Plan", "anna@example.com", 100);
    s.server.deliver_without_id("INBOX", "No id", "bank@example.com", 200);
    s.sync().await;
    let pool = s.pool();
    let ids: Vec<_> = s.store.list_messages(s.inbox().id, 10, 0).unwrap().iter().map(|m| m.id).collect();
    // Many at once, the way a selection is tagged.
    assert!(pool.set_flags_many(&ids, tag_change(1, true)).await.error.is_none());
    assert!(pool.set_flags_many(&ids, tag_change(8, true)).await.error.is_none());
    pool.move_messages(&ids, folder_id(&s, "Archive")).await.unwrap();
    s.sync_with(&a_later_full_look()).await;
    let archived = s.store.list_messages(folder_id(&s, "Archive"), 10, 0).unwrap();
    assert_eq!(archived.iter().map(|m| m.flags.tags).collect::<Vec<_>>(), [1 << 1 | 1 << 8; 2]);

    for m in &archived {
        pool.set_flags(m.id, tag_change(1, false)).await.unwrap();
    }
    let ids: Vec<_> = archived.iter().map(|m| m.id).collect();
    pool.move_messages(&ids, folder_id(&s, "INBOX")).await.unwrap();
    s.sync_with(&a_later_full_look()).await;
    let back = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    assert_eq!(back.iter().map(|m| m.flags.tags).collect::<Vec<_>>(), [1 << 8; 2], "Work stays off");

    assert!(
        pool.set_flags_many(&back.iter().map(|m| m.id).collect::<Vec<_>>(), tag_change(8, false)).await.error.is_none()
    );
    s.server.reset_uid_validity("INBOX");
    s.sync_with(&a_later_full_look()).await;
    let gone = s.store.list_messages(s.inbox().id, 10, 0).unwrap();
    assert!(gone.iter().all(|m| m.flags.tags == 0), "a tag taken off does not come back");
    assert_eq!(s.server.keyword_stores(), 0);
}

/// WILD-1: the kept tags are on disk, so they are there after a restart too.
#[tokio::test]
async fn wild1_a_tag_kept_here_is_there_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tags.db");
    let key = rustle_storage::DbKey::generate().unwrap();
    let mut s = setup();
    s.store = Store::open(&path, &key).unwrap();
    assert_eq!(s.store.insert_account(&s.account.config).unwrap(), s.account.id);
    s.server.without_keywords(true);
    s.server.deliver("INBOX", "Plan", "anna@example.com", 100);
    s.sync().await;
    s.pool().set_flags(s.first_inbox_message().id, tag_change(4, true)).await.unwrap();

    s.store = Store::open(&path, &key).unwrap();
    s.server.reset_uid_validity("INBOX");
    s.sync_with(&a_later_full_look()).await;
    assert_eq!(tags_in(&s, "INBOX"), 1 << 4);
}

/// A server without a change counter and an Inbox too big to read all flags at once.
/// The mail with the lowest UID, returned, is tagged Work here.
async fn big_folder_with_a_tag_here(s: &Setup) -> u32 {
    s.server.without_modseq(true);
    for n in 0..501 {
        s.server.deliver("INBOX", &format!("m{n}"), "a@example.com", 100 + n);
    }
    let tagged = s.server.uids("INBOX")[0];
    s.server.set_flags("INBOX", tagged, Flags::default().with_tag(1, true));
    s.sync().await;
    tagged
}

fn tags_of(s: &Setup, uid: u32) -> u16 {
    s.store.list_messages(s.inbox().id, 1000, 0).unwrap().iter().find(|m| m.uid == uid).unwrap().flags.tags
}

fn exchange_bad() -> rustle_engine::EngineError {
    rustle_engine::EngineError::NotUnderstood("BAD Command Argument Error. 11".into())
}

fn a_plain_no() -> rustle_engine::EngineError {
    rustle_engine::EngineError::Server("NO SEARCH failed".into())
}

/// SERVERS-1: Exchange says BAD to the search for colour tags, and that failed the whole
/// Inbox at every sync. A refused search means nothing was found, no more than that.
#[tokio::test]
async fn servers1_a_refused_tag_search_does_not_fail_the_folder() {
    for refusal in [exchange_bad as fn() -> rustle_engine::EngineError, a_plain_no] {
        let s = setup();
        let tagged = big_folder_with_a_tag_here(&s).await;
        s.server.fail_tag_search(Some(refusal));
        let other = s.server.uids("INBOX")[1];
        s.server.set_flags("INBOX", other, Flags { flagged: true, ..Default::default() });
        for _ in 0..2 {
            let report = s.sync().await;
            assert_eq!(report.folder_errors, Vec::<(String, String)>::new(), "{}", refusal());
        }
        assert_eq!(tags_of(&s, tagged), 1 << 1, "the tag on the server is not wiped");
        let flagged = s.store.list_messages(s.inbox().id, 1000, 0).unwrap().iter().any(|m| m.flags.flagged);
        assert!(flagged, "the rest of the sync still happens");

        // The mail tagged here is still read: its tag taken off elsewhere goes.
        s.server.set_flags("INBOX", tagged, Flags::default());
        s.sync().await;
        assert_eq!(tags_of(&s, tagged), 0);
    }
}

/// SERVERS-1: a connection that drops during that search is still an error.
#[tokio::test]
async fn servers1_a_lost_connection_during_the_tag_search_is_still_an_error() {
    let s = setup();
    big_folder_with_a_tag_here(&s).await;
    s.server.fail_tag_search(Some(|| rustle_engine::EngineError::Lost("connection closed by server".into())));
    let report = s.sync().await;
    assert!(report.folder_errors.iter().any(|(path, _)| path == "INBOX"), "the lost connection is reported");
}
