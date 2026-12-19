//! A virus check for every picture before it is drawn: pictures sent inside a
//! mail, previews of attached pictures, and web pictures, in the clean view and
//! in the original look. A picture waits (its description shows) until the
//! check is done; a flagged one is never drawn, and one the scanner did not
//! answer for is checked again a little later. A flagged attached picture
//! gets a red border on its chip.

use super::*;
use crate::scan::Verdict;

/// How long a picture whose check did not finish waits before a new check.
const RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

/// Where the check of one picture stands.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Check {
    Running,
    /// Clean, or no scanner on this PC (as for other files).
    Allowed,
    /// Flagged (`Some(by)`), or the scanner did not answer in time (`None`).
    Refused(Option<&'static str>),
}

/// Per picture key: the bytes that were checked, and the answer.
pub(super) type PictureChecks = HashMap<String, (Arc<Vec<u8>>, Check)>;

/// One picture waiting for its check: its mail, key and bytes, and the span.
type Job = (i64, String, Arc<Vec<u8>>, tracing::Span);
/// One answer; `None` when the picture was skipped (its mail was left).
type Answer = (String, Arc<Vec<u8>>, Option<Check>);

/// The view's one picture-check worker: a thread that checks one picture at a
/// time, in the order they came, so pictures use one of the scanner's few
/// slots. Dropped (with the view or on lock) it cancels in-flight scans and ends.
pub(super) struct PictureWorker {
    jobs: async_channel::Sender<Job>,
    /// The open mail: the worker skips pictures of a mail that was left.
    open: Arc<std::sync::atomic::AtomicI64>,
    /// Set on drop so any active scan exits promptly without waiting out the scanner timeout.
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for PictureWorker {
    fn drop(&mut self) {
        self.open.store(-1, std::sync::atomic::Ordering::Relaxed);
        self.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl MailView {
    /// Queue a check for each of the open mail's pictures that has none yet.
    /// Checks for pictures that are gone or changed (another mail) are dropped.
    pub(super) fn sync_picture_checks(&mut self, cx: &mut Context<Self>) {
        if self.is_locked(cx) {
            self.picture_worker = None;
            return;
        }
        let pictures = &self.state.pictures;
        self.picture_checks.retain(|src, (data, _)| pictures.get(src).is_some_and(|p| Arc::ptr_eq(data, &p.data)));
        let todo: Vec<(String, Arc<Vec<u8>>)> = pictures
            .iter()
            .filter(|(src, _)| !self.picture_checks.contains_key(*src))
            .map(|(src, p)| (src.clone(), p.data.clone()))
            .collect();
        let open = match &self.state.body {
            crate::state::BodyView::Ready(id, _) => Some(*id),
            _ => None,
        };
        if let Some(w) = &self.picture_worker {
            w.open.store(open.map_or(-1, |id| id.0), std::sync::atomic::Ordering::Relaxed);
        }
        if todo.is_empty() {
            return;
        }
        let span = match open {
            Some(id) => self.attachment_span("picture_check", id, None),
            None => tracing::info_span!("picture_check"),
        };
        let mail = open.map_or(-1, |id| id.0);
        span.in_scope(|| tracing::debug!(count = todo.len(), "pictures queued for the virus check"));
        for (src, data) in todo {
            self.picture_checks.insert(src.clone(), (data.clone(), Check::Running));
            if cfg!(test) {
                let check = check_picture(&data, None);
                self.picture_answered((src, data, Some(check)), cx);
                continue;
            }
            let sent = self
                .picture_worker(mail, cx)
                .and_then(|w| w.jobs.try_send((mail, src.clone(), data.clone(), span.clone())).ok());
            if sent.is_none() {
                // No worker (it could not start, or it stopped): try again later.
                self.picture_worker = None;
                self.picture_answered((src, data, Some(Check::Refused(None))), cx);
            }
        }
    }

    /// The worker, started on first use.
    fn picture_worker(&mut self, mail: i64, cx: &mut Context<Self>) -> Option<&PictureWorker> {
        if self.picture_worker.is_none() {
            let (jobs, queue) = async_channel::unbounded::<Job>();
            let (answers, answered) = async_channel::unbounded::<Answer>();
            let open = Arc::new(std::sync::atomic::AtomicI64::new(mail));
            let now_open = open.clone();
            let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let worker_cancel = cancel.clone();
            let started = std::thread::Builder::new().name("picture-check".into()).spawn(move || {
                while let Ok((mail, src, data, span)) = queue.recv_blocking() {
                    if worker_cancel.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    let check = if now_open.load(std::sync::atomic::Ordering::Relaxed) != mail {
                        None
                    } else {
                        let _span = span.entered();
                        // A panic in the check must not leave the picture waiting for ever.
                        let cancel_ref = worker_cancel.as_ref();
                        Some(
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                check_picture(&data, Some(cancel_ref))
                            }))
                            .unwrap_or(Check::Refused(None)),
                        )
                    };
                    if answers.send_blocking((src, data, check)).is_err() {
                        break;
                    }
                }
            });
            if let Err(e) = started {
                tracing::warn!(error = %e, "could not start the picture check");
                return None;
            }
            cx.spawn(async move |this, cx| {
                while let Ok(answer) = answered.recv().await {
                    if this.update(cx, |view, cx| view.picture_answered(answer, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
            self.picture_worker = Some(PictureWorker { jobs, open, cancel });
        }
        self.picture_worker.as_ref()
    }

    /// Keep an answer, if the picture is still the one that was checked. A
    /// skipped one is forgotten, so a mail that still shows it queues it again.
    pub(super) fn picture_answered(&mut self, (src, data, check): Answer, cx: &mut Context<Self>) {
        if !self.picture_checks.get(&src).is_some_and(|(d, _)| Arc::ptr_eq(d, &data)) {
            return;
        }
        let Some(check) = check else {
            self.picture_checks.remove(&src);
            cx.notify();
            return;
        };
        match check {
            Check::Refused(Some(by)) => {
                self.state.status =
                    Status::Error(format!("{by} says a picture in this mail is dangerous. Rustle does not show it."))
            }
            Check::Refused(None) => {
                self.state.status = Status::Error(
                    "Some pictures wait for the virus scanner, which is not answering. Rustle tries again shortly."
                        .into(),
                );
                self.retry_picture_later(src.clone(), data.clone(), cx);
            }
            _ => {}
        }
        self.picture_checks.insert(src, (data, check));
        cx.notify();
    }

    /// After a check that did not finish (the scanner was busy or slow), forget
    /// it after a while, so the next frame checks the picture again.
    pub(super) fn retry_picture_later(&mut self, src: String, data: Arc<Vec<u8>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RETRY_AFTER).await;
            let _ = this.update(cx, |view, cx| {
                if view
                    .picture_checks
                    .get(&src)
                    .is_some_and(|(d, c)| Arc::ptr_eq(d, &data) && *c == Check::Refused(None))
                {
                    view.picture_checks.remove(&src);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// True while the picture now stored under `src` waits for its check.
    pub(super) fn picture_waiting(&self, src: &str) -> bool {
        self.state.pictures.contains_key(src) && matches!(self.picture_check(src), None | Some(Check::Running))
    }

    /// A print snapshot cannot be updated later when a pending retry succeeds.
    pub(super) fn print_picture_waiting(&self, src: &str) -> bool {
        self.picture_waiting(src) || self.picture_check(src) == Some(&Check::Refused(None))
    }

    /// True when the picture now stored under `src` passed its check.
    pub(super) fn picture_allowed(&self, src: &str) -> bool {
        self.picture_check(src) == Some(&Check::Allowed)
    }

    /// Who flagged the picture now stored under `src`, if anyone did.
    pub(super) fn picture_flagged_by(&self, src: &str) -> Option<&'static str> {
        match self.picture_check(src) {
            Some(Check::Refused(by)) => *by,
            _ => None,
        }
    }

    fn picture_check(&self, src: &str) -> Option<&Check> {
        let pic = self.state.pictures.get(src)?;
        let (data, check) = self.picture_checks.get(src)?;
        Arc::ptr_eq(data, &pic.data).then_some(check)
    }
}

/// The virus check of one picture. A web address may carry tracking parts, so
/// the log and the scanner only get a plain name.
fn check_picture(data: &[u8], cancel: Option<&std::sync::atomic::AtomicBool>) -> Check {
    match crate::scan::scan_in_time_cancelable(
        data.to_vec(),
        "picture".into(),
        crate::scan::limit_for(data.len()),
        cancel,
    ) {
        Ok((_, Verdict::Flagged { by })) => Check::Refused(Some(by)),
        Ok(_) => Check::Allowed,
        Err(e) => {
            tracing::warn!(error = e, "picture not checked in time; not shown");
            Check::Refused(None)
        }
    }
}
