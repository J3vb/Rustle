//! Spell check in the text area: misspelled words get a red wavy line, and a right-click
//! on one offers what may have been meant.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{Context, MouseButton, MouseDownEvent, SharedString, Window, div, px};

use super::TextArea;
use crate::spellcheck::SpellCheck;
use crate::theme::Theme;

/// Checking waits until typing pauses this long.
const PAUSE: Duration = Duration::from_millis(300);

pub(super) struct Spell {
    checker: Arc<dyn SpellCheck>,
    /// At most one timer or check per editor. Replacing the checker cancels its task.
    pending: Option<gpui::Task<()>>,
    failures: u32,
    /// The text the marks are for.
    checked: Option<SharedString>,
    wrong: Vec<Range<usize>>,
    menu: Option<Menu>,
}

pub(super) struct Menu {
    word: Range<usize>,
    suggestions: Option<Vec<String>>,
    /// Closing or replacing the menu cancels the delivery of late suggestions.
    _loading: gpui::Task<()>,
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

/// Blank quoted lines with the same number of bytes, preserving UTF-8 offsets.
fn check_text(checker: &dyn SpellCheck, text: &str) -> Option<Vec<Range<usize>>> {
    if !text.lines().any(|line| line.trim_start().starts_with('>')) {
        return checker.check(text);
    }
    let mut masked = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            masked.push('\n');
        }
        if line.trim_start().starts_with('>') {
            masked.extend(std::iter::repeat_n(' ', line.len()));
        } else {
            masked.push_str(line);
        }
    }
    checker.check(&masked)
}

impl TextArea {
    /// The text of a new mail: checked for spelling when that is on.
    pub fn message(cx: &mut Context<Self>) -> Self {
        let mut area = TextArea::new("Write your message", 5, cx).named("Message");
        area.use_spell_checker(crate::spellcheck::current(), cx);
        area
    }

    pub fn use_spell_checker(&mut self, checker: Option<Arc<dyn SpellCheck>>, cx: &mut Context<Self>) {
        self.spell = checker.map(|checker| Spell {
            checker,
            pending: None,
            failures: 0,
            checked: None,
            wrong: Vec::new(),
            menu: None,
        });
        cx.notify();
    }

