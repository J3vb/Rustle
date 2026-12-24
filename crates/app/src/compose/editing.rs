//! The compose screen's editing tools: the B, I, U and List buttons, the Bcc line
//! and attached files.

use crate::click::once;
use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{App, Context, Focusable, FontWeight, PathPromptOptions, Window, div, px};
use rustle_domain::FilePlacement;
use tracing::{debug, warn};

use super::ComposeView;
use super::bars::{divider, tool};
use crate::icons::Icon;
use crate::theme::{Theme, scaled};
use rustle_protocol::rich::Mark;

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
                    let saved = self.saved_attachments.iter().position(|a| a.source_path.as_ref() == Some(&path));
                    if let Some(i) = self.files.iter().position(|(p, _)| *p == path) {
                        self.files[i].1 = Some(meta.len());
                        self.file_tokens[i] = token;
                        if let Some(placement) = self.file_placements.get_mut(i) {
                            placement.older_copy = None;
                        }
                    } else if let Some(ix) = saved {
                        // Replace in place, including between two other recovered files.
                        // A source attachment with the same basename has no disk identity.
                        let at = self.file_placements.partition_point(|p| p.saved_before <= ix).min(self.files.len());
                        self.take_saved(ix, cx);
                        self.files.insert(at, (path, Some(meta.len())));
                        self.file_tokens.insert(at, token);
                        self.file_placements.insert(at, FilePlacement { saved_before: ix, older_copy: None });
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
            if ix < self.file_placements.len() {
                self.file_placements.remove(ix);
            }
            self.touched(cx);
        }
    }

    fn take_saved(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.saved_attachments.remove(ix);
        for placement in &mut self.file_placements {
            if placement.saved_before > ix {
                placement.saved_before -= 1;
            }
        }
        self.check_saved_forward(cx);
    }

    fn remove_saved(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.saved_attachments.len() {
            self.take_saved(ix, cx);
            self.touched(cx);
        }
    }

    /// Ambiguous legacy bytes stay out of both uploads and sends until chosen.
    /// Once selected, the copy needs the same check as any recovered forward.
    fn choose_older_copy(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(placement) = self.file_placements.get(ix) else { return };
        let Some(mut part) = placement.older_copy.clone() else { return };
        let at = placement.saved_before;
        if at > self.saved_attachments.len() || !matches!(self.files.get(ix), Some((_, None))) {
            return;
        }
        self.change_files();
        part.source_path = Some(self.files.remove(ix).0);
        self.file_tokens.remove(ix);
        self.file_placements.remove(ix);
        for later in &mut self.file_placements[ix..] {
            later.saved_before += 1;
        }
        self.saved_attachments.insert(at, part);
        if self.files.iter().all(|(_, size)| size.is_some())
            && self.error.as_deref().is_some_and(|e| e.starts_with("Unavailable file(s):"))
        {
            self.error = None;
        }
        self.check_saved_forward(cx);
        self.touched(cx);
    }

    pub(super) fn attachment_chips(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = || {
            div()
                .h(scaled(24.))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(3.))
                .border_1()
                .border_color(Theme::border())
                .bg(Theme::sidebar())
                .text_xs()
        };
        let mut chips = div().flex().flex_wrap().gap_2();
        for name in &self.seed.attachment_names {
            let shown = crate::attachments::display_name(name);
            chips = chips.child(
                chip()
                    .child(shown)
                    .when(self.missing_copies(), |d| d.text_color(Theme::error()).child("(unavailable)")),
            );
        }
        if self.missing_copies() {
            chips = chips.child(
                chip()
                    .id("remove-unavailable")
                    .debug_selector(|| "remove-unavailable".into())
                    .cursor_pointer()
                    .text_color(Theme::bright())
                    .on_click(cx.listener(|t, _, _, cx| {
                        t.seed.attachment_names.clear();
                        if t.error.as_deref() == Some(super::MISSING_COPIES) {
                            t.error = None;
                        }
                        t.touched(cx);
                    }))
                    .child("Remove unavailable entries"),
            );
        }
        let mut saved = Vec::new();
        for (ix, part) in self.saved_attachments.iter().enumerate() {
            saved.push(
                chip()
                    .child(crate::attachments::display_name(&part.filename))
                    .child(div().text_color(Theme::muted()).child("Saved copy"))
                    .child(
                        div()
                            .id(("remove-copy", ix))
                            .debug_selector(move || format!("remove-copy-{ix}"))
                            .cursor_pointer()
                            .hover(|s| s.text_color(Theme::error()))
                            .on_click(once(cx.listener(move |t, _, _, cx| t.remove_saved(ix, cx))))
                            .child("×"),
                    ),
            );
        }
        let mut files = Vec::new();
        for (ix, (path, size)) in self.files.iter().enumerate() {
            let choice = size.is_none() && self.file_placements.get(ix).is_some_and(|p| p.older_copy.is_some());
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let size = size.map_or_else(|| "Unavailable".into(), |n| crate::view::human_size(n as usize));
            files.push(
                chip()
                    .debug_selector(move || format!("compose-file-{ix}"))
                    .child(crate::attachments::display_name(&name))
                    .child(div().text_color(Theme::muted()).child(size))
                    .when(choice, |d| {
                        d.child(
                            div()
                                .id(("restore-file", ix))
                                .debug_selector(move || format!("restore-file-{ix}"))
                                .cursor_pointer()
                                .text_color(Theme::bright())
                                .on_click(cx.listener(move |t, _, _, cx| t.choose_older_copy(ix, cx)))
                                .child("Use older copy"),
                        )
                    })
                    .child(
                        div()
                            .id(("remove-file", ix))
                            .debug_selector(move || format!("compose-remove-file-{ix}"))
                            .cursor_pointer()
                            .text_color(Theme::muted())
                            .hover(|s| s.text_color(Theme::error()))
                            .on_click(once(cx.listener(move |t, _, _, cx| t.remove_file(ix, cx))))
                            .child("×"),
                    ),
            );
        }
        chips.children(rustle_domain::merge_attachments(saved, files, &self.file_placements))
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
