//! Reply templates in the compose screen: a list to put a saved text in the
//! mail at the cursor, and a row to save what you wrote as a new one.

use crate::click::once;
use gpui::prelude::*;
use gpui::{Context, Entity, Focusable, FontWeight, SharedString, Window, div, px};
use rustle_storage::{TEMPLATE_BODY_MAX, TEMPLATE_NAME_MAX, Template};
use tracing::{info, warn};

use super::ComposeView;
use crate::account_form::button;
use crate::compose_logic::signature_block;
use crate::input::TextInput;
use crate::theme::{Theme, scaled};

/// The open template list of one compose screen.
pub struct Menu {
    pub list: Vec<Template>,
    name: Entity<TextInput>,
    /// The template whose × was clicked once; a second click deletes it.
    confirm_delete: Option<i64>,
    note: Option<String>,
}

/// The part of the body the user wrote: without the quoted mail it started
/// with and without the signature above that.
pub fn own_text(body: &str, tail: &str, signature: &str) -> String {
    let typed = before_quote(body, tail).trim_end();
    let block = signature_block(signature);
    if !block.is_empty()
        && let Some((before, after)) = typed.rsplit_once(&block)
    {
        if after.is_empty() {
            return before.trim_end().to_owned();
        }
        // Keep a postscript. A longer name on the same line is an edited signature.
        if after.starts_with(['\r', '\n']) {
            return format!("{before}{after}");
        }
    }
    typed.to_owned()
}

fn before_quote<'a>(body: &'a str, tail: &str) -> &'a str {
    // Prefer the entire known quote. A heading mentioned in the user's
    // own text is not the start of an intact forward.
    if let Some(before) = body.strip_suffix(tail) {
        if !tail.is_empty() && before.contains(tail) {
            return "";
        }
        before
    } else {
        // An edited quote is only identifiable by a unique opening line.
        // In particular a nested forward must never expose the outer one.
        let Some(header) = tail.trim_start().lines().next() else { return "" };
        if tail.matches(header).nth(1).is_some() {
            return "";
        }
        let mut boundary = None;
        let mut offset = 0;
        for line in body.split_inclusive('\n') {
            if line.trim_end_matches(['\r', '\n']) == header {
                if boundary.is_some() {
                    return "";
                }
                boundary = Some(offset);
            }
            offset += line.len();
        }
        &body[..boundary.unwrap_or(0)]
    }
}

