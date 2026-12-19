//! Spell check in the text area: misspelled words get a red wavy line, and a right-click
//! on one offers what may have been meant.

use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, SharedString, Window, div, px};

use super::TextArea;
use crate::spellcheck::SpellCheck;
use crate::theme::Theme;

/// Checking waits until typing pauses this long.
const PAUSE: Duration = Duration::from_millis(300);

pub(super) struct Spell {
    checker: Rc<dyn SpellCheck>,
    /// A check is planned for after a short pause, and whether that pause is over.
    planned: bool,
    due: bool,
    /// The text the marks are for.
    checked: Option<SharedString>,
    wrong: Vec<Range<usize>>,
    menu: Option<Menu>,
}

pub(super) struct Menu {
    word: Range<usize>,
    suggestions: Vec<String>,
}

/// Split `pieces` (length, marks) where misspelled ranges start and end, and say for
/// each part whether it is misspelled.
pub(super) fn split<M: Copy>(pieces: &[(usize, M)], wrong: &[Range<usize>]) -> Vec<(usize, M, bool)> {
    let ordered = wrong.windows(2).all(|w| w[0].end <= w[1].start) && wrong.iter().all(|r| r.start <= r.end);
    let wrong: std::borrow::Cow<'_, [Range<usize>]> = if ordered {
        std::borrow::Cow::Borrowed(wrong)
    } else {
        let mut sorted = wrong.to_vec();
        sorted.sort_by_key(|r| (r.start, r.end));
        std::borrow::Cow::Owned(sorted)
    };
    let mut out = Vec::with_capacity(pieces.len() + wrong.len());
    let (mut at, mut wi) = (0usize, 0usize);
    for &(len, marks) in pieces {
        let end = at + len;
        let mut pos = at;
        while pos < end {
            while wi < wrong.len() && wrong[wi].end <= pos {
                wi += 1;
            }
            match wrong.get(wi) {
                Some(w) if w.start < end => {
                    if w.start > pos {
                        out.push((w.start - pos, marks, false));
                        pos = w.start;
                    }
                    let stop = w.end.min(end);
                    if stop > pos {
                        out.push((stop - pos, marks, true));
                        pos = stop;
                    }
                }
                _ => {
                    out.push((end - pos, marks, false));
                    pos = end;
                }
            }
        }
        at = end;
    }
    out
}

impl TextArea {
    /// Underline misspelled words with this checker; `None` turns it off.
    /// The text of a new mail: checked for spelling when that is on.
    pub fn message(cx: &mut Context<Self>) -> Self {
        let mut area = TextArea::new("Write your message", 5, cx).named("Message");
        area.use_spell_checker(crate::spellcheck::current(), cx);
        area
    }

    pub fn use_spell_checker(&mut self, checker: Option<Rc<dyn SpellCheck>>, cx: &mut Context<Self>) {
        self.spell = checker.map(|checker| Spell {
            checker,
            due: false,
            planned: false,
            checked: None,
            wrong: Vec::new(),
            menu: None,
        });
        cx.notify();
    }

    /// Check again a short moment after the text changed, so typing never waits for it.
    /// The first check (an opened draft or reply) happens at once. Called before drawing.
    pub(super) fn refresh_spelling(&mut self, cx: &mut Context<Self>) {
        let Some(spell) = &mut self.spell else { return };
        if spell.checked.as_ref() == Some(&self.content) {
            return;
        }
        spell.menu = None;
        // A first check that got no answer waits for its pause too (`planned`).
        if (spell.checked.is_some() || spell.planned) && !spell.due {
            Self::plan_spell_check(spell, cx);
            return;
        }
        spell.due = false;
        let text = &self.content;
        // Quoted lines (the mail being answered) are blanked with spaces of identical byte
        // length so the checker skips them while keeping later UTF-8 byte offsets exact.
        let lines = crate::textarea::line_ranges(text);
        let has_quotes = lines.iter().any(|r| text[r.clone()].trim_start().starts_with('>'));
        let checked = if has_quotes {
            let mut masked = String::with_capacity(text.len());
            for (i, r) in lines.into_iter().enumerate() {
                if i > 0 {
                    masked.push('\n');
                }
                if text[r.clone()].trim_start().starts_with('>') {
                    masked.extend(std::iter::repeat_n(' ', r.len()));
                } else {
                    masked.push_str(&text[r]);
                }
            }
            spell.checker.check(&masked)
        } else {
            spell.checker.check(text)
        };
        let Some(wrong) = checked else {
            // Not checked this time (Windows' checker is busy): try again after a pause.
            // The old marks stay until then.
            Self::plan_spell_check(spell, cx);
            return;
        };
        spell.wrong = wrong;
        spell.checked = Some(self.content.clone());
    }

