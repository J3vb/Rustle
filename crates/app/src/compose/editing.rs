//! The compose screen's editing tools: the B, I, U and List buttons, the Bcc line
//! and attached files.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{App, Context, Focusable, FontWeight, PathPromptOptions, Window, div, px};
use tracing::{debug, warn};

use super::ComposeView;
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

    pub(super) fn render_format_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = self.body.read(cx).marks_now();
        let key = |label: &'static str, name: &'static str, on: bool| {
            div()
                .id(name)
                .debug_selector(move || name.to_string())
                .h(scaled(24.))
                .min_w(scaled(26.))
                .px_2()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .border_1()
                .border_color(if on { Theme::accent() } else { Theme::border() })
                .when(on, |d| d.bg(Theme::accent_soft()).text_color(Theme::bright()))
                .text_xs()
                .cursor_pointer()
                .hover(|s| s.bg(Theme::hover()))
                .child(label)
        };
        div()
            .debug_selector(|| "format-bar".into())
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px(px(20.))
            .py(px(6.))
            .border_b_1()
            .border_color(Theme::border())
            .child(
                key("B", "format-bold", now.bold)
                    .font_weight(FontWeight::BOLD)
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Bold, w, cx))),
            )
            .child(
                key("I", "format-italic", now.italic)
                    .italic()
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Italic, w, cx))),
            )
            .child(
                key("U", "format-underline", now.underline)
                    .underline()
                    .on_click(cx.listener(|t, _, w, cx| t.format(Mark::Underline, w, cx))),
            )
            .child(key("• List", "format-list", false).on_click(cx.listener(|t, _, w, cx| t.format_list(w, cx))))
            .child(
                div()
                    .ml_2()
                    .font_family(Theme::mono_family())
                    .text_xs()
                    .text_color(Theme::muted())
                    .child("Ctrl+B  Ctrl+I  Ctrl+U"),
            )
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

    /// Attach files. Folders, missing files and files already attached are skipped.
    pub fn add_files(&mut self, paths: impl IntoIterator<Item = PathBuf>, cx: &mut Context<Self>) {
        for path in paths {
            match std::fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    if !self.files.iter().any(|(p, _)| *p == path) {
                        self.files.push((path, meta.len()));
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
            self.files.remove(ix);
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
                let _ = this.update(cx, |t, cx| t.set_error(format!("Could not open the file picker: {e}"), cx));
            }
            _ => {}
        })
        .detach();
    }
}
