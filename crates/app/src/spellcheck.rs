//! Which spell checker new mail is written with: Windows' own, in the language chosen
//! in Settings. Elsewhere there is none and nothing is underlined.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// What the text area needs from a spell checker; tests use a stand-in.
pub trait SpellCheck {
    /// Misspelled words as byte ranges, in order. `None`: not checked this time (the
    /// checker did not answer in time); ask again later.
    fn check(&self, text: &str) -> Option<Vec<Range<usize>>>;
    fn suggest(&self, word: &str) -> Vec<String>;
    /// Put the word in the user's own dictionary.
    fn add(&self, word: &str);
}

impl SpellCheck for rustle_winshell::spell::Checker {
    fn check(&self, text: &str) -> Option<Vec<Range<usize>>> {
        rustle_winshell::spell::Checker::check(self, text)
    }
    fn suggest(&self, word: &str) -> Vec<String> {
        rustle_winshell::spell::Checker::suggest(self, word)
    }
    fn add(&self, word: &str) {
        rustle_winshell::spell::Checker::add(self, word)
    }
}

/// The setting a checker was made for, and the checker (none when off or not there).
type Made = (String, Option<Rc<dyn SpellCheck>>);

thread_local! {
    static CURRENT: RefCell<Option<Made>> = const { RefCell::new(None) };
}

/// Off: the setting value that turns spell check off.
pub const OFF: &str = "off";

/// Follow the setting: `""` is Windows' own language, [`OFF`] is no spell check, else a
/// language tag like "nl-BE". Made once per change.
pub fn use_language(setting: &str) {
    let same = CURRENT.with(|c| c.borrow().as_ref().is_some_and(|(s, _)| s == setting));
    if same {
        return;
    }
    let checker: Option<Rc<dyn SpellCheck>> = if setting == OFF {
        None
    } else {
        rustle_winshell::spell::Checker::new(setting).map(|c| {
            tracing::info!(language = c.language(), "spell check on");
            Rc::new(c) as Rc<dyn SpellCheck>
        })
    };
    CURRENT.with(|c| *c.borrow_mut() = Some((setting.to_string(), checker)));
}

/// Let go of the spell checker, at the end: it is let go on its own thread, not at the
/// very end of the program, where letting go of it can hang it.
pub fn let_go() {
    CURRENT.with(|c| c.borrow_mut().take());
}

/// The checker for a new mail, if spell check is on and there is one.
pub fn current() -> Option<Rc<dyn SpellCheck>> {
    CURRENT.with(|c| c.borrow().as_ref().and_then(|(_, checker)| checker.clone()))
}

/// Languages to offer in Settings: what Windows can check, a short list.
pub fn languages() -> Vec<String> {
    let mut all = rustle_winshell::spell::languages();
    all.sort();
    all.dedup();
    all.truncate(12);
    all
}
