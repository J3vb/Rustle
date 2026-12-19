//! Mail as a file: save a mail as `.eml`, look at its source, and open an `.eml` file
//! (Ctrl+O or drop it on the window). An opened file is shown as plain text in its own
//! window: nothing in it is run or loaded from the web, and it is not added to any folder.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, PathPromptOptions, SharedString, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, size,
};
use rustle_domain::MessageId;

use super::{MailView, OpenMailFile, ViewSource};
use crate::state::Status;
use crate::textarea::TextArea;
use crate::theme::Theme;

/// Mail files bigger than this are not opened: no real mail is that big.
pub const MAX_MAIL_FILE: u64 = 100 * 1024 * 1024;
/// Bytes per source page and maximum text preview of a local file.
pub const MAX_SOURCE: usize = 2 * 1024 * 1024;

/// A window with text to read and copy from. Esc closes it.
pub struct TextWindow {
    title: SharedString,
    text: Entity<TextArea>,
    focus: FocusHandle,
    source: Option<SourcePages>,
}

impl TextWindow {
    pub fn new(title: SharedString, text: String, cx: &mut Context<Self>) -> Self {
        let area = cx.new(|cx| TextArea::new("", 0, cx).named(title.clone()).read_only());
        area.update(cx, |a, cx| a.set_text(text, 0, cx));
        Self { title, text: area, focus: cx.focus_handle(), source: None }
    }

    fn change_page(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(source) = &mut self.source else { return };
        let Some(page) = source.page.checked_add_signed(step).filter(|p| *p < source.starts.len()) else { return };
        source.page = page;
        source.escaped = binary(source.bytes());
        let text = source_text(source.bytes());
        self.text.update(cx, |a, cx| a.set_text(text, 0, cx));
        cx.notify();
    }

    #[cfg(test)]
    pub fn text(&self, cx: &App) -> String {
        self.text.read(cx).text().to_string()
    }
}

impl Focusable for TextWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pages = self.source.as_ref().map(|s| (s.page, s.starts.len(), s.escaped));
        div()
            .flex()
            .flex_col()
            .id("text-window")
            .role(gpui::Role::Document)
            .aria_label(self.title.clone())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| match ev.keystroke.key.as_str() {
                "escape" => window.remove_window(),
                "pageup" if ev.keystroke.modifiers.control => this.change_page(-1, cx),
                "pagedown" if ev.keystroke.modifiers.control => this.change_page(1, cx),
                _ => {}
            }))
            .size_full()
            .p(px(16.))
            .bg(Theme::bg())
            .text_sm()
            .font_family(Theme::mono_family())
            .text_color(Theme::text())
            .when_some(pages, |d, (page, count, escaped)| {
                d.child(
                    div()
                        .flex()
                        .gap_3()
                        .pb_2()
                        .items_center()
                        .child(format!("Source page {} of {count}", page + 1))
                        .when(escaped, |row| row.child("Byte escapes"))
                        .when(page > 0, |row| {
                            row.child(
                                div()
                                    .id("previous-source")
                                    .cursor_pointer()
                                    .child("← Previous")
                                    .on_click(cx.listener(|this, _, _, cx| this.change_page(-1, cx))),
                            )
                        })
                        .when(page + 1 < count, |row| {
                            row.child(
                                div()
                                    .id("next-source")
                                    .cursor_pointer()
                                    .child("Next →")
                                    .on_click(cx.listener(|this, _, _, cx| this.change_page(1, cx))),
                            )
                        }),
                )
            })
            .child(
                div()
                    .id(("source-page", pages.map_or(0, |p| p.0)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(self.text.clone()),
            )
    }
}

/// Keep a bounded amount of text in the editor without losing the remainder.
struct SourcePages {
    raw: Vec<u8>,
    starts: Vec<usize>,
    page: usize,
    escaped: bool,
}

impl SourcePages {
    fn new(raw: Vec<u8>) -> Self {
        let mut starts = vec![0];
        let mut offset = 0;
        while raw.len() - offset > MAX_SOURCE {
            let end = offset + MAX_SOURCE;
            let mut next = end;
            // Do not divide a valid UTF-8 character or a CRLF between windows.
            while end - next < 3 && raw[next] & 0xc0 == 0x80 {
                next -= 1;
            }
            if raw[next] == b'\n' && raw[next - 1] == b'\r' {
                next -= 1;
            }
            starts.push(next);
            offset = next;
        }
        let escaped = binary(&raw[..starts.get(1).copied().unwrap_or(raw.len())]);
        Self { raw, starts, page: 0, escaped }
    }

    fn bytes(&self) -> &[u8] {
        let end = self.starts.get(self.page + 1).copied().unwrap_or(self.raw.len());
        &self.raw[self.starts[self.page]..end]
    }
}

/// Preserve line endings. On a binary page, encode invalid bytes explicitly and
/// double literal backslashes to distinguish them from byte escapes.
pub fn source_text(raw: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(raw)
        && !text.contains('\0')
    {
        return text.to_owned();
    }
    const DIGITS: &[u8] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len());
    for chunk in raw.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '\0' => out.push_str("\\x00"),
                _ => out.push(c),
            }
        }
        for &b in chunk.invalid() {
            out.push_str("\\x");
            out.push(DIGITS[(b >> 4) as usize] as char);
            out.push(DIGITS[(b & 15) as usize] as char);
        }
    }
    out
}

