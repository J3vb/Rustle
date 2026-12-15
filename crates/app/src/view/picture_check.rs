//! A virus check for every picture before it is drawn: pictures sent inside a
//! mail, previews of attached pictures, and web pictures, in the clean view and
//! in the original look. A picture waits (its description shows) until the
//! check is done; a flagged one, or one the scanner did not answer for, is
//! never drawn. A flagged attached picture gets a red border on its chip.

use super::*;
use crate::scan::Verdict;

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
        let span = tracing::info_span!("picture_check", count = todo.len());
        let task = crate::scan::on_own_thread(move || {
            let _span = span.entered();
            todo.into_iter()
                .map(|(src, data)| {
                    // A web address may carry tracking parts: the log and the scanner
                    // only get a plain name.
                    let check = match crate::scan::scan_in_time(
                        data.to_vec(),
                        "picture".into(),
                        crate::scan::limit_for(data.len()),
                    ) {
                        Ok((_, Verdict::Flagged { by })) => Check::Refused(Some(by)),
                        Ok(_) => Check::Allowed,
                        Err(e) => {
                            tracing::warn!(error = e, "picture not checked in time; not shown");
                            Check::Refused(None)
                        }
                    };
                    (src, data, check)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let Some(done) = task.await else { return };
            let _ = this.update(cx, |view, cx| {
                for (src, data, check) in done {
                    // Only the check of these very bytes may answer for the picture.
                    if let Some((mine, slot)) = view.picture_checks.get_mut(&src)
                        && Arc::ptr_eq(mine, &data)
                    {
                        *slot = check;
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
