//! Word and Excel attachments shown under the mail: the text of a document, the top of
//! a sheet (see `office.rs` for how they are read, safely and without Office). The
//! virus check runs first, as for PDFs; a flagged file gets the red warning instead.

use gpui::prelude::*;
use gpui::{AnyElement, Context, div, px};
use rustle_domain::{AttachmentInfo, MessageId};

use super::{MailView, hint_button};
use crate::office::{Kind, Preview, kind};
use crate::state::BodyView;
use crate::theme::Theme;

pub(super) enum OfficeView {
    Loading,
    /// `checked`: false when no virus scanner could look at it (Windows shows a note).
    Ready(Preview, bool),
    Failed(String),
    /// The virus check says the file is dangerous; `by` names who said so.
    Flagged(&'static str),
}

/// Why a file has no preview.
enum NoPreview {
    Failed(String),
    Flagged(&'static str),
}

pub(super) fn is_office(att: &AttachmentInfo) -> bool {
    kind(&att.filename, &att.mime).is_some()
}

impl MailView {
    /// Start reading the Word and Excel files of the open message; forget the others.
    /// Nothing for mail in Junk.
    pub(super) fn sync_office(&mut self, cx: &mut Context<Self>) {
        let BodyView::Ready(id, body) = &self.state.body else {
            self.office.clear();
            return;
        };
        let id = *id;
        self.office.retain(|(m, _), _| *m == id);
        // Mail in Junk is not read by itself (as with its pictures); the file can still be opened.
        if self.state.selected().is_some_and(|m| m.id == id && self.state.in_junk(m)) {
            return;
        }
        let wanted: Vec<(usize, Kind)> = body
            .attachments
            .iter()
            .filter(|a| a.size <= crate::office::MAX_BYTES && !self.office.contains_key(&(id, a.index)))
            .filter_map(|a| Some((a.index, kind(&a.filename, &a.mime)?)))
            .collect();
        for (index, kind) in wanted {
            self.office.insert((id, index), OfficeView::Loading);
            let store = self.state.store().clone();
            let name =
                body.attachments.iter().find(|a| a.index == index).map(|a| a.filename.clone()).unwrap_or_default();
            let span = self.attachment_span("office_preview", id, Some(index));
            let task = cx.background_spawn(async move {
                let _span = span.enter();
                let failed = |e: &str| NoPreview::Failed(e.to_string());
                let raw = store
                    .get_body(id)
                    .map_err(|e| failed(&e.to_string()))?
                    .ok_or_else(|| failed("message is not downloaded"))?;
                let data = rustle_protocol::mime::attachment_bytes(&raw, index)
                    .ok_or_else(|| failed("attachment not found"))?;
                let limit = crate::scan::limit_for(data.len());
                let (data, verdict) = crate::scan::scan_in_time(data, name, limit).map_err(failed)?;
                let checked = match verdict {
                    crate::scan::Verdict::Flagged { by } => return Err(NoPreview::Flagged(by)),
                    crate::scan::Verdict::Clean => true,
                    crate::scan::Verdict::NotScanned(_) => false,
                };
                crate::office::preview(&data, kind).map(|p| (p, checked)).map_err(NoPreview::Failed)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |view, cx| {
                    let Some(slot) = view.office.get_mut(&(id, index)) else { return };
                    *slot = match result {
                        Ok((p, checked)) => OfficeView::Ready(p, checked),
                        Err(NoPreview::Flagged(by)) => OfficeView::Flagged(by),
                        Err(NoPreview::Failed(e)) => {
                            tracing::info!(message_id = id.0, error = %e, "no Word/Excel preview");
                            OfficeView::Failed(e)
                        }
                    };
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// A Word or Excel attachment: a bar with its name and Open, then its text or rows.
    pub(super) fn render_office_preview(
        &self,
        id: MessageId,
        att: &AttachmentInfo,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.office.get(&(id, att.index))?;
        let ix = att.index;
        let a = att.clone();
        let app = match kind(&att.filename, &att.mime) {
            Some(Kind::Excel) => "Open in Excel",
            _ => "Open in Word",
        };
        let note = match state {
            OfficeView::Flagged(by) => return Some(super::pdf_preview::flagged_warning(ix, &att.filename, by)),
            OfficeView::Loading => "Checking and reading…".to_string(),
            OfficeView::Failed(e) => format!("No preview: {e}"),
            OfficeView::Ready(preview, checked) => {
                let what = match preview {
                    Preview::Document { more: true, .. } => "The start of the document.".to_string(),
                    Preview::Document { .. } => "The whole document, as text.".to_string(),
                    Preview::Sheet { name, more_rows, more_cols, .. } => {
                        let more = if *more_rows || *more_cols { ", the top left part" } else { "" };
                        format!("Sheet \"{name}\"{more}.")
                    }
                };
                what + crate::scan::not_checked_note(*checked)
            }
        };
        let bar = div()
            .flex()
            .items_center()
            .gap_2()
            .text_xs()
            .child(div().text_color(Theme::bright()).child(att.filename.clone()))
            .child(div().flex_1().min_w_0().truncate().text_color(Theme::muted()).child(note))
            .child(
                hint_button(("open-office", ix), app, "")
                    .debug_selector(move || format!("open-office-{ix}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(id, a.clone(), cx))),
            );
        let mut col = div()
            .id(("office-preview", ix))
            .debug_selector(move || format!("office-preview-{ix}"))
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .pb_3()
            .child(bar);
        let card =
            || div().max_w(px(680.)).p_3().border_1().border_color(Theme::border()).rounded(px(4.)).bg(Theme::bg());
        match state {
            OfficeView::Ready(Preview::Document { paragraphs, .. }, _) => {
                let mut text = card().flex().flex_col().gap_1();
                for p in paragraphs {
                    text = text.child(if p.trim().is_empty() { div().h(px(8.)) } else { div().child(p.clone()) });
                }
                col = col.child(text);
            }
            OfficeView::Ready(Preview::Sheet { rows, .. }, _) if !rows.is_empty() => {
                let mut table = card().flex().flex_col().text_xs().overflow_hidden();
                for (r, row) in rows.iter().enumerate() {
                    let mut line = div().flex().when(r > 0, |d| d.border_t_1().border_color(Theme::row_border()));
                    for cell in row {
                        line =
                            line.child(div().w(px(96.)).flex_none().px_1().py(px(2.)).truncate().child(cell.clone()));
                    }
                    table = table.child(line);
                }
                col = col.child(table);
            }
            _ => {}
        }
        Some(col.into_any_element())
    }
}
