//! The notice list: recent problems, kept so one is never lost when the status
//! line moves on (a sync starting used to hide an error the moment it came).

use std::collections::VecDeque;

use chrono::{DateTime, Local};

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

#[cfg(test)]
mod tests {
    use super::*;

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