fn binary(raw: &[u8]) -> bool {
    std::str::from_utf8(raw).is_err() || raw.contains(&0)
}

fn source_title(subject: &str, raw: &[u8]) -> String {
    if binary(raw) {
        format!("Source (binary pages use byte escapes, save .eml for original bytes): {} - Rustle", subject.trim())
    } else {
        format!("Source: {} - Rustle", subject.trim())
    }
}

/// An `.eml` file as text to read. At most `MAX_MAIL_FILE` is read, and the text shown is cut like a source.
pub fn read_mail_file(path: &std::path::Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut raw = Vec::new();
    std::fs::File::open(path)?.take(MAX_MAIL_FILE + 1).read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_MAIL_FILE {
        return Err(std::io::Error::other("it is bigger than 100 MB"));
    }
    Ok(cut_text(rustle_protocol::mime::eml_as_text(&raw)))
}

/// Text cut at `MAX_SOURCE` bytes, on a character edge, saying so.
fn cut_text(mut text: String) -> String {
    if text.len() > MAX_SOURCE {
        let mut end = MAX_SOURCE;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n\n[Cut off here: the text is too long to show.]");
    }
    text
}

/// A file name for a mail: its subject, made safe, with `.eml`.
pub fn eml_name(subject: &str) -> String {
    let subject = subject.trim();
    let subject = if subject.is_empty() { "mail".to_string() } else { subject.replace(['/', '\\'], "_") };
    let base = crate::attachments::safe_file_name(&subject);
    format!("{}.eml", base.chars().take(80).collect::<String>().trim_end_matches('.'))
}

impl MailView {
    /// The downloaded mail, or a status line saying it isn't there yet.
    fn raw_of(&mut self, id: MessageId) -> Option<Vec<u8>> {
        match self.state.store().get_body(id) {
            Ok(Some(raw)) => Some(raw),
            Ok(None) => {
                self.state.status = Status::Error("Open the mail first, so Rustle downloads it.".into());
                None
            }
            Err(e) => {
                self.state.status = Status::Error(format!("Could not read the mail: {e}"));
                None
            }
        }
    }

