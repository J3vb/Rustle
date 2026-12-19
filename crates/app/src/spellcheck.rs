//! Which spell checker new mail is written with: Windows' own, in the language chosen
//! in Settings. Elsewhere there is none and nothing is underlined.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use rustle_winshell::spell::{AVAILABLE, Checker};

/// What the text area needs from a spell checker; tests use a stand-in.
pub trait SpellCheck: Send + Sync {
    /// Misspelled words as byte ranges, in order. `None`: not checked this time (the
    /// checker failed or did not answer in time). Ask again later.
    fn check(&self, text: &str) -> Option<Vec<Range<usize>>>;
    fn suggest(&self, word: &str) -> Vec<String>;
    /// Put the word in the user's own dictionary.
    fn add(&self, word: &str);
}

/// Work with this choice on the background executor. The mutex only protects access
/// to the worker handle. The COM object itself stays on its own thread.
struct Language {
    setting: String,
    checker: Mutex<Option<Checker>>,
}

/// Keep successful starts only. A transient failure must leave the next request free to retry.
fn get_or_start<T>(slot: &mut Option<T>, make: impl FnOnce() -> Option<T>) -> Option<&T> {
    if slot.is_none() {
        *slot = make();
    }
    slot.as_ref()
}

impl Language {
    fn with_checker<R>(&self, work: impl FnOnce(&Checker) -> R) -> Option<R> {
        let mut slot = self.checker.lock().ok()?;
        let checker = get_or_start(&mut slot, || {
            let checker = Checker::new(&self.setting)?;
            tracing::info!(language = checker.language(), "spell check on");
            Some(checker)
        })?;
        Some(work(checker))
    }
}

impl SpellCheck for Language {
    fn check(&self, text: &str) -> Option<Vec<Range<usize>>> {
        self.with_checker(|checker| checker.check(text))?
    }

    fn suggest(&self, word: &str) -> Vec<String> {
        self.with_checker(|checker| checker.suggest(word)).unwrap_or_default()
    }

    fn add(&self, word: &str) {
        self.with_checker(|checker| checker.add(word));
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<Language>>> = const { RefCell::new(None) };
}

/// Off: the setting value that turns spell check off.
pub const OFF: &str = "off";

/// Select a language for new mail. Start Windows lazily on the first background check.
/// A blank choice means Windows' own language.
pub fn use_language(setting: &str) {
    CURRENT.with_borrow_mut(|current| {
        if current.as_ref().is_some_and(|language| language.setting == setting) {
            return;
        }
        *current = (AVAILABLE && setting != OFF)
            .then(|| Arc::new(Language { setting: setting.into(), checker: Mutex::new(None) }));
    });
}

/// Release the worker before process teardown.
pub fn let_go() {
    CURRENT.with_borrow_mut(Option::take);
}

/// Existing drafts retain the language in which they were opened.
pub fn current() -> Option<Arc<dyn SpellCheck>> {
    CURRENT.with_borrow(|slot| slot.clone().map(|language| language as Arc<dyn SpellCheck>))
}

pub fn languages() -> Vec<String> {
    language_choices(rustle_winshell::spell::languages())
}

fn language_choices(mut all: Vec<String>) -> Vec<String> {
    all.sort();
    all.dedup();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_start_is_retried_and_a_working_checker_is_reused() {
        let mut slot = None;
        assert_eq!(get_or_start(&mut slot, || None), None);
        assert_eq!(get_or_start(&mut slot, || Some(7)), Some(&7));
        assert_eq!(get_or_start(&mut slot, || panic!("already started")), Some(&7));
    }

    #[test]
    fn the_language_picker_keeps_every_installed_choice() {
        let mut tags: Vec<_> = (1..=70).map(|i| format!("en-{i:03}")).collect();
        tags.extend(["zh-TW".into(), "en-001".into()]);
        let choices = language_choices(tags);
        assert_eq!(choices.len(), 71);
        assert_eq!(choices.last().unwrap(), "zh-TW");
    }
}
