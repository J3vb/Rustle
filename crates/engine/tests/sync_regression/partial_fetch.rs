//! Regression tests for a server that answers only part of a header fetch.

use super::*;

/// Review: a server that answers part of a fetch (and says NO for the rest) is kept as a
/// partial answer. The sync then stored the folder's mark, and the mail that did not come
/// stayed away until something else in the folder changed.
#[tokio::test]
async fn mail_left_out_of_a_fetch_is_asked_for_again_at_the_next_sync() {
    let s = setup();
    s.server.deliver("INBOX", "A", "a@example.com", 100);
    let b = s.server.deliver("INBOX", "B", "a@example.com", 200);
    s.sync().await;
    s.server.withhold_header(Some(b));
    s.server.deliver("INBOX", "C", "a@example.com", 300);
    let c = s.server.deliver("INBOX", "D", "a@example.com", 400);
    s.server.withhold_header(Some(c));
    s.sync().await;
    let subjects = |s: &Setup| -> Vec<String> {
        let mut v: Vec<_> =
            s.store.list_messages(s.inbox().id, 10, 0).unwrap().into_iter().map(|m| m.subject).collect();
        v.sort();
        v
    };
    assert_eq!(subjects(&s), ["A", "B", "C"]);
    s.server.withhold_header(None);
    s.sync().await;
    assert_eq!(subjects(&s), ["A", "B", "C", "D"], "the folder did not change, D is asked for again");
}