    /// "Save as .eml…": the whole mail as one file, which other mail programs open too.
    pub(super) fn save_eml(&mut self, id: MessageId, cx: &mut Context<Self>) {
        match self.state.store().has_body(id) {
            Ok(true) => {}
            Ok(false) => {
                self.state.status = Status::Error("Open the mail first, so Rustle downloads it.".into());
                return cx.notify();
            }
            Err(e) => {
                self.state.status = Status::Error(format!("Could not read the mail: {e}"));
                return cx.notify();
            }
        }
        let subject = self.state.store().message_summary(id).ok().flatten().map(|m| m.subject).unwrap_or_default();
        let dir = crate::attachments::download_dir().unwrap_or_default();
        let chosen = cx.prompt_for_new_path(&dir, Some(&eml_name(&subject)));
        let span = self.attachment_span("save_eml", id, None);
        cx.spawn(async move |this, cx| {
            let result = match chosen.await {
                Ok(Ok(Some(path))) => {
                    let Some((store, locked)) = this
                        .update(cx, |view, cx| view.store_if_unlocked(cx).map(|s| (s, view.lock_flag(cx))))
                        .ok()
                        .flatten()
                    else {
                        return;
                    };
                    crate::scan::on_own_thread(move || {
                        let _span = span.entered();
                        let raw = store
                            .get_body(id)
                            .map_err(std::io::Error::other)?
                            .ok_or_else(|| std::io::Error::other("Open the mail first, so Rustle downloads it."))?;
                        drop(store);
                        if locked.load(std::sync::atomic::Ordering::SeqCst) {
                            return Err(std::io::Error::other("Rustle locked before the mail was saved"));
                        }
                        // A flagged attachment must not reach the disk inside the mail either.
                        let (raw, checked) = crate::scan::whole_mail_in_time_cancelable(raw, Some(&locked))
                            .map_err(std::io::Error::other)?;
                        if locked.load(std::sync::atomic::Ordering::SeqCst) {
                            return Err(std::io::Error::other("Rustle locked before the mail was saved"));
                        }
                        crate::attachments::replace_download(&path, &raw, Some(&locked))?;
                        Ok((path, checked))
                    })
                    .await
                    .unwrap_or_else(|| Err(std::io::Error::other("the save stopped")))
                }
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(e)) => Err(std::io::Error::other(e)),
            };
            let _ = this.update(cx, |view, cx| {
                view.state.status = match result {
                    Ok((path, checked)) => {
                        tracing::info!(checked, "mail saved as a file");
                        Status::Ok(crate::scan::saved_status(&path, checked))
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "could not save the mail as a file");
                        Status::Error(format!("Could not save the mail: {e}"))
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Ctrl+U or "View source": the mail as it came from the server.
    pub(super) fn view_source(&mut self, _: &ViewSource, _: &mut Window, cx: &mut Context<Self>) {
        if self.state.selection_len() != 1 {
            return;
        }
        if let Some(id) = self.state.selected().map(|m| m.id) {
            self.view_source_of(id, cx);
        }
    }

    pub(super) fn view_source_of(&mut self, id: MessageId, cx: &mut Context<Self>) {
        let Some(raw) = self.raw_of(id) else { return cx.notify() };
        let subject = self.state.store().message_summary(id).ok().flatten().map(|m| m.subject).unwrap_or_default();
        tracing::info!(mail = id.0, "source shown");
        let title = source_title(&subject, &raw);
        let source = SourcePages::new(raw);
        let text = source_text(source.bytes());
        self.open_text_window(title, text, (source.starts.len() > 1).then_some(source), cx);
    }

    /// Ctrl+O: pick `.eml` files to read.
    pub(super) fn pick_mail_file(&mut self, _: &OpenMailFile, _: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Open".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let _ = this.update(cx, |view, cx| view.open_mail_files(paths, cx));
            }
        })
        .detach();
    }

    /// Show each `.eml` file in its own window. Other files are left alone. True when one was one.
    pub(super) fn open_mail_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> bool {
        let mails: Vec<PathBuf> =
            paths.into_iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("eml"))).collect();
        let any = !mails.is_empty();
        for path in mails {
            let name =
                path.file_name().map(|n| rustle_protocol::mime::shown_name(&n.to_string_lossy())).unwrap_or_default();
            // Reading and parsing a big file takes a while: not on the window's thread.
            let read = cx.background_spawn(async move { read_mail_file(&path) });
            cx.spawn(async move |this, cx| {
                let read = read.await;
                let _ = this.update(cx, |view, cx| match read {
                    Ok(text) if view.store_if_unlocked(cx).is_some() => {
                        tracing::info!("mail file opened");
                        view.open_text_window(format!("{name} - Rustle"), text, None, cx);
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(error = %e, "could not open a mail file");
                        view.state.status = Status::Error(format!("Could not open {name}: {e}"));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
        any
    }

    fn open_text_window(&mut self, title: String, text: String, source: Option<SourcePages>, cx: &mut Context<Self>) {
        let title: SharedString = title.into();
        let bounds = Bounds::centered(None, size(px(860.), px(700.)), cx);
        cx.spawn(async move |this, cx| {
            let opened = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions { title: Some(title.clone()), ..Default::default() }),
                    ..Default::default()
                },
                move |window, cx| {
                    let view = cx.new(|cx| {
                        let mut view = TextWindow::new(title, text, cx);
                        view.source = source;
                        view
                    });
                    window.focus(&view.read(cx).focus_handle(cx), cx);
                    view
                },
            );
            match opened.await {
                Ok(window) => {
                    let kept = this.update(cx, |view, cx| {
                        if view.store_if_unlocked(cx).is_none() {
                            return false;
                        }
                        // Windows the user closed are let go.
                        view.text_windows.retain(|w| w.is_active(cx).is_some());
                        view.text_windows.push(window);
                        true
                    });
                    if !kept.unwrap_or(false) {
                        let _ = window.update(cx, |_, window, _| window.remove_window());
                    }
                }
                Err(e) => {
                    let _ = this.update(cx, |view, cx| {
                        tracing::error!(error = %e, "could not open a text window");
                        view.state.status = Status::Error(format!("Could not open the window: {e}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_pages_keep_every_byte_and_preserve_character_boundaries() {
        for end in ["é and text", "\r\nmore"] {
            let mut mail = vec![b'a'; MAX_SOURCE - 1];
            mail.extend_from_slice(end.as_bytes());
            let mut pages = SourcePages::new(mail.clone());
            assert_eq!(pages.starts.len(), 2);
            let mut text = source_text(pages.bytes());
            pages.page = 1;
            assert_eq!(source_text(pages.bytes()), end);
            text.push_str(&source_text(pages.bytes()));
            assert_eq!(text.as_bytes(), mail);
        }
    }

    #[test]
    fn source_and_file_names() {
        let title = source_title("test", b"Hi\r\n\xff");
        assert!(title.contains("byte escapes") && title.contains(".eml"));
        assert_eq!(source_title("test", b"hello"), "Source: test - Rustle");
        assert_eq!(source_text(b"Subject: hi\r\n\r\nHello \xff"), "Subject: hi\r\n\r\nHello \\xFF");
        assert_eq!(source_text(b"hello\r\nworld\n"), "hello\r\nworld\n");
        assert_eq!(source_text(b"\\x00\0\xff"), r"\\x00\x00\xFF");
        assert_eq!(eml_name("Re: plan / budget?"), "Re_ plan _ budget_.eml");
        assert_eq!(eml_name("  "), "mail.eml");
        let long = cut_text("é".repeat(MAX_SOURCE));
        assert!(long.ends_with("[Cut off here: the text is too long to show.]"));
        assert!(long.len() < MAX_SOURCE + 100);
    }
}