    /// A check after a short pause, unless one is planned already.
    fn plan_spell_check(spell: &mut Spell, cx: &mut Context<Self>) {
        if spell.planned {
            return;
        }
        spell.planned = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let _ = this.update(cx, |t, cx| {
                if let Some(spell) = &mut t.spell {
                    spell.planned = false;
                    spell.due = true;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The misspelled words to draw. The word being typed right now is left alone.
    pub(super) fn misspelled(&self) -> Vec<Range<usize>> {
        let Some(spell) = &self.spell else { return Vec::new() };
        let Some(checked) = spell.checked.as_ref() else { return Vec::new() };
        let valid = |r: &Range<usize>| {
            r.start <= r.end
                && r.end <= self.content.len()
                && self.content.is_char_boundary(r.start)
                && self.content.is_char_boundary(r.end)
        };
        if *checked != self.content {
            // Until the next check, only marks in the text that did not change since the
            // last one stay (and not at the cursor, where the user types).
            let same = checked.bytes().zip(self.content.bytes()).take_while(|(a, b)| a == b).count();
            let keep = same.min(self.selected_range.start);
            return spell.wrong.iter().filter(|r| r.end < keep && valid(r)).cloned().collect();
        }
        let cursor = self.cursor_offset();
        let typing = self.selected_range.is_empty();
        spell.wrong.iter().filter(|r| valid(r) && !(typing && r.end == cursor)).cloned().collect()
    }

    pub(super) fn on_right_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.index_for_position(event.position);
        let found = self.misspelled().into_iter().find(|r| r.start <= ix && ix <= r.end);
        let Some(spell) = &mut self.spell else { return };
        spell.menu = found.map(|word| {
            let suggestions = spell.checker.suggest(&self.content[word.clone()]);
            Menu { word, suggestions }
        });
        if spell.menu.is_some() {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    pub(super) fn close_spell_menu(&mut self) {
        if let Some(spell) = &mut self.spell {
            spell.menu = None;
        }
    }

    fn pick_suggestion(&mut self, word: Range<usize>, with: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_spell_menu();
        if self.content.get(word.clone()).is_none() {
            return;
        }
        tracing::debug!("spelling suggestion picked");
        self.edit(word, &with, super::Edit::Other, window, cx);
        if let Some(spell) = &mut self.spell {
            // Drop pre-edit byte offsets immediately and check again on the next frame, even if a timer is planned.
            spell.wrong.clear();
            spell.checked = None;
            spell.due = true;
        }
    }

    fn add_to_dictionary(&mut self, word: Range<usize>, cx: &mut Context<Self>) {
        let Some(spell) = &mut self.spell else { return };
        if let Some(text) = self.content.get(word) {
            spell.checker.add(text);
            tracing::info!("word added to the dictionary");
        }
        spell.menu = None;
        spell.wrong.clear();
        spell.checked = None;
        spell.due = true;
        cx.notify();
    }

    /// The suggestions under a right-clicked word.
    pub(super) fn render_spell_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let menu = self.spell.as_ref()?.menu.as_ref()?;
        let at = self.position_for(menu.word.start)?;
        let word = menu.word.clone();
        let mut list = div()
            .id("spell-menu")
            .debug_selector(|| "spell-menu".into())
            .absolute()
            .left(at.x)
            .top(at.y + self.last_lh)
            .min_w(px(160.))
            .py_1()
            .bg(Theme::bar())
            .border_1()
            .border_color(Theme::border())
            .rounded(px(4.))
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        if menu.suggestions.is_empty() {
            list = list.child(div().px_3().py_1().text_color(Theme::muted()).child("No suggestions"));
        }
        for (i, s) in menu.suggestions.iter().enumerate() {
            let (w, s) = (word.clone(), s.clone());
            list = list.child(
                div()
                    .id(("spell-suggestion", i))
                    .debug_selector(move || format!("spell-suggestion-{i}"))
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .hover(|d| d.bg(Theme::hover()))
                    .child(s.clone())
                    .on_click(cx.listener(move |t, _, window, cx| t.pick_suggestion(w.clone(), s.clone(), window, cx))),
            );
        }
        let w = word.clone();
        list = list.child(
            div()
                .id("spell-add")
                .debug_selector(|| "spell-add".into())
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(Theme::border())
                .cursor_pointer()
                .text_color(Theme::muted())
                .hover(|d| d.bg(Theme::hover()))
                .child("Add to dictionary")
                .on_click(cx.listener(move |t, _, _, cx| t.add_to_dictionary(w.clone(), cx))),
        );
        Some(list)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    /// Knows one wrong word, "helo", and remembers what was added.
    #[derive(Default)]
    struct Fake {
        added: RefCell<Vec<String>>,
        /// This many checks get no answer first (the checker is busy).
        busy: std::cell::Cell<usize>,
    }

    impl SpellCheck for Fake {
        fn check(&self, text: &str) -> Option<Vec<Range<usize>>> {
            if self.busy.get() > 0 {
                self.busy.set(self.busy.get() - 1);
                return None;
            }
            if self.added.borrow().iter().any(|w| w == "helo") {
                return Some(Vec::new());
            }
            Some(text.match_indices("helo").map(|(i, w)| i..i + w.len()).collect())
        }
        fn suggest(&self, _: &str) -> Vec<String> {
            vec!["hello".into(), "help".into()]
        }
        fn add(&self, word: &str) {
            self.added.borrow_mut().push(word.into());
        }
    }

    struct Host {
        area: Entity<TextArea>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(400.)).child(self.area.clone())
        }
    }

    fn open(cx: &mut TestAppContext, fake: Rc<Fake>) -> (Entity<TextArea>, &mut VisualTestContext) {
        cx.update(|cx| cx.bind_keys(crate::textarea::key_bindings()));
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            area: cx.new(|cx| {
                let mut area = TextArea::new("Write here", 0, cx);
                area.use_spell_checker(Some(fake as Rc<dyn SpellCheck>), cx);
                area
            }),
        });
        let area = host.read_with(cx, |h, _| h.area.clone());
        cx.update(|window, cx| window.focus(&area.read(cx).focus_handle.clone(), cx));
        cx.run_until_parked();
        (area, cx)
    }

    /// Typing stops: the check runs.
    fn pause(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(PAUSE * 2);
        cx.run_until_parked();
    }

    #[gpui::test]
    fn quoted_lines_are_not_checked(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Rc::new(Fake::default()));
        cx.simulate_input("ok");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("> helo from you");
        pause(cx);
        assert!(area.read_with(cx, |a, _| a.misspelled().is_empty()));
    }

