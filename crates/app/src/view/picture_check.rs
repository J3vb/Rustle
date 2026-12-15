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

impl MailView {
    /// Start checks for the open mail's pictures that have none yet. Checks
    /// for pictures that are gone or changed (another mail) are dropped.
    pub(super) fn sync_picture_checks(&mut self, cx: &mut Context<Self>) {
        let pictures = &self.state.pictures;
        self.picture_checks.retain(|src, (data, _)| pictures.get(src).is_some_and(|p| Arc::ptr_eq(data, &p.data)));
        // One batch at a time, so pictures use one of the scanner's few slots;
        // pictures that came in meanwhile get the next batch.
        if self.picture_checks.values().any(|(_, c)| *c == Check::Running) {
            return;
        }
        let pictures = &self.state.pictures;
        let todo: Vec<(String, Arc<Vec<u8>>)> = pictures
            .iter()
            .filter(|(src, _)| !self.picture_checks.contains_key(*src))
            .map(|(src, p)| (src.clone(), p.data.clone()))
            .collect();
        if todo.is_empty() {
            return;
        }
        for (src, data) in &todo {
            self.picture_checks.insert(src.clone(), (data.clone(), Check::Running));
        }
        let span = match &self.state.body {
            crate::state::BodyView::Ready(id, _) => self.attachment_span("picture_check", *id, None),
            _ => tracing::info_span!("picture_check"),
        };
        let batch: Vec<Arc<Vec<u8>>> = todo.iter().map(|(_, data)| data.clone()).collect();
        // One picture at a time (the scanner allows only a few checks at once),
        // each answer sent back as soon as it is ready.
        let (tx, rx) = async_channel::unbounded();
        let job = move || {
            let _span = span.entered();
            for (src, data) in todo {
                if tx.receiver_count() == 0 {
                    break;
                }
                let check = check_picture(&data);
                if tx.send_blocking((src, data, check)).is_err() {
                    break;
                }
            }
        };
        if cfg!(test) {
            job();
        } else if let Err(e) = std::thread::Builder::new().name("picture-check".into()).spawn(job) {
            tracing::warn!(error = %e, "could not start the picture check; trying again shortly");
            for data in &batch {
                let src = self.picture_checks.iter().find(|(_, (d, _))| Arc::ptr_eq(d, data)).map(|(s, _)| s.clone());
                if let Some(src) = src {
                    self.picture_checks.insert(src.clone(), (data.clone(), Check::Refused(None)));
                    self.retry_picture_later(src, data.clone(), cx);
                }
            }
            return;
        }
        cx.spawn(async move |this, cx| {
            while let Ok((src, data, check)) = rx.recv().await {
                let wanted = this.update(cx, |view, cx| {
                    // Only the check of these very bytes may answer for the picture.
                    let mine = view.picture_checks.get(&src).is_some_and(|(d, _)| Arc::ptr_eq(d, &data));
                    if mine {
                        match check {
                            Check::Refused(Some(by)) => {
                                view.state.status = Status::Error(format!(
                                    "{by} says a picture in this mail is dangerous. Rustle does not show it."
                                ))
                            }
                            Check::Refused(None) => {
                                view.state.status = Status::Error(
                                    "Some pictures wait for the virus scanner, which is not answering. Rustle tries again shortly.".into(),
                                );
                                view.retry_picture_later(src.clone(), data.clone(), cx);
                            }
                            _ => {}
                        }
                        view.picture_checks.insert(src, (data, check));
                        cx.notify();
                    }
                    // Another mail opened: the rest of this batch is not needed.
                    batch
                        .iter()
                        .any(|d| view.picture_checks.values().any(|(m, c)| Arc::ptr_eq(m, d) && *c == Check::Running))
                });
                if !wanted.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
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
fn check_picture(data: &[u8]) -> Check {
    match crate::scan::scan_in_time(data.to_vec(), "picture".into(), crate::scan::limit_for(data.len())) {
        Ok((_, Verdict::Flagged { by })) => Check::Refused(Some(by)),
        Ok(_) => Check::Allowed,
        Err(e) => {
            tracing::warn!(error = e, "picture not checked in time; not shown");
            Check::Refused(None)
        }
    }
}
