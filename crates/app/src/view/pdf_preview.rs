//! PDF attachments in the reading pane: a virus check, then the first pages drawn
//! by the helper process as small pictures to click. A flagged PDF gets a red
//! warning instead, and no button to open it.

use super::*;

/// Width a PDF page is drawn at: its size when it is shown big.
pub(super) const PDF_PAGE_W: f32 = 640.;
/// Width of a PDF page in the reading pane: a small picture to click.
pub(super) const PDF_THUMB_W: f32 = 120.;

pub(super) enum PdfView {
    /// Being checked and drawn. Dropping it (the mail closed) stops the helper.
    Loading(crate::pdf::worker::Cancel),
    Ready {
        pages: Vec<PdfShown>,
        total: usize,
        /// False when no virus scanner could look at it (Windows shows a note).
        checked: bool,
    },
    Failed(String),
    /// The virus check says the file is dangerous; `by` names who said so.
    Flagged(&'static str),
}

impl PdfView {
    /// True when this slot still waits for the run that `flag` belongs to.
    pub(super) fn waits_for(&self, flag: &Arc<std::sync::atomic::AtomicBool>) -> bool {
        matches!(self, PdfView::Loading(c) if Arc::ptr_eq(&c.0, flag))
    }
}

/// Why a PDF has no pages to show.
enum Drawn {
    Failed(String),
    Flagged(&'static str),
}

/// One drawn page of a PDF.
pub(super) struct PdfShown {
    pub(super) image: Arc<gpui::Image>,
    /// The size it has when it is shown big.
    pub(super) width: f32,
    pub(super) height: f32,
    /// Its page number in the file, counted from 1.
    pub(super) number: usize,
}

// In tests in_pool runs the preview jobs inline. Count only the work for
// previews, independently of opening the message and of other test threads.
#[cfg(test)]
thread_local! {
    pub(super) static PDF_BODY_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static PDF_BODY_PARSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn load_pdf_source(store: &Store, id: MessageId) -> Result<rustle_protocol::mime::AttachmentSource, String> {
    let unavailable = || "message is not available".to_string();
    #[cfg(test)]
    PDF_BODY_READS.set(PDF_BODY_READS.get() + 1);
    let raw = store.get_body(id).map_err(|e| e.to_string())?.ok_or_else(unavailable)?;
    #[cfg(test)]
    PDF_BODY_PARSES.set(PDF_BODY_PARSES.get() + 1);
    rustle_protocol::mime::AttachmentSource::parse(raw).ok_or_else(unavailable)
}

impl MailView {
    /// Start drawing previews for the PDFs of the open message; forget the others.
    pub(super) fn sync_pdfs(&mut self, cx: &mut Context<Self>) {
        let BodyView::Ready(id, body) = &self.state.body else {
            self.pdfs.clear();
            return;
        };
        let id = *id;
        if self.state.reading_in_junk(id) {
            self.pdfs.clear();
            self.pdf_big = None;
            return;
        }
        self.pdfs.retain(|(m, _), _| *m == id);
        let wanted: Vec<AttachmentInfo> = body
            .attachments
            .iter()
            .filter(|a| is_pdf(a) && a.size <= crate::pdf::MAX_BYTES && !self.pdfs.contains_key(&(id, a.index)))
            .cloned()
            .collect();
        if self.is_locked(cx) {
            self.pdfs.clear();
            self.pdf_big = None;
            return;
        }
        if wanted.is_empty() {
            return;
        }
        let source = Arc::new(std::sync::OnceLock::new());
        for att in wanted {
            let source = source.clone();
            let cancel = crate::pdf::worker::Cancel::new();
            let flag = cancel.0.clone();
            let mine = cancel.0.clone();
            self.pdfs.insert((id, att.index), PdfView::Loading(cancel));
            let store = self.state.store().clone();
            let index = att.index;
            let name = att.filename.clone();
            let span = self.attachment_span("pdf_preview", id, Some(index));
            let job = move || {
                // Parse once on a worker. Cancelled jobs neither load the mail
                // nor decode their PDF. The pool bounds concurrent scans.
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(Drawn::Failed("the preview was no longer needed".into()));
                }
                let files = source.get_or_init(|| load_pdf_source(&store, id));
                drop(store);
                let files = files.as_ref().map_err(|e| Drawn::Failed(e.clone()))?;
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(Drawn::Failed("the preview was no longer needed".into()));
                }
                let data = files.bytes(index).ok_or_else(|| Drawn::Failed("attachment not found".into()))?;
                drop(source);
                let limit = crate::scan::limit_for(data.len());
                let (data, verdict) = crate::scan::scan_in_time_cancelable(data, name, limit, Some(&flag))
                    .map_err(|e| Drawn::Failed(e.into()))?;
                let checked = match verdict {
                    crate::scan::Verdict::Flagged { by } => return Err(Drawn::Flagged(by)),
                    crate::scan::Verdict::Clean => true,
                    crate::scan::Verdict::NotScanned(_) => false,
                };
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(Drawn::Failed("the preview was no longer needed".into()));
                }
                crate::pdf::preview(data, PDF_PAGE_W, &flag).map(|p| (p, checked)).map_err(Drawn::Failed)
            };
            let task = {
                let _span = span.enter();
                crate::pdf::in_pool(job)
            };
            cx.spawn(async move |this, cx| {
                let result = task.await.unwrap_or_else(|| Err(Drawn::Failed("the preview stopped".into())));
                let _ = this.update(cx, |view, cx| {
                    // Only the run that is still wanted may fill the slot: a stopped one
                    // from an earlier visit to this mail must not replace a new one.
                    let Some(slot) = view.pdfs.get_mut(&(id, index)) else { return };
                    if !slot.waits_for(&mine) {
                        return;
                    }
                    *slot = match result {
                        Ok((p, checked)) => PdfView::Ready {
                            checked,
                            pages: p
                                .pages
                                .into_iter()
                                .map(|pg| PdfShown {
                                    image: Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Png, pg.png)),
                                    width: pg.width,
                                    height: pg.height,
                                    number: pg.number,
                                })
                                .collect(),
                            total: p.total_pages,
                        },
                        Err(Drawn::Flagged(by)) => PdfView::Flagged(by),
                        Err(Drawn::Failed(e)) => {
                            tracing::warn!(message_id = id.0, error = %e, "PDF preview failed");
                            PdfView::Failed(e)
                        }
                    };
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// A PDF attachment: a bar with its name and an "Open in PDF app" button, then its first pages.
    pub(super) fn render_pdf_preview(
        &self,
        id: MessageId,
        att: &AttachmentInfo,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self.pdfs.get(&(id, att.index))?;
        let ix = att.index;
        if let PdfView::Flagged(by) = state {
            return Some(flagged_warning(ix, &att.filename, by));
        }
        let a = att.clone();
        let action = super::save_as::PreviewAction::for_name(&att.filename, "pdf", "Open in PDF app");
        let note = match state {
            PdfView::Loading(_) => "Drawing preview…".to_string(),
            PdfView::Failed(e) => format!("No preview: {e}"),
            PdfView::Flagged(_) => unreachable!("shown as a warning above"),
            PdfView::Ready { pages, total, checked } if let Some(which) = pages_shown(pages, *total) => {
                format!(
                    "{which} of {total}. Click a page to see it bigger; open the file to see the rest.{}",
                    crate::scan::not_checked_note(*checked)
                )
            }
            PdfView::Ready { total, checked, .. } => {
                let pages = if *total == 1 {
                    "1 page. Click it to see it bigger.".to_string()
                } else {
                    format!("{total} pages. Click a page to see it bigger.")
                };
                pages + crate::scan::not_checked_note(*checked)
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
                hint_button(("open-pdf", ix), action.label(), "")
                    .debug_selector(move || format!("open-pdf-{ix}"))
                    .on_click(cx.listener(move |this, _, _, cx| action.run(this, id, a.clone(), cx))),
            );
        let mut col = div()
            .id(("pdf-preview", ix))
            .debug_selector(move || format!("pdf-preview-{ix}"))
            .flex()
            .flex_col()
            .flex_none()
            .gap_2()
            .pb_3()
            .child(bar);
        if let PdfView::Ready { pages, .. } = state {
            let mut strip = div().flex().flex_wrap().gap_2();
            for (n, page) in pages.iter().enumerate() {
                // A very long page gets a picture three pages high; it shows in full when clicked.
                let height = (PDF_THUMB_W * page.height / page.width.max(1.)).min(PDF_THUMB_W * 4.2);
                strip = strip.child(
                    div()
                        .id(("pdf-page", ix * 100 + n))
                        .debug_selector(move || format!("pdf-{ix}-page-{n}"))
                        .flex_none()
                        .border_1()
                        .border_color(Theme::border())
                        .cursor_pointer()
                        .hover(|s| s.border_color(Theme::accent()))
                        .child(
                            gpui::img(page.image.clone())
                                .w(px(PDF_THUMB_W))
                                .h(px(height))
                                .object_fit(gpui::ObjectFit::Contain),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.show_pdf_big(id, ix, n, cx))),
                );
            }
            col = col.child(strip);
        }
        Some(col.into_any_element())
    }
}

/// The red box shown in place of a flagged PDF.
pub(super) fn flagged_warning(ix: usize, filename: &str, by: &str) -> gpui::AnyElement {
    div()
        .id(("pdf-flagged", ix))
        .debug_selector(move || format!("pdf-flagged-{ix}"))
        .flex()
        .flex_col()
        .flex_none()
        .gap_1()
        .mb_3()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(Theme::error())
        .text_xs()
        .child(div().text_color(Theme::error()).child(format!(
            "{by} says \"{}\" is dangerous.",
            crate::attachments::display_name(filename)
        )))
        .child(
            div()
                .text_color(Theme::muted())
                .child("Rustle will not show, save or open it. Do not open it another way; delete this mail if you do not trust it."),
        )
        .into_any_element()
}

impl MailView {
    /// Who flagged attachment `index` of `message`, by its PDF preview or, in the
    /// open mail, its picture preview.
    pub(super) fn flagged_by(&self, message: MessageId, index: usize) -> Option<&'static str> {
        if let Some(PdfView::Flagged(by)) = self.pdfs.get(&(message, index)) {
            return Some(by);
        }
        if let Some(office::OfficeView::Flagged(by)) = self.office.get(&(message, index)) {
            return Some(by);
        }
        let open = matches!(&self.state.body, crate::state::BodyView::Ready(id, _) if *id == message);
        open.then(|| self.picture_flagged_by(&crate::state::attachment_key(index))).flatten()
    }

    /// When the virus check already flagged this attachment, say so and return true.
    pub(super) fn refuse_if_flagged(
        &mut self,
        message: MessageId,
        att: &AttachmentInfo,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(by) = self.flagged_by(message, att.index) else { return false };
        let refused = crate::scan::Flagged { name: crate::attachments::display_name(&att.filename), by };
        self.state.status = Status::Error(refused.to_string());
        cx.notify();
        true
    }

    /// A span for work on `message` (and its attachment `index`), with its account and folder.
    pub(super) fn attachment_span(
        &self,
        name: &'static str,
        message: MessageId,
        index: Option<usize>,
    ) -> tracing::Span {
        let folder = self.state.messages.iter().find(|m| m.id == message).map(|m| m.folder_id).or_else(|| {
            // Not in the list any more (another folder or a search): ask the store.
            self.state.store().message_summary(message).ok().flatten().map(|m| m.folder_id)
        });
        let account = folder.and_then(|f| self.state.folder(f)).map(|f| f.account_id.0);
        tracing::info_span!(
            "attachment",
            step = name,
            message_id = message.0,
            folder_id = folder.map(|f| f.0),
            account_id = account,
            index
        )
    }
}

/// Which pages of `total` are drawn, as "Pages 1–5" or "Pages 2, 3 and 5"; None
/// when all of them are.
pub(super) fn pages_shown(pages: &[PdfShown], total: usize) -> Option<String> {
    let numbers: Vec<usize> = pages.iter().map(|p| p.number).collect();
    if numbers.len() == total && numbers.iter().enumerate().all(|(i, n)| *n == i + 1) {
        return None;
    }
    let from_one = numbers.iter().enumerate().all(|(i, n)| *n == i + 1);
    Some(match numbers.as_slice() {
        [] => "No pages".to_string(),
        [one] => format!("Page {one}"),
        [.., last] if from_one => format!("Pages 1–{last}"),
        [first @ .., last] => {
            let first: Vec<String> = first.iter().map(|n| n.to_string()).collect();
            format!("Pages {} and {last}", first.join(", "))
        }
    })
}
