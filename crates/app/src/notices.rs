//! The notice list: recent problems, kept so one is never lost when the status
//! line moves on (a sync starting used to hide an error the moment it came).

use std::collections::{HashSet, VecDeque};

use chrono::{DateTime, Local};
use rustle_engine::Skipped;

/// How many problems are kept.
const KEEP: usize = 50;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub at: DateTime<Local>,
}

#[derive(Debug, Default)]
pub struct Notices {
    items: VecDeque<Notice>,
    unseen: usize,
    /// The quiet notes already listed since Rustle started.
    told: HashSet<String>,
}

impl Notices {
    /// Keep a problem, newest first. The same text as the newest one is not kept twice.
    pub fn note(&mut self, text: &str, at: DateTime<Local>) {
        if self.items.front().is_some_and(|n| n.text == text) {
            return;
        }
        self.items.push_front(Notice { text: text.to_string(), at });
        self.items.truncate(KEEP);
        self.unseen = (self.unseen + 1).min(KEEP);
    }

    /// Keep a note that is not urgent: each text is listed once per run, also after
    /// the list was cleared, and it does not turn the chip red.
    pub fn note_quiet(&mut self, text: &str, at: DateTime<Local>) {
        if !self.told.insert(text.to_string()) {
            return;
        }
        self.items.push_front(Notice { text: text.to_string(), at });
        self.items.truncate(KEEP);
    }

    /// Newest first.
    pub fn iter(&self) -> impl Iterator<Item = &Notice> {
        self.items.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Problems that came in since the list was last opened.
    pub fn unseen(&self) -> usize {
        self.unseen
    }

    pub fn mark_seen(&mut self) {
        self.unseen = 0;
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.unseen = 0;
    }
}

/// What to say about items a sync left out. `account` and calendar names come from
/// servers and settings, so they are put on one line here.
pub fn skipped_text(what: &Skipped, account: &str, count: usize) -> String {
    let one = count == 1;
    let (whose, thing) = match what {
        Skipped::Events => (rustle_protocol::headers::name_line(account), if one { "event" } else { "events" }),
        Skipped::FeedEvents { calendar } => {
            let name = rustle_protocol::headers::name_line(calendar);
            (format!("Calendar \"{name}\""), if one { "event" } else { "events" })
        }
        Skipped::Contacts => (rustle_protocol::headers::name_line(account), if one { "contact" } else { "contacts" }),
    };
    let was = if one { "was" } else { "were" };
    format!("{whose}: {count} {thing} could not be read and {was} skipped.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_note_is_listed_once_and_stays_quiet() {
        let mut n = Notices::default();
        let now = Local::now();
        let text = skipped_text(&Skipped::Contacts, "Work", 2);
        assert_eq!(text, "Work: 2 contacts could not be read and were skipped.");
        n.note_quiet(&text, now);
        n.note("broken", now);
        n.note_quiet(&text, now);
        assert_eq!((n.len(), n.unseen()), (2, 1));
        n.clear();
        n.note_quiet(&text, now);
        assert!(n.is_empty(), "every sync says it again: once is enough");
        assert_eq!(
            skipped_text(&Skipped::FeedEvents { calendar: "Holidays\nBE".into() }, "Work", 1),
            "Calendar \"Holidays BE\": 1 event could not be read and was skipped."
        );
    }

    #[test]
    fn newest_first_no_repeats_and_a_limit() {
        let mut n = Notices::default();
        let now = Local::now();
        n.note("a", now);
        n.note("a", now);
        n.note("b", now);
        n.note("a", now);
        assert_eq!(n.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["a", "b", "a"]);
        assert_eq!(n.unseen(), 3);
        n.mark_seen();
        assert_eq!((n.unseen(), n.len()), (0, 3));
        for i in 0..100 {
            n.note(&i.to_string(), now);
        }
        assert_eq!(n.len(), KEEP);
        assert_eq!(n.iter().next().unwrap().text, "99");
        n.clear();
        assert!(n.is_empty());
    }
}
