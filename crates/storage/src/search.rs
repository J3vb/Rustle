//! What the search box understands: words, and filters such as `from:anna`,
//! `has:attachment`, `is:unread`, `is:flagged`, `after:2026-12-01`, `before:2026-12-31`.

use chrono::{Local, NaiveDate, TimeZone};

/// A parsed search. Words become an FTS5 query; filters become plain SQL
/// conditions with bound values, so nothing the user types ends up in SQL text.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// FTS5 query for the words; `None` when only filters were typed.
    pub words: Option<String>,
    pub has_attachment: bool,
    /// `Some(true)`: unread only. `Some(false)`: read only.
    pub unread: Option<bool>,
    pub flagged: bool,
    /// Unix seconds: mail from this moment on (start of the day, local time).
    pub after: Option<i64>,
    /// Unix seconds: mail before this moment (start of the day, local time).
    pub before: Option<i64>,
}

impl SearchQuery {
    /// `None` when there is nothing to search for. Every word must match, as a
    /// word start ("inv" finds "invoice"). `from:`, `to:` and `subject:` limit a
    /// word to that field. Quotes and FTS operators are treated as text. A
    /// filter the parser does not know (`has:cake`) is searched as words.
    pub fn parse(input: &str) -> Option<Self> {
        let mut q = SearchQuery::default();
        let mut filters = false;
        let mut parts = Vec::new();
        for word in input.split_whitespace() {
            if q.take_filter(word) {
                filters = true;
                continue;
            }
            let (column, term) = match word.split_once(':') {
                Some((key, t)) => match key.to_lowercase().as_str() {
                    "from" => (Some("sender"), t),
                    "to" => (Some("recipients"), t),
                    "subject" => (Some("subject"), t),
                    _ => (None, word),
                },
                None => (None, word),
            };
            // Keep letters and digits only; punctuation splits words just like the index does.
            let cleaned: String = term.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
            for token in cleaned.split_whitespace() {
                let phrase = format!("\"{token}\"*");
                parts.push(match column {
                    Some(c) => format!("{c}:{phrase}"),
                    None => phrase,
                });
            }
        }
        q.words = (!parts.is_empty()).then(|| parts.join(" AND "));
        (q.words.is_some() || filters).then_some(q)
    }

    fn take_filter(&mut self, word: &str) -> bool {
        let Some((key, value)) = word.split_once(':') else { return false };
        let value = value.to_lowercase();
        match (key.to_lowercase().as_str(), value.as_str()) {
            ("has", "attachment" | "attachments" | "file" | "files") => self.has_attachment = true,
            ("is", "unread") => self.unread = Some(true),
            ("is", "read") => self.unread = Some(false),
            ("is", "flagged" | "starred") => self.flagged = true,
            ("after" | "since", v) => match day_start(v) {
                Some(t) => self.after = Some(self.after.map_or(t, |a| a.max(t))),
                None => return false,
            },
            ("before", v) => match day_start(v) {
                Some(t) => self.before = Some(self.before.map_or(t, |b| b.min(t))),
                None => return false,
            },
            _ => return false,
        }
        true
    }
}

/// The start of a day in local time, as Unix seconds. Takes `2026-12-01`,
/// `2026/12/01`, and the day-first `1-12-2026` / `1/12/2026`.
fn day_start(text: &str) -> Option<i64> {
    let nums: Vec<&str> = text.split(['-', '/', '.']).collect();
    let [a, b, c] = nums[..] else { return None };
    let (y, m, d) = if a.len() == 4 {
        (a, b, c)
    } else if c.len() == 4 {
        (c, b, a)
    } else {
        return None;
    };
    let date = NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)?;
    let midnight = date.and_hms_opt(0, 0, 0)?;
    // A day that starts in a clock change still has a first moment.
    Local.from_local_datetime(&midnight).earliest().map(|t| t.timestamp())
}

/// The FTS5 query for the words of `input` (filters left out).
pub fn search_query(input: &str) -> Option<String> {
    SearchQuery::parse(input).and_then(|q| q.words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_taken_out_of_the_words() {
        let q = SearchQuery::parse("factuur has:attachment IS:Unread is:starred").unwrap();
        assert_eq!(q.words.as_deref(), Some(r#""factuur"*"#));
        assert!(q.has_attachment && q.flagged);
        assert_eq!(q.unread, Some(true));
        assert_eq!(SearchQuery::parse("is:read").unwrap().unread, Some(false));
    }

    #[test]
    fn a_filter_alone_is_a_search() {
        let q = SearchQuery::parse("has:attachment").unwrap();
        assert_eq!(q.words, None);
        assert!(q.has_attachment);
        assert_eq!(SearchQuery::parse("   "), None);
    }

    #[test]
    fn unknown_filters_and_bad_dates_are_words() {
        assert_eq!(search_query("has:cake"), Some(r#""has"* AND "cake"*"#.into()));
        let q = SearchQuery::parse("after:2026-13-01").unwrap();
        assert_eq!(q.after, None);
        assert_eq!(q.words.as_deref(), Some(r#""after"* AND "2026"* AND "13"* AND "01"*"#));
    }

    #[test]
    fn dates_in_three_spellings_mean_the_same_day() {
        let iso = day_start("2026-12-01").unwrap();
        assert_eq!(day_start("2026/12/01"), Some(iso));
        assert_eq!(day_start("1-12-2026"), Some(iso));
        assert_eq!(day_start("01/12/2026"), Some(iso));
        assert_eq!(day_start("2026-12"), None);
        assert_eq!(day_start("12-01-26"), None);
        let next = day_start("2026-12-02").unwrap();
        assert!((next - iso - 86_400).abs() <= 3_600, "one day apart");
    }

    #[test]
    fn two_after_filters_keep_the_later_day() {
        let q = SearchQuery::parse("after:2026-01-01 since:2026-06-01 before:2026-12-01 before:2026-09-01").unwrap();
        assert_eq!(q.after, day_start("2026-06-01"));
        assert_eq!(q.before, day_start("2026-09-01"));
    }
}