/// One line about a template, for the list.
fn preview(body: &str) -> String {
    let line = body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    match line.char_indices().nth(60) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

impl ComposeView {
    pub fn templates_open(&self) -> bool {
        self.templates.is_some()
    }

    /// The Templates button: open the list, or close it again.
    pub fn toggle_templates(&mut self, cx: &mut Context<Self>) {
        if self.templates.take().is_none() {
            let name = cx.new(|cx| TextInput::new("Name for a new template", 7, cx));
            self.templates = Some(Menu { list: self.read_templates(), name, confirm_delete: None, note: None });
        }
        cx.notify();
    }

    fn read_templates(&self) -> Vec<Template> {
        let Some(store) = &self.store else { return Vec::new() };
        store.list_templates().unwrap_or_else(|e| {
            warn!(error = %e, "could not read the templates");
            Vec::new()
        })
    }

    /// Put a template's text in the mail at the cursor and close the list.
    pub fn insert_template(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.templates.as_ref().and_then(|m| m.list.get(ix)).map(|t| t.body.clone()) else {
            return;
        };
        self.templates = None;
        self.body.update(cx, |a, cx| {
            let at = a.cursor_offset();
            a.replace_part(at..at, &text, at + text.len(), cx);
        });
        window.focus(&self.body.read(cx).focus_handle(cx), cx);
        info!("template put in the mail");
        cx.notify();
    }

    /// Save what the user wrote (no quote, no signature) under the typed name.
    pub fn save_as_template(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else { return };
        let Some(menu) = &self.templates else { return };
        let name = menu.name.read(cx).text().trim().to_string();
        let signature = self.sender().map(|s| s.signature.clone()).unwrap_or_default();
        let body = self.body.read(cx).text().to_string();
        let text = own_text(&body, &self.tail, &signature);
        let note = if name.is_empty() {
            "Type a name first.".to_string()
        } else if name.len() > TEMPLATE_NAME_MAX {
            format!("Shorten the name to at most {TEMPLATE_NAME_MAX} bytes.")
        } else if text.len() > TEMPLATE_BODY_MAX {
            format!("Shorten the text to at most {TEMPLATE_BODY_MAX} bytes.")
        } else if text.is_empty() && !self.tail.is_empty() && !body.ends_with(&self.tail) {
            "The quote changed. Copy just your text to a new message to save a template.".to_string()
        } else if text.trim().is_empty() {
            "Write the text of the template in the mail first.".to_string()
        } else {
            match store.save_template(&name, &text) {
                Ok(Some(_)) => {
                    info!("template saved");
                    format!("Saved as \"{name}\".")
                }
                Ok(None) => "Check the template name and text.".to_string(),
                Err(e) => {
                    warn!(error = %e, "could not save the template");
                    "Could not save the template.".to_string()
                }
            }
        };
        let list = self.read_templates();
        if let Some(menu) = &mut self.templates {
            menu.list = list;
            menu.note = Some(note);
            menu.confirm_delete = None;
            if menu.note.as_deref().is_some_and(|n| n.starts_with("Saved")) {
                menu.name.update(cx, |i, cx| i.set_text("", cx));
            }
        }
        cx.notify();
    }

    /// The × of a template: the first click asks, the second deletes.
    pub fn delete_template(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(store) = self.store.clone() else { return };
        let Some(id) = self.templates.as_ref().and_then(|m| m.list.get(ix)).map(|t| t.id) else { return };
        let confirmed = self.templates.as_ref().is_some_and(|m| m.confirm_delete == Some(id));
        if confirmed && let Err(e) = store.delete_template(id) {
            warn!(error = %e, "could not delete the template");
        }
        let list = if confirmed { self.read_templates() } else { Vec::new() };
        if let Some(menu) = &mut self.templates {
            if confirmed {
                menu.list = list;
                menu.confirm_delete = None;
            } else {
                menu.confirm_delete = Some(id);
            }
            menu.note = None;
        }
        cx.notify();
    }

    pub(super) fn render_templates(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let menu = self.templates.as_ref()?;
        let mut list = div().id("templates-list").flex().flex_col().max_h(scaled(180.)).overflow_y_scroll();
        if menu.list.is_empty() {
            list = list.child(
                div()
                    .py_1()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("No templates yet. Write the text in the mail, type a name below and save it."),
            );
        }
        for (ix, t) in menu.list.iter().enumerate() {
            let asking = menu.confirm_delete == Some(t.id);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("template", ix))
                            .debug_selector(move || format!("template-{ix}"))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .gap_2()
                            .py_1()
                            .px_1()
                            .rounded(px(3.))
                            .cursor_pointer()
                            .hover(|s| s.bg(Theme::hover()))
                            .on_click(cx.listener(move |t, _, w, cx| t.insert_template(ix, w, cx)))
                            .child(
                                div()
                                    .flex_none()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Theme::bright())
                                    .child(SharedString::from(t.name.clone())),
                            )
                            .child(
                                div().min_w_0().truncate().text_xs().text_color(Theme::muted()).child(preview(&t.body)),
                            ),
                    )
                    .child(
                        div()
                            .id(("template-delete", ix))
                            .debug_selector(move || format!("template-delete-{ix}"))
                            .flex_none()
                            .px_1()
                            .text_xs()
                            .cursor_pointer()
                            .text_color(if asking { Theme::error() } else { Theme::muted() })
                            .hover(|s| s.text_color(Theme::error()))
                            .on_click(once(cx.listener(move |t, _, _, cx| t.delete_template(ix, cx))))
                            .child(if asking { "Delete? Click again" } else { "×" }),
                    ),
            );
        }
        let mut save = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().debug_selector(|| "template-name".into()).flex_1().min_w_0().child(menu.name.clone()))
            .child(
                button("template-save", "Save my text as template", false)
                    .on_click(cx.listener(|t, _, _, cx| t.save_as_template(cx))),
            );
        if let Some(note) = &menu.note {
            save = save.child(
                div()
                    .debug_selector(|| "template-note".into())
                    .flex_none()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(note.clone()),
            );
        }
        Some(
            div()
                .debug_selector(|| "templates-panel".into())
                .flex()
                .flex_col()
                .flex_none()
                .gap_2()
                .px(px(20.))
                .py(px(10.))
                .border_t_1()
                .border_color(Theme::border())
                .bg(Theme::sidebar())
                .child(div().text_xs().text_color(Theme::muted()).child("Templates: click one to put it at the cursor"))
                .child(list)
                .child(save),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_text_leaves_out_signature_and_quote() {
        let tail = "\n\nOn Monday Anna wrote:\n> hi";
        let body = format!("Thanks, see you then.\n\n\n-- \nJeroen{tail}");
        assert_eq!(own_text(&body, tail, "Jeroen"), "Thanks, see you then.");
        assert_eq!(own_text("Just text\n", "", ""), "Just text");
        let edited = "Thanks!\n\nOn Monday Anna wrote:\n> Private edits\nAppended";
        assert_eq!(own_text(edited, tail, ""), "Thanks!");
        assert_eq!(own_text("Thanks!\n\nEdited header\n> Private", tail, ""), "");
        assert_eq!(own_text("Text\n\n-- \nOld sig", "", "Jeroen"), "Text\n\n-- \nOld sig", "an edited signature stays");
    }

    #[test]
    fn postscript_survives_without_the_signature_or_edited_quote() {
        let own = "Bedankt\n\n-- \nJan\nPS: Tot morgen!";
        let expected = "Bedankt\nPS: Tot morgen!";
        assert_eq!(own_text(own, "", "Jan"), expected);
        let tail = "\n\nOn Monday Anna wrote:\n> hi";
        let edited = format!("{own}\n\nOn Monday Anna wrote:\n> Private edits");
        assert_eq!(own_text(&edited, tail, "Jan"), expected);
        let changed = "Bedankt\n\n-- \nJanine\nPS: Tot morgen!";
        assert_eq!(own_text(changed, "", "Jan"), changed);
    }

    #[test]
    fn a_nested_forward_cannot_take_the_place_of_an_edited_outer_header() {
        let header = "---------- Forwarded message ----------";
        let tail = format!("\n\n{header}\nFrom: Anna\nPrivate\n{header}\nFrom: Bart\nMore private text");
        let body = format!("Thanks!{tail}");
        assert_eq!(own_text(&body, &tail, ""), "Thanks!");
        let edited = body.replacen(header, "Edited header", 1);
        assert_eq!(own_text(&edited, &tail, ""), "");
    }

    #[test]
    fn a_forward_heading_in_my_own_sentence_does_not_cut_the_template_short() {
        let header = "---------- Forwarded message ----------";
        let tail = format!("\n\n{header}\nFrom: Anna\nPrivate");
        let text = format!("Use {header} here.\nMy second line.");
        assert_eq!(own_text(&format!("{text}{tail}"), &tail, ""), text);
        assert_eq!(own_text(&format!("{text}{tail}{tail}"), &tail, ""), "");
        let edited = format!("{text}\n\n{header}\nFrom: Anna\nPrivate edit");
        assert_eq!(own_text(&edited, &tail, ""), text);
        let ambiguous = format!("My note\n{header}\n{edited}");
        assert_eq!(own_text(&ambiguous, &tail, ""), "");
    }

    #[test]
    fn preview_is_the_first_line_cut_short() {
        assert_eq!(preview("\n  Hello there\nsecond"), "Hello there");
        let long = "é".repeat(70);
        assert_eq!(preview(&long), format!("{}…", "é".repeat(60)));
    }
}
