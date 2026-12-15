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
