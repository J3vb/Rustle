//! Word and Excel attachments shown under the mail: the text of a document, the top of
//! a sheet (see `office.rs` for how they are read, safely and without Office). The
//! virus check runs first, as for PDFs; a flagged file gets the red warning instead.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::prelude::*;
use gpui::{AnyElement, Context, div, px};
use rustle_domain::{AttachmentInfo, MessageId};

use super::{MailView, hint_button};
use crate::office::{Kind, Preview, kind};
use crate::state::BodyView;
use crate::theme::Theme;

/// Running Office-preview worker for one message; dropping it cancels in-flight scans.
pub(super) struct OfficeTask {
    id: MessageId,
    cancel: Arc<AtomicBool>,
    _task: gpui::Task<()>,
}

impl Drop for OfficeTask {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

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
        if self.is_locked(cx) {
            self.office.clear();
            self.office_task = None;
            return;
        }
        let BodyView::Ready(id, body) = &self.state.body else {
            self.office.clear();
            self.office_task = None;
            return;
        };
        let id = *id;
        self.office.retain(|(m, _), _| *m == id);
        if self.office_task.as_ref().is_some_and(|t| t.id != id) {
            self.office_task = None;
        }
        // Mail in Junk is not read by itself (as with its pictures); the file can still be opened.
        if self.state.reading_in_junk(id) {
            self.office.clear();
            self.office_task = None;
            return;
        }
        let wanted: Vec<(usize, Kind, String)> = body
            .attachments
            .iter()
            .filter(|a| a.size <= crate::office::MAX_BYTES && !self.office.contains_key(&(id, a.index)))
            .filter_map(|a| Some((a.index, kind(&a.filename, &a.mime)?, a.filename.clone())))
            .collect();
        if wanted.is_empty() {
            return;
        }
        for (index, _, _) in &wanted {
            self.office.insert((id, *index), OfficeView::Loading);
        }
        let store = self.state.store().clone();
        let span = self.attachment_span("office_preview", id, None);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        // Load the raw mail once and scan/parse attachments sequentially on a dedicated thread so
        // blocking virus checks/ZIP reads never starve GPUI's shared background executor or hold a
        // tracing Span guard across `.await`.
        let (tx, rx) = async_channel::bounded::<(usize, Result<(Preview, bool), NoPreview>)>(wanted.len().max(1));
        let run = move || {
            let _span = span.entered();
            let failed = |e: &str| NoPreview::Failed(e.to_string());
            let raw = match store.get_body(id) {
                Ok(Some(raw)) => raw,
                Ok(None) => {
                    drop(store);
                    for (index, _, _) in wanted {
                        if tx.send_blocking((index, Err(failed("message is not downloaded")))).is_err() {
                            break;
                        }
                    }
                    return;
                }
                Err(e) => {
                    drop(store);
                    let msg = e.to_string();
                    for (index, _, _) in wanted {
                        if tx.send_blocking((index, Err(failed(&msg)))).is_err() {
                            break;
                        }
                    }
                    return;
                }
            };
            // Drop the Store before scanning/parsing so locking releases the DB connection promptly.
            drop(store);
            let files = rustle_protocol::mime::AttachmentSource::parse(raw);
            for (index, kind, name) in wanted {
                if worker_cancel.load(Ordering::SeqCst) {
                    break;
                }
                let result = match files.as_ref().and_then(|files| files.bytes(index)) {
                    None => Err(failed("attachment not found")),
                    Some(data) => {
                        let limit = crate::scan::limit_for(data.len());
                        match crate::scan::scan_in_time_cancelable(data, name, limit, Some(&worker_cancel)) {
                            Err(e) => Err(failed(e)),
                            Ok((_, crate::scan::Verdict::Flagged { by })) => Err(NoPreview::Flagged(by)),
                            Ok((data, verdict)) => {
                                if worker_cancel.load(Ordering::SeqCst) {
                                    break;
                                }
                                let checked = matches!(verdict, crate::scan::Verdict::Clean);
                                crate::office::preview(&data, kind).map(|p| (p, checked)).map_err(NoPreview::Failed)
                            }
                        }
                    }
                };
                if tx.send_blocking((index, result)).is_err() {
                    break;
                }
            }
        };
        if cfg!(test) {
            run();
        } else if let Err(e) = std::thread::Builder::new().name("office-preview".into()).spawn(run) {
            tracing::warn!(error = %e, "could not start office preview worker");
            for ((m, _), slot) in &mut self.office {
                if *m == id && matches!(slot, OfficeView::Loading) {
                    *slot = OfficeView::Failed("could not start the preview".into());
                }
            }
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            while let Ok((index, result)) = rx.recv().await {
                let alive = this.update(cx, |view, cx| {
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
                if alive.is_err() {
                    break;
                }
            }
        });
        self.office_task = Some(OfficeTask { id, cancel, _task: task });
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
        let (extension, label) = match kind(&att.filename, &att.mime) {
            Some(Kind::Excel) => ("xlsx", "Open in Excel"),
            _ => ("docx", "Open in Word"),
        };
        let action = super::save_as::PreviewAction::for_name(&att.filename, extension, label);
        let note = match state {
            OfficeView::Flagged(by) => return Some(super::pdf_preview::flagged_warning(ix, &att.filename, by)),
            OfficeView::Loading => "Checking and reading…".to_string(),
            OfficeView::Failed(e) => format!("No preview: {e}"),
            OfficeView::Ready(preview, checked) => {
                let what = match preview {
                    Preview::Document { more: true, .. } => "Partial text. Some content was omitted.".to_string(),
                    Preview::Document { .. } => "Document text preview.".to_string(),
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
            .child(div().text_color(Theme::bright()).child(crate::attachments::display_name(&att.filename)))
            .child(div().flex_1().min_w_0().truncate().text_color(Theme::muted()).child(note))
            .child(
                hint_button(("open-office", ix), action.label(), "")
                    .debug_selector(move || format!("open-office-{ix}"))
                    .on_click(cx.listener(move |this, _, _, cx| action.run(this, id, a.clone(), cx))),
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
                let mut table = card()
                    .id(("office-sheet", ix))
                    .debug_selector(move || format!("office-sheet-{ix}"))
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .text_xs()
                    .overflow_x_scroll();
                for (r, row) in rows.iter().enumerate() {
                    let mut line = div()
                        .flex()
                        .w(px(144. * row.len() as f32))
                        .when(r > 0, |d| d.border_t_1().border_color(Theme::row_border()));
                    for cell in row {
                        line = line.child(div().w(px(144.)).flex_none().px_1().py(px(2.)).child(cell.clone()));
                    }
                    #[cfg(test)]
                    let line = line.debug_selector(move || format!("office-row-{ix}-{r}"));
                    table = table.child(line);
                }
                col = col
                    .child(
                        div()
                            .text_xs()
                            .text_color(Theme::muted())
                            .child("Scroll sideways for more columns. Raw values lack Excel formatting."),
                    )
                    .child(table);
            }
            _ => {}
        }
        Some(col.into_any_element())
    }
}
