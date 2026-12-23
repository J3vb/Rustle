//! A web calendar that stops downloading is noticed (review 23 Dec 2026, CAL-5).

use rustle_engine::webcal::{REFRESH_SECS, STALE_FAILURES, STALE_SECS, refresh, subscribe};

use super::*;

const DAY: i64 = 86_400;
const START: i64 = 1_797_000_000;

fn stale(s: &Setup) -> Vec<(String, i64)> {
    let found = s.store.stale_web_calendars(STALE_SECS, STALE_FAILURES).unwrap();
    found.into_iter().map(|(cal, ok_at)| (cal.name, ok_at)).collect()
}

async fn tried_at(s: &Setup, at: i64) -> bool {
    refresh(&s.store, &s.server, s.account.id, at).await.unwrap().tried
}

#[tokio::test]
async fn three_days_of_failed_downloads_make_a_calendar_stale_until_one_works() {
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    subscribe(&s.store, &s.server, s.account.id, FEED, START).await.unwrap();
    s.server.serve_web(FEED, "text/html", b"<html>Sign in</html>");

    // Rustle was off for a week: the first tries after it say nothing yet.
    let tries = i64::from(STALE_FAILURES);
    for n in 0..tries - 1 {
        assert!(tried_at(&s, START + 7 * DAY + n * REFRESH_SECS).await);
        assert!(stale(&s).is_empty(), "try {n}");
    }
    assert!(!tried_at(&s, START + 7 * DAY + (tries - 2) * REFRESH_SECS + 60).await, "not due: no try to count");
    assert!(stale(&s).is_empty());
    tried_at(&s, START + 7 * DAY + (tries - 1) * REFRESH_SECS).await;
    assert_eq!(stale(&s), [("Feestdagen".to_string(), START)], "since the last download, not the first failure");

    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    tried_at(&s, START + 9 * DAY).await;
    assert!(stale(&s).is_empty(), "it updates again");
}

#[tokio::test]
async fn failures_within_three_days_are_not_told() {
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    subscribe(&s.store, &s.server, s.account.id, FEED, START).await.unwrap();
    s.server.serve_web(FEED, "text/html", b"<html>Sign in</html>");
    let mut at = START + REFRESH_SECS;
    while at < START + 3 * DAY {
        tried_at(&s, at).await;
        assert!(stale(&s).is_empty());
        at += REFRESH_SECS;
    }
    tried_at(&s, START + 3 * DAY).await;
    assert_eq!(stale(&s).len(), 1);
}

/// A try made before the network was up is repeated soon, not six hours later.
#[tokio::test]
async fn a_failed_download_is_tried_again_soon() {
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    subscribe(&s.store, &s.server, s.account.id, FEED, START).await.unwrap();

    for day in 1..=3 {
        let wake = START + day * DAY;
        s.server.serve_web(FEED, "text/html", b"offline");
        assert!(tried_at(&s, wake).await);
        s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
        assert!(!tried_at(&s, wake + 60).await, "not at once");
        assert!(tried_at(&s, wake + 15 * 60).await, "day {day}");
    }
    assert!(stale(&s).is_empty());

    // A link that stays broken goes back to every six hours.
    s.server.serve_web(FEED, "text/html", b"gone");
    let first = START + 4 * DAY;
    for at in [first, first + 15 * 60, first + 75 * 60] {
        assert!(tried_at(&s, at).await);
    }
    assert!(!tried_at(&s, first + 75 * 60 + REFRESH_SECS - 60).await);
    assert!(tried_at(&s, first + 75 * 60 + REFRESH_SECS).await);
}

/// Off for a weekend, then no network for the first hour and a quarter: the calendar did not
/// stop, and the next try is six hours away, so a card would stay that long.
#[tokio::test]
async fn an_hour_without_network_after_a_weekend_off_is_not_told() {
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    subscribe(&s.store, &s.server, s.account.id, FEED, START).await.unwrap();
    s.server.serve_web(FEED, "text/html", b"offline");
    let wake = START + 4 * DAY;
    for at in [wake, wake + 15 * 60, wake + 75 * 60] {
        assert!(tried_at(&s, at).await);
        assert!(stale(&s).is_empty(), "after {} seconds", at - wake);
    }
}

/// An account without a calendar server hears about a failed try too.
#[test]
fn a_failed_download_is_passed_on() {
    let s = setup();
    s.server.serve_web(FEED, "text/calendar", &feed("Kerstmis"));
    let account = s.account.id;
    let id = s.store.add_web_calendar(account, FEED, "Feestdagen").unwrap();
    let day_old = chrono::Utc::now().timestamp() - DAY;
    s.store.replace_web_calendar(id, std::str::from_utf8(&feed("Kerstmis")).unwrap(), day_old).unwrap();
    s.server.serve_web(FEED, "text/html", b"<html>Sign in</html>");
    let handle = calendar_engine(&s);
    let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
    handle.send(Command::SyncAccount(account));
    rt.block_on(async {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await;
            match event.expect("the app is told about the failed try").unwrap() {
                Event::WebCalendarsChanged { .. } => break,
                _ => continue,
            }
        }
    });
    handle.shutdown();
}
