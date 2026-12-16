//! "Read aloud": Windows' own voice reads the open mail. Where there is no voice
//! (other systems, or Windows without one) the button is not there.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use gpui::Context;
use rustle_domain::MessageId;
use rustle_winshell::speech::{AVAILABLE, Voice, mail_text};

use super::MailView;
use super::actions::{Act, Button};
use crate::icons::Icon;
use crate::state::BodyView;

thread_local! {
    /// Made at the first use and kept: making a voice takes a moment.
    static VOICE: RefCell<Option<Voice>> = const { RefCell::new(None) };
    /// The mail being read, while the voice speaks.
    static READING: Cell<Option<MessageId>> = const { Cell::new(None) };
}

/// Stop reading (the window went to the tray).
pub fn stop_reading() {
    if READING.take().is_some() {
        VOICE.with(|v| v.borrow().as_ref().map(Voice::stop));
    }
}

/// Let go of the voice, at the end (see `spellcheck::let_go`).
pub fn let_go_of_voice() {
    READING.set(None);
    VOICE.with(|v| v.borrow_mut().take());
}

impl MailView {
    /// Can there be a Read aloud button, once a mail's text is there?
    pub(super) fn read_aloud_can_show(&self) -> bool {
        AVAILABLE
    }

    /// The Read aloud / Stop reading button for the open mail, once its text is there.
    pub(super) fn read_aloud_button(&self) -> Option<Button> {
        if !AVAILABLE {
            return None;
        }
        let BodyView::Ready(id, _) = &self.state.body else { return None };
        let reading = READING.get() == Some(*id);
        let label = if reading { "Stop reading" } else { "Read aloud" };
        Some(Button::new(Act::ReadAloud, "read-aloud", Icon::Speaker, label, ""))
    }

    pub(super) fn toggle_read_aloud(&mut self, cx: &mut Context<Self>) {
        let BodyView::Ready(id, _) = &self.state.body else { return };
        let id = *id;
        if READING.get() == Some(id) {
            VOICE.with(|v| v.borrow().as_ref().map(Voice::stop));
            READING.set(None);
            tracing::info!("reading aloud stopped");
            cx.notify();
            return;
        }
        let BodyView::Ready(_, body) = &self.state.body else { return };
        let Some(m) = self.state.selected() else { return };
        let from = m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default();
        let text = mail_text(&from, &m.subject, &body.text);
        let started = VOICE.with(|v| {
            let mut voice = v.borrow_mut();
            if voice.is_none() {
                *voice = Voice::new();
            }
            match voice.as_ref() {
                Some(voice) => voice.speak(&text),
                None => Err("Windows has no voice for reading aloud".into()),
            }
        });
        match started {
            Ok(()) => {
                tracing::info!(chars = text.len(), "reading a mail aloud");
                READING.set(Some(id));
                self.watch_reading(cx);
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not read aloud");
                self.state.status = crate::state::Status::Error(format!("Could not read aloud: {e}"));
            }
        }
        cx.notify();
    }

    /// The button turns back to "Read aloud" when the voice is done.
    fn watch_reading(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let speaking = VOICE.with(|v| v.borrow().as_ref().is_some_and(Voice::is_speaking));
                if !speaking || READING.get().is_none() {
                    READING.set(None);
                    let failed = VOICE.with(|v| v.borrow().as_ref().and_then(Voice::take_error));
                    let _ = this.update(cx, |view, cx| {
                        if let Some(e) = failed {
                            view.state.status = crate::state::Status::Error(format!("Could not read aloud: {e}"));
                        }
                        cx.notify()
                    });
                    return;
                }
            }
        })
        .detach();
    }
}
