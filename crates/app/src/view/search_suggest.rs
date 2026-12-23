//! Suggestions under the search box while typing: people (address book and mail)
//! for `from:` / `to:`, folders for `in:`, and the word in the subject only. ↑ ↓
//! pick one, Enter or a click puts it in the box in place of the word being typed.
//! Logs never hold the typed text or a suggestion: they name people.

use gpui::prelude::*;
use gpui::{Context, ElementId, Window, div, px};
use rustle_domain::Address;
use rustle_storage::folder_word;

use super::{MailView, SearchToList};
use crate::icons::{Icon, icon};
use crate::theme::{Theme, scaled};

gpui::actions!(search_suggest, [SuggestUp, SuggestDown]);

/// The most people and folders shown.
const PEOPLE: usize = 4;
const FOLDERS: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Suggestion {
    /// `key` is `from` or `to`.
    Person {
        key: &'static str,
        name: Option<String>,
        email: String,
    },
    Folder {
        name: String,
        account: Option<String>,
    },
    Subject(String),
}

impl Suggestion {
    /// What goes in the box in place of the word being typed.
    fn text(&self) -> String {
        match self {
            Suggestion::Person { key, email, .. } => format!("{key}:{email}"),
            Suggestion::Folder { name, .. } => format!("in:{}", folder_word(name)),
            Suggestion::Subject(word) => format!("subject:{word}"),
        }
    }
}

/// The word being typed at the end of `text`, and the filter it is for: `from` or
/// `to` when it starts so, `None` for a plain word. `None` overall when there is
/// nothing to suggest for (a space at the end, another filter, a too short word).
pub(super) fn typed_word(text: &str) -> Option<(Option<&'static str>, String)> {
    if text.ends_with(char::is_whitespace) {
        return None;
    }
    let word = text.split_whitespace().last()?;
    let (key, needle) = match word.split_once(':') {
        Some((key, rest)) if key.eq_ignore_ascii_case("from") => (Some("from"), rest),
        Some((key, rest)) if key.eq_ignore_ascii_case("to") => (Some("to"), rest),
        Some(_) => return None,
        None => (None, word),
    };
    (needle.chars().count() >= 2).then(|| (key, needle.to_string()))
}

/// The suggestions for a typed word, from people the store found and the folders there are.
pub(super) fn suggestions(
    key: Option<&'static str>,
    needle: &str,
    people: Vec<Address>,
    folders: Vec<(String, Option<String>)>,
) -> Vec<Suggestion> {
    let mut out: Vec<Suggestion> = people
        .into_iter()
        .take(PEOPLE)
        .map(|a| Suggestion::Person { key: key.unwrap_or("from"), name: a.name, email: a.email })
        .collect();
    if key.is_none() {
        let lower = needle.to_lowercase();
        let mut seen = Vec::new();
        for (name, account) in folders {
            if out.len() >= PEOPLE + FOLDERS || !name.to_lowercase().contains(&lower) {
                continue;
            }
            // The same name in two accounts is one `in:` word.
            if seen.iter().any(|s: &String| s.eq_ignore_ascii_case(&name)) {
                continue;
            }
            seen.push(name.clone());
            out.push(Suggestion::Folder { name, account });
        }
        // Only with something else to show: a plain word alone needs no list.
        if !out.is_empty() {
            out.push(Suggestion::Subject(needle.to_string()));
        }
    }
    out
}

impl MailView {
    pub(super) fn suggestions_shown(&self) -> bool {
        let p = &self.search_panel;
        p.suggest_open && !p.suggestions.is_empty() && self.screen == super::Screen::Mail && !self.search_panel_shown()
    }

    /// The folders a word can be matched against, with their account's short name:
    /// only those where the search looks ("Look in"), or `in:` would find nothing.
    pub(super) fn folder_names(&self) -> Vec<(String, Option<String>)> {
        let scope = self.state.search_scope();
        self.state
            .accounts
            .iter()
            .flat_map(|t| t.folders.iter())
            .filter(|f| f.selectable)
            .filter(|f| match &scope {
                rustle_storage::SearchScope::All => true,
                rustle_storage::SearchScope::Account(a) => f.account_id == *a,
                rustle_storage::SearchScope::Folders(ids) => ids.contains(&f.id),
            })
            .map(|f| (f.display_name(), self.state.account_label(f.id)))
            .collect()
    }

    /// New suggestions came for the text in the box.
    pub(super) fn show_suggestions(&mut self, list: Vec<Suggestion>, cx: &mut Context<Self>) {
        tracing::debug!(count = list.len(), "search suggestions");
        self.search_panel.suggestions = list;
        self.search_panel.pick = None;
        self.search_panel.suggest_open = true;
        cx.notify();
    }

    /// Close the list, and keep the one on its way for the text typed so far from showing.
    pub(super) fn quiet_suggestions(&mut self, cx: &mut Context<Self>) {
        self.search_panel.quiet_round = self.search_round;
        self.close_suggestions(cx);
    }

    /// Put text in the box for a click on something else than the box, without a list
    /// of suggestions for it.
    pub(super) fn set_box_quietly(&mut self, text: String, cx: &mut Context<Self>) {
        self.search_panel.quiet_text = Some(text.trim().to_string());
        self.close_suggestions(cx);
        self.search.update(cx, |input, cx| input.set_text(text, cx));
    }

    pub(super) fn close_suggestions(&mut self, cx: &mut Context<Self>) {
        if self.search_panel.suggest_open {
            self.search_panel.suggest_open = false;
            self.search_panel.pick = None;
            cx.notify();
        }
    }

