//! The compose screen's editing tools: the B, I, U and List buttons, the Bcc line
//! and attached files.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{App, Context, Focusable, FontWeight, PathPromptOptions, Window, div, px};
use tracing::{debug, warn};

use super::ComposeView;
use super::bars::{divider, tool};
use crate::icons::Icon;
use crate::rich::Mark;
use crate::theme::{Theme, scaled};

impl ComposeView {
    /// The B, I and U buttons: mark the selected text, or what is typed next.
    pub fn format(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        self.body.update(cx, |a, cx| a.toggle_mark(mark, cx));
        // The click took the cursor out of the text: put it back to keep typing.
        window.focus(&self.body.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// The List button: bullets in front of the selected lines, or off again.
    pub fn format_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.body.update(cx, |a, cx| a.toggle_list(cx));
        window.focus(&self.body.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// The row above the text: B, I, U and List, then Attach and Template.
    pub(super) fn render_format_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.body.read(cx).marks_now();
        let mark = |id: &'static str, letter: &'static str, tip: &'static str, key: &'static str, on: bool| {
            tool(id, None, "", tip, key)
                .role(gpui::Role::Button)
                .aria_label(tip)
                .when(on, |d| d.bg(Theme::accent_soft()).text_color(Theme::bright()))
                .child(letter)
        };
        div()
            .debug_selector(|| "format-bar".into())
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .h(scaled(42.))
            .px(px(14.))
            .border_b_1()
            .border_color(Theme::border())
            .child(
                mark("format-bold", "B", "Bold", "Ctrl+B", now.bold)
                    .font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Bold, w, cx))),
            )
            .child(
                mark("format-italic", "I", "Italic", "Ctrl+I", now.italic)
                    .italic()
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Italic, w, cx))),
            )
            .child(
                mark("format-underline", "U", "Underline", "Ctrl+U", now.underline)
                    .underline()
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Underline, w, cx))),
            )
            .child(
                mark("format-list", "•", "List", "", false)
                    .text_lg()
                    .on_click(cx.listener(|t, _, w, cx| t.format_list(w, cx))),
            )
            .child(divider())
            .child(
                tool("compose-attach", Some(Icon::Clip), "Attach", "Attach files (or drop them here)", "")
                    .on_click(cx.listener(|t, _, _, cx| t.pick_files(cx))),
            )
            .when(self.store.is_some(), |d| {
                d.child(
                    tool("compose-templates", Some(Icon::Template), "Template", "Put in a saved text", "")
                        .when(self.templates_open(), |d| d.bg(Theme::selected()))
                        .on_click(cx.listener(|t, _, _, cx| t.toggle_templates(cx))),
                )
            })
    }

    /// Show the Bcc line and put the cursor in it.
    pub fn open_bcc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_bcc = true;
        window.focus(&self.bcc.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn bcc_shown(&self, cx: &App) -> bool {
        self.show_bcc || !self.bcc.read(cx).text().is_empty()
    }

    pub(super) fn resume_files(&mut self, files: &[PathBuf]) -> Vec<String> {
        let mut missing_files = Vec::new();
        for path in files {
            match std::fs::metadata(path) {
                Ok(meta) if meta.is_file() => self.files.push((path.clone(), Some(meta.len()))),
                _ => {
                    warn!("a file attached to the draft is unavailable");
                    self.files.push((path.clone(), None));
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    missing_files.push(if name.is_empty() { "an attached file".into() } else { name });
                }
            }
        }
        missing_files
    }

    /// Initialize old selections only on edit. Opening them alone must not change
    /// the saved JSON and invalidate an upload. Never guess at malformed tokens.
    fn change_files(&mut self) {
        if self.file_tokens.is_empty() {
            self.file_tokens = rustle_domain::legacy_file_tokens(self.file_selection, self.files.len());
        } else if self.file_tokens.len() != self.files.len() {
            self.file_tokens = self.files.iter().map(|_| rustle_protocol::smtp::draft_token()).collect();
        }
        self.file_selection = self.file_selection.wrapping_add(1);
    }

    /// Attach files. Picking a path again explicitly replaces its earlier contents.
    pub fn add_files(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    self.change_files();
                    let token = rustle_protocol::smtp::draft_token();
                    if let Some(i) = self.files.iter().position(|(p, _)| *p == path) {
                        self.files[i].1 = Some(meta.len());
                        self.file_tokens[i] = token;
                    } else {
                        self.files.push((path, Some(meta.len())));
                        self.file_tokens.push(token);
                    }
                }
                Ok(_) => debug!("skipped a folder dropped on compose"),
                Err(e) => warn!(error = %e, "could not attach a file"),
            }
        }
        debug!(files = self.files.len(), "attachments changed");
        self.touched(cx);
    }

    pub fn remove_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.files.len() {
            self.change_files();
            self.files.remove(ix);
            self.file_tokens.remove(ix);
            self.touched(cx);
        }
    }

    #[cfg(test)]
    pub fn files(&self) -> Vec<PathBuf> {
        self.files.iter().map(|(p, _)| p.clone()).collect()
    }

    pub(super) fn pick_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| match picked.await {
            Ok(Ok(Some(paths))) => {
                let _ = this.update(cx, |t, cx| t.add_files(paths, cx));
            }
            Ok(Err(e)) => {
                // The picker can finish after Send. Only the engine can end that wait.
                let _ = this.update(cx, |t, cx| {
                    t.error = Some(format!("Could not open the file picker: {e}"));
                    cx.notify();
                });
            }
            _ => {}
        })
        .detach();
    }
}