    /// Drawing can schedule work but never waits for Windows. Sample the latest text after
    /// the typing pause, and check it on the background executor.
    pub(super) fn refresh_spelling(&mut self, cx: &mut Context<Self>) {
        let Some(spell) = &mut self.spell else { return };
        if spell.checked.as_ref() == Some(&self.content) {
            return;
        }
        spell.menu = None;
        if spell.pending.is_some() {
            return;
        }
        let delay = match spell.failures {
            0 if spell.checked.is_none() => Duration::ZERO,
            0 => PAUSE,
            // A missing Windows language must not keep starting a worker several times a second.
            n => PAUSE * 2u32.pow((n - 1).min(7)),
        };
        let checker = spell.checker.clone();
        spell.pending = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(text) = this.update(cx, |area, _| area.content.clone()) else { return };
            let input = text.clone();
            let wrong = cx.background_spawn(async move { check_text(checker.as_ref(), &input) }).await;
            let _ = this.update(cx, |area, cx| area.finish_check(text, wrong, cx));
        }));
    }

    fn finish_check(&mut self, text: SharedString, wrong: Option<Vec<Range<usize>>>, cx: &mut Context<Self>) {
        let Some(spell) = &mut self.spell else { return };
        spell.pending = None;
        if self.content == text {
            if let Some(wrong) = wrong {
                spell.wrong = wrong;
                spell.checked = Some(text);
                spell.failures = 0;
            } else {
                spell.failures = spell.failures.saturating_add(1);
            }
        }
        // A stale or failed check leaves the current text unchecked. The next frame retries it.
        cx.notify();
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
            let text = self.content[word.clone()].to_string();
            let checker = spell.checker.clone();
            let loading = cx.spawn(async move |this, cx| {
                let suggestions = cx.background_spawn(async move { checker.suggest(&text) }).await;
                let _ = this.update(cx, |area, cx| {
                    if let Some(menu) = area.spell.as_mut().and_then(|spell| spell.menu.as_mut()) {
                        menu.suggestions = Some(suggestions);
                        cx.notify();
                    }
                });
            });
            Menu { word, suggestions: None, _loading: loading }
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
            spell.pending = None;
            spell.failures = 0;
        }
    }

    fn add_to_dictionary(&mut self, word: Range<usize>, cx: &mut Context<Self>) {
        let Some(spell) = &mut self.spell else { return };
        let Some(text) = self.content.get(word).map(str::to_string) else { return };
        let checker = spell.checker.clone();
        spell.menu = None;
        spell.wrong.clear();
        spell.checked = None;
        spell.failures = 0;
        spell.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_spawn(async move { checker.add(&text) }).await;
            tracing::info!("word submitted to the dictionary");
            let _ = this.update(cx, |area, cx| {
                if let Some(spell) = &mut area.spell {
                    spell.pending = None;
                    cx.notify();
                }
            });
        }));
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
        let suggestions = menu.suggestions.as_deref().unwrap_or_default();
        if suggestions.is_empty() {
            let label = if menu.suggestions.is_none() { "Checking…" } else { "No suggestions" };
            list = list.child(div().px_3().py_1().text_color(Theme::muted()).child(label));
        }
        for (i, s) in suggestions.iter().enumerate() {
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
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use super::*;

    /// Knows one wrong word, "helo", and remembers what was added.
    #[derive(Default)]
    struct Fake {
        added: Mutex<Vec<String>>,
        /// This many checks get no answer first (the checker is busy).
        busy: AtomicUsize,
    }

    impl SpellCheck for Fake {
        fn check(&self, text: &str) -> Option<Vec<Range<usize>>> {
            if self.busy.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok() {
                return None;
            }
            if self.added.lock().unwrap().iter().any(|w| w == "helo") {
                return Some(Vec::new());
            }
            Some(text.match_indices("helo").map(|(i, w)| i..i + w.len()).collect())
        }
        fn suggest(&self, _: &str) -> Vec<String> {
            vec!["hello".into(), "help".into()]
        }
        fn add(&self, word: &str) {
            self.added.lock().unwrap().push(word.into());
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

    fn open(cx: &mut TestAppContext, fake: Arc<Fake>) -> (Entity<TextArea>, &mut VisualTestContext) {
        cx.update(|cx| cx.bind_keys(crate::textarea::key_bindings()));
        let (host, cx) = cx.add_window_view(|_, cx| Host {
            area: cx.new(|cx| {
                let mut area = TextArea::new("Write here", 0, cx);
                area.use_spell_checker(Some(fake as Arc<dyn SpellCheck>), cx);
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
    fn drawing_only_schedules_a_check_and_late_results_do_not_overwrite_edits(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Arc::new(Fake::default()));
        area.update(cx, |area, cx| {
            area.set_text("helo world", 10, cx);
            area.use_spell_checker(Some(Arc::new(Fake::default())), cx);
            area.refresh_spelling(cx);
            let spell = area.spell.as_ref().unwrap();
            assert!(spell.pending.is_some());
            assert!(spell.checked.is_none(), "no answer needed to draw the frame");
            area.set_text("hello there", 11, cx);
            area.finish_check("helo world".into(), Some(vec![0..4, 5..10]), cx);
            assert!(area.spell.as_ref().unwrap().checked.is_none());
        });
        pause(cx);
        area.read_with(cx, |area, _| {
            assert_eq!(area.spell.as_ref().unwrap().checked.as_deref(), Some("hello there"));
            assert!(area.misspelled().is_empty());
        });
    }

    #[gpui::test]
    fn quoted_lines_are_not_checked(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Arc::new(Fake::default()));
        cx.simulate_input("ok");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("> helo from you");
        pause(cx);
        assert!(area.read_with(cx, |a, _| a.misspelled().is_empty()));
    }

    #[gpui::test]
    fn quoted_utf8_lines_preserve_later_misspelled_offsets(cx: &mut TestAppContext) {
        let (area, cx) = open(cx, Arc::new(Fake::default()));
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
        let (area, cx) = open(cx, Arc::new(Fake::default()));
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
        let (area, cx) = open(cx, Arc::new(Fake::default()));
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
        let fake = Arc::new(Fake::default());
        fake.busy.store(2, Ordering::Relaxed);
        let (area, cx) = open(cx, fake.clone());
        cx.simulate_input("helo there");
        pause(cx);
        pause(cx);
        pause(cx);
        assert_eq!(fake.busy.load(Ordering::Relaxed), 0, "both unanswered checks were asked");
        assert_eq!(area.read_with(cx, |a, _| a.misspelled()), vec![0..4], "then checked without typing");
    }

    #[gpui::test]
    fn add_to_dictionary_stops_the_marks(cx: &mut TestAppContext) {
        let fake = Arc::new(Fake::default());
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
        assert_eq!(*fake.added.lock().unwrap(), vec!["helo".to_string()]);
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
        let fake = Arc::new(Fake::default());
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
        fake.busy.store(1, Ordering::Relaxed);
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