    /// Put a suggestion in the box in place of the word being typed.
    fn use_suggestion(&mut self, chosen: Suggestion, cx: &mut Context<Self>) {
        tracing::debug!("search suggestion used");
        let now = self.search.read(cx).text().to_string();
        let keep = now.trim_end().rsplit_once(char::is_whitespace).map(|(before, _)| before).unwrap_or("");
        let text =
            if keep.trim().is_empty() { format!("{} ", chosen.text()) } else { format!("{keep} {} ", chosen.text()) };
        self.close_suggestions(cx);
        self.search.update(cx, |input, cx| input.set_text(text, cx));
        self.pending_focus = Some(gpui::Focusable::focus_handle(self.search.read(cx), cx));
        cx.notify();
    }

    pub(super) fn suggest_down(&mut self, _: &SuggestDown, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.search_panel.suggestions.len();
        match self.search_panel.pick {
            _ if !self.suggestions_shown() => self.search_to_list(&SearchToList, window, cx),
            // Past the last one: on to the results, as Down does without suggestions.
            Some(ix) if ix + 1 >= count => {
                self.close_suggestions(cx);
                self.search_to_list(&SearchToList, window, cx);
            }
            Some(ix) => self.search_panel.pick = Some(ix + 1),
            None => self.search_panel.pick = Some(0),
        }
        cx.notify();
    }

    pub(super) fn suggest_up(&mut self, _: &SuggestUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.suggestions_shown() {
            self.search_panel.pick = match self.search_panel.pick {
                Some(0) | None => None,
                Some(ix) => Some(ix - 1),
            };
            cx.notify();
        }
    }

    /// Enter: the picked suggestion goes in the box. True when one did.
    pub(super) fn use_picked_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        let picked = self.search_panel.pick.and_then(|ix| self.search_panel.suggestions.get(ix).cloned());
        match picked.filter(|_| self.suggestions_shown()) {
            Some(chosen) => {
                self.use_suggestion(chosen, cx);
                true
            }
            None => false,
        }
    }

    pub(super) fn render_suggestions(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let mut list = div()
            .id("search-suggestions")
            .debug_selector(|| "search-suggestions".into())
            .occlude()
            .w(scaled(520.))
            .mt_1()
            .p_2()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(Theme::input_border())
            .bg(Theme::bar())
            .shadow_lg()
            .text_sm();
        for (ix, s) in self.search_panel.suggestions.iter().enumerate() {
            let picked = self.search_panel.pick == Some(ix);
            let (picture, main, extra, key) = match s {
                Suggestion::Person { key, name, email } => {
                    let main = name.clone().unwrap_or_else(|| email.clone());
                    let extra = name.as_ref().map(|_| email.clone());
                    (Icon::Person, main, extra, format!("{key}:"))
                }
                Suggestion::Folder { name, account } => {
                    (Icon::Folder, format!("Only in {name}"), account.clone(), "in:".to_string())
                }
                Suggestion::Subject(word) => {
                    (Icon::Envelope, format!("“{word}” in the subject only"), None, "subject:".to_string())
                }
            };
            let chosen = s.clone();
            let id: ElementId = ("search-suggestion", ix).into();
            list = list.child(
                div()
                    .id(id)
                    .debug_selector(move || format!("search-suggestion-{ix}"))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .h(scaled(30.))
                    .px_2()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .when(picked, |d| d.bg(Theme::selected()))
                    .hover(|s| s.bg(Theme::hover()))
                    .child(icon(picture, 13., Theme::muted()))
                    .child(div().flex_none().text_color(Theme::text()).child(main))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(Theme::muted()).children(extra))
                    .child(
                        div()
                            .flex_none()
                            .font_family(Theme::mono_family())
                            .text_xs()
                            .text_color(Theme::accent())
                            .child(key),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.use_suggestion(chosen.clone(), cx))),
            );
        }
        list.child(
            div()
                .mt_1()
                .pt_1()
                .px_2()
                .border_t_1()
                .border_color(Theme::border())
                .text_xs()
                .text_color(Theme::muted())
                .child("↑ ↓ to pick · Enter uses it · Enter with nothing picked searches"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_being_typed_and_its_filter() {
        assert_eq!(typed_word("factuur an"), Some((None, "an".into())));
        assert_eq!(typed_word("from:an"), Some((Some("from"), "an".into())));
        assert_eq!(typed_word("TO:bert"), Some((Some("to"), "bert".into())));
        assert_eq!(typed_word("anna "), None, "a space ends the word");
        assert_eq!(typed_word("a"), None, "too short");
        assert_eq!(typed_word("has:fi"), None, "another filter");
        assert_eq!(typed_word(""), None);
    }

    #[test]
    fn people_then_folders_then_the_subject() {
        let anna = Address { name: Some("Anna".into()), email: "anna@x.be".into() };
        let folders = vec![
            ("Anna projects".to_string(), Some("Gmail".to_string())),
            ("anna projects".to_string(), Some("Telenet".to_string())),
            ("Inbox".to_string(), None),
        ];
        let list = suggestions(None, "anna", vec![anna.clone()], folders.clone());
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].text(), "from:anna@x.be");
        assert_eq!(list[1].text(), "in:Anna_projects", "one per name");
        assert_eq!(list[2].text(), "subject:anna");
        let to = suggestions(Some("to"), "an", vec![anna], folders.clone());
        assert_eq!(to.iter().map(Suggestion::text).collect::<Vec<_>>(), ["to:anna@x.be"], "to: is about people only");
        assert!(suggestions(None, "zzz", vec![], folders).is_empty(), "nothing found: no list at all");
    }
}
