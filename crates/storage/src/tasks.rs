//! The task list: short to-dos with an optional day, kept on this computer.

use chrono::NaiveDate;
use rusqlite::params;

use crate::{Result, Store};

/// How many done tasks the list keeps showing (newest first).
pub const DONE_SHOWN: usize = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: i64,
    pub title: String,
    pub due: Option<NaiveDate>,
    /// Unix seconds when it was ticked off. `None`: still to do.
    pub done_at: Option<i64>,
}

impl Task {
    /// Longest title accepted. Reject a longer one so the input remains editable.
    pub const MAX_TITLE: usize = 300;
}

/// Turn control characters into spaces and trim the title before checking its length.
pub fn clean_task_title(title: &str) -> String {
    let kept: String = title.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    kept.trim().to_string()
}

impl Store {
    /// Add a task. Titles that are empty after `clean_task_title` are refused by the caller.
    pub fn add_task(&self, title: &str, due: Option<NaiveDate>, now: i64) -> Result<i64> {
        let title = clean_task_title(title);
        if title.chars().count() > Task::MAX_TITLE {
            let max = Task::MAX_TITLE;
            return Err(crate::StoreError::Io(format!("Shorten the task to {max} characters or fewer.")));
        }
        let conn = self.conn();
        conn.execute(
            "INSERT INTO tasks (title, due, created_at) VALUES (?1, ?2, ?3)",
            params![title, due.map(|d| d.to_string()), now],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Open tasks (those with a day first, earliest day first, then oldest),
    /// then the last `DONE_SHOWN` done ones.
    pub fn tasks(&self) -> Result<Vec<Task>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(
            "SELECT id, title, due, done_at FROM (
                 SELECT id, title, due, done_at, 0 AS part, due IS NULL AS no_day, due AS day, created_at AS t
                 FROM tasks WHERE done_at IS NULL
                 UNION ALL
                 SELECT * FROM (SELECT id, title, due, done_at, 1, 0, NULL, -done_at
                                FROM tasks WHERE done_at IS NOT NULL ORDER BY done_at DESC LIMIT ?1)
             ) ORDER BY part, no_day, day, t, id",
        )?;
        let rows = stmt
            .query_map([DONE_SHOWN as i64], |r| {
                let due: Option<String> = r.get(2)?;
                Ok(Task { id: r.get(0)?, title: r.get(1)?, due: due.and_then(|d| d.parse().ok()), done_at: r.get(3)? })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Tick a task off (`Some(now)`) or put it back (`None`).
    pub fn set_task_done(&self, id: i64, done_at: Option<i64>) -> Result<()> {
        self.conn().execute("UPDATE tasks SET done_at = ?2 WHERE id = ?1", params![id, done_at])?;
        Ok(())
    }

    pub fn delete_task(&self, id: i64) -> Result<()> {
        self.conn().execute("DELETE FROM tasks WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Done tasks beyond the ones shown are removed (called at startup).
    pub fn prune_done_tasks(&self) -> Result<usize> {
        Ok(self.conn().execute(
            "DELETE FROM tasks WHERE done_at IS NOT NULL AND id NOT IN
                 (SELECT id FROM tasks WHERE done_at IS NOT NULL ORDER BY done_at DESC LIMIT ?1)",
            [DONE_SHOWN as i64],
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_of_only_control_characters_is_empty() {
        assert_eq!(clean_task_title(" \u{7}\r\n "), "");
        assert_eq!(clean_task_title(" \u{7} Buy\tmilk "), "Buy milk");
        assert_eq!(clean_task_title(&"x".repeat(400)).chars().count(), 400);
    }

    fn d(m: u32, day: u32) -> Option<NaiveDate> {
        NaiveDate::from_ymd_opt(2026, m, day)
    }

    #[test]
    fn tasks_come_in_a_useful_order() {
        let s = Store::open_in_memory().unwrap();
        let milk = s.add_task("  Buy milk ", None, 10).unwrap();
        let tax = s.add_task("Taxes", d(12, 20), 11).unwrap();
        let gift = s.add_task("Gift\u{7}", d(12, 15), 12).unwrap();
        let call = s.add_task("Call Bart", None, 13).unwrap();
        s.set_task_done(call, Some(100)).unwrap();
        let titles: Vec<String> = s.tasks().unwrap().into_iter().map(|t| t.title).collect();
        assert_eq!(titles, vec!["Gift", "Taxes", "Buy milk", "Call Bart"], "by day, then no day, then done");
        s.set_task_done(call, None).unwrap();
        s.delete_task(milk).unwrap();
        let ids: Vec<i64> = s.tasks().unwrap().into_iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![gift, tax, call]);
    }

    #[test]
    fn only_the_newest_done_tasks_are_kept() {
        let s = Store::open_in_memory().unwrap();
        for i in 0..(DONE_SHOWN as i64 + 5) {
            let id = s.add_task(&format!("t{i}"), None, i).unwrap();
            s.set_task_done(id, Some(1000 + i)).unwrap();
        }
        let open = s.add_task("open", None, 1).unwrap();
        assert_eq!(s.tasks().unwrap().len(), DONE_SHOWN + 1);
        assert_eq!(s.prune_done_tasks().unwrap(), 5);
        let tasks = s.tasks().unwrap();
        assert_eq!(tasks[0].id, open);
        assert_eq!(tasks[1].title, format!("t{}", DONE_SHOWN + 4), "newest done first");
    }

    #[test]
    fn long_titles_are_rejected_without_writing_a_partial_task() {
        let s = Store::open_in_memory().unwrap();
        assert!(s.add_task(&"x".repeat(Task::MAX_TITLE + 50), None, 1).is_err());
        assert!(s.tasks().unwrap().is_empty());
        s.add_task(&"é".repeat(Task::MAX_TITLE), None, 1).unwrap();
        assert_eq!(s.tasks().unwrap()[0].title.chars().count(), Task::MAX_TITLE);
    }
}