    #[gpui::test]
    fn quoted_utf8_lines_preserve_later_misspelled_offsets(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Rc::new(Fake::default()));
        cx.simulate_input("> Café helo résumé");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("helo ok");
        pause(cx);
        let wrong = area.read_with(cx, |a, _| a.misspelled());
        let text = area.read_with(cx, |a, _| a.text().to_string());
        assert_eq!(wrong.len(), 1);
        assert_eq!(&text[wrong[0].clone()], "helo");
        assert!(wrong[0].start > "> Café helo résumé".len());
    }

    /// Review: an edit before a mark, then the cursor moved past it, left the old mark
    /// in the middle of a letter until the next check.
    #[gpui::test]
    fn marks_after_an_edit_wait_for_the_next_check(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Rc::new(Fake::default()));
        cx.simulate_input("a éé helo x");
        pause(cx);
        assert_eq!(area.read_with(cx, |a, _| a.misspelled()), vec![7..11]);
        cx.simulate_keystrokes("home delete end");
        area.read_with(cx, |a, _| {
            assert_eq!(a.text(), " éé helo x");
            assert!(a.misspelled().is_empty(), "the old place is no longer the word");
        });
        pause(cx);
        assert_eq!(area.read_with(cx, |a, _| a.misspelled()), vec![6..10]);
    }

    /// Thunderbird comparison, Dec 2026: no spell check while writing.
    #[gpui::test]
    fn a_wrong_word_is_marked_once_typed_and_a_suggestion_replaces_it(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Rc::new(Fake::default()));
        cx.simulate_input("helo");
        pause(cx);
        assert!(area.read_with(cx, |a, _| a.misspelled().is_empty()), "the word being typed is left alone");
        cx.simulate_input(" there");
        pause(cx);
        assert_eq!(area.read_with(cx, |a, _| a.misspelled()), vec![0..4]);

        let at = cx.debug_bounds("spell-menu");
        assert!(at.is_none());
        let word = area.read_with(cx, |a, _| {
            let b = a.last_bounds.unwrap();
            let p = a.position_for(1).unwrap();
            gpui::point(b.left() + p.x, b.top() + p.y + px(5.))
        });
        cx.simulate_mouse_down(word, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("spell-menu").is_some());
        let pick = cx.debug_bounds("spell-suggestion-0").unwrap().center();
        cx.simulate_click(pick, Modifiers::none());
        cx.run_until_parked();
        area.read_with(cx, |a, _| {
            assert_eq!(a.text(), "hello there");
            assert!(a.misspelled().is_empty());
        });
        assert!(cx.debug_bounds("spell-menu").is_none());
        cx.simulate_keystrokes("ctrl-z");
        area.read_with(cx, |a, _| assert_eq!(a.text(), "helo there", "undo brings the word back"));
    }

    /// Review of PR 129: a check Windows did not answer in time counted as "no mistakes",
    /// and the text was not checked again until the user typed.
    #[gpui::test]
    fn a_check_without_an_answer_is_tried_again(cx: &mut TestAppContext) {
        let fake = Rc::new(Fake::default());
        fake.busy.set(2);
        let (area, cx) = open(cx, fake.clone());
        cx.simulate_input("helo there");
        pause(cx);
        pause(cx);
        pause(cx);
        assert_eq!(fake.busy.get(), 0, "both unanswered checks were asked");
        assert_eq!(area.read_with(cx, |a, _| a.misspelled()), vec![0..4], "then checked without typing");
    }

    #[gpui::test]
    fn add_to_dictionary_stops_the_marks(cx: &mut TestAppContext) {
        let fake = Rc::new(Fake::default());
        let (area, cx) = open(cx, fake.clone());
        cx.simulate_input("helo you");
        pause(cx);
        let word = area.read_with(cx, |a, _| {
            let b = a.last_bounds.unwrap();
            let p = a.position_for(1).unwrap();
            gpui::point(b.left() + p.x, b.top() + p.y + px(5.))
        });
        cx.simulate_mouse_down(word, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let add = cx.debug_bounds("spell-add").unwrap().center();
        cx.simulate_click(add, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*fake.added.borrow(), vec!["helo".to_string()]);
        assert!(area.read_with(cx, |a, _| a.misspelled().is_empty()));
    }

    #[test]
    fn pieces_are_cut_where_a_misspelled_word_starts_and_ends() {
        // "Helo wrld ok" as one plain piece, two words wrong.
        let parts = split(&[(12, 'p')], &[0..4, 5..9]);
        assert_eq!(parts, vec![(4, 'p', true), (1, 'p', false), (4, 'p', true), (3, 'p', false)]);
        // A bold piece in the middle of a wrong word: both halves stay wrong.
        let parts = split(&[(2, 'p'), (2, 'b'), (8, 'p')], std::slice::from_ref(&(0..4)));
        assert_eq!(parts, vec![(2, 'p', true), (2, 'b', true), (8, 'p', false)]);
        assert_eq!(split(&[(5, 'p')], &[]), vec![(5, 'p', false)]);
    }

    #[gpui::test]
    fn picking_suggestion_while_checker_is_busy_never_panics_on_utf8(cx: &mut TestAppContext) {
        let fake = Rc::new(Fake::default());
        let (area, cx) = open(cx, fake.clone());
        cx.simulate_input("helo café helo ");
        pause(cx);
        assert_eq!(area.read_with(cx, |a, _| a.misspelled().len()), 2);

        // Right-click the first "helo" while the checker is busy on the re-check.
        let word = area.read_with(cx, |a, _| {
            let b = a.last_bounds.unwrap();
            let p = a.position_for(1).unwrap();
            gpui::point(b.left() + p.x, b.top() + p.y + px(5.))
        });
        cx.simulate_mouse_down(word, MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        fake.busy.set(1);
        let pick = cx.debug_bounds("spell-suggestion-0").unwrap().center();
        cx.simulate_click(pick, Modifiers::none());
        cx.run_until_parked();
        // Must not panic while unchecked; stale pre-edit ranges are cleared until the retry succeeds.
        assert!(area.read_with(cx, |a, _| a.misspelled().is_empty()));
        pause(cx);
        let remaining = area.read_with(cx, |a, _| a.misspelled());
        let text = area.read_with(cx, |a, _| a.text().to_string());
        assert_eq!(remaining.len(), 1);
        assert_eq!(&text[remaining[0].clone()], "helo");
    }
}
