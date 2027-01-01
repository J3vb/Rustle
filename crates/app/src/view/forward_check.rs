//! A forward sends the original mail's attachments along, so they get the same
//! virus check as a save. The check starts when the forward opens; Send waits
//! for it, and a flagged attachment stops the send with the reason in the
//! compose screen. A forward whose original mail is no longer on this PC is
//! refused rather than sent unchecked (the engine would download and send it).
//! While a reply or forward is open, its original stays on this PC even when it moves.

use super::*;
use crate::scan::Refusal;

/// The check of one original mail's attachments.
pub(super) enum ForwardCheck {
    Running,
    Passed,
    Refused(Refusal),
}

/// By original mail.
pub(super) type ForwardChecks = HashMap<MessageId, ForwardCheck>;

const STILL_CHECKING: &str =
    "Rustle is still checking the forwarded attachments for viruses. Press Send again in a moment.";

impl MailView {
    /// Start the check for a compose that forwards attachments, when it opens.
    pub(super) fn check_forwarded(&mut self, compose: &Entity<ComposeView>, cx: &mut Context<Self>) {
        if let Some(original) = compose.read(cx).original()
            && let Err(e) = self.state.store().keep_forward_source(original)
        {
            tracing::warn!(error = %e, "could not hold on to the original mail");
        }
        if let Some(original) = compose.read(cx).forwards_from() {
            self.start_forward_check(original, cx);
        }
    }

    /// A compose closed: the copy kept for its original goes, unless a draft or another
    /// open message still needs the same mail.
    pub(super) fn release_forwarded(&mut self, original: MessageId, cx: &App) {
        let open = self.compose.as_deref().into_iter().chain(self.popped.iter().map(|p| &p.compose));
        if open.into_iter().any(|c| c.read(cx).original() == Some(original)) {
            return;
        }
        if let Err(e) = self.state.store().release_forward_source(original) {
            tracing::warn!(error = %e, "could not let go of the original mail");
        }
    }

    /// None when the forward of `original` may be sent; else why not. Starts a
    /// new check when there is none, or the last one did not finish.
    pub(super) fn forward_not_cleared(&mut self, original: MessageId, cx: &mut Context<Self>) -> Option<String> {
        if matches!(self.forward_checks.get(&original), None | Some(ForwardCheck::Refused(Refusal::NotChecked(_)))) {
            self.forward_checks.remove(&original);
            self.start_forward_check(original, cx);
        }
        match self.forward_checks.get(&original) {
            Some(ForwardCheck::Passed) => None,
            Some(ForwardCheck::Refused(Refusal::Flagged(why) | Refusal::NotChecked(why))) => Some(why.clone()),
            Some(ForwardCheck::Running) | None => Some(STILL_CHECKING.into()),
        }
    }

    fn start_forward_check(&mut self, original: MessageId, cx: &mut Context<Self>) {
        if self.forward_checks.contains_key(&original) {
            return;
        }
        let raw = match self.state.store().forward_source(original) {
            Ok(Some(raw)) => raw,
            other => {
                if let Err(e) = other {
                    tracing::warn!(error = %e, "could not read the forwarded mail");
                }
                let why = "The forwarded mail is not on this PC any more, so its attachments could not be checked. Open it once and press Send again.";
                self.forward_checks.insert(original, ForwardCheck::Refused(Refusal::NotChecked(why.into())));
                return;
            }
        };
        self.forward_checks.insert(original, ForwardCheck::Running);
        let span = self.attachment_span("forward_check", original, None);
        let task = crate::scan::on_own_thread(move || {
            let _span = span.entered();
            crate::scan::forwarded_in_time(raw)
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await.unwrap_or_else(|| Err(Refusal::NotChecked("The virus check stopped.".into())));
            let _ = this.update(cx, |view, cx| {
                let check = match answer {
                    Ok(checked) => {
                        if !checked {
                            tracing::warn!("forwarded attachments not virus checked: no scanner answered");
                        }
                        ForwardCheck::Passed
                    }
                    Err(refusal) => {
                        if let Refusal::Flagged(why) = &refusal {
                            // Say it at once in every open forward of this mail.
                            for c in view.compose.as_deref().into_iter().chain(view.popped.iter().map(|p| &p.compose)) {
                                if c.read(cx).forwards_from() == Some(original) {
                                    c.update(cx, |c, cx| c.set_error(why.clone(), cx));
                                }
                            }
                        }
                        ForwardCheck::Refused(refusal)
                    }
                };
                view.forward_checks.insert(original, check);
                cx.notify();
            });
        })
        .detach();
    }
}
