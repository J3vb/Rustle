//! "Read aloud": Windows' own voice reads the open mail. Where there is no voice
//! (other systems, or Windows without one) the button is not there.
//!
//! The reading stops with the Stop button or Ctrl+Shift+U, and also by itself when the
//! mail is no longer the one on screen (another mail, a delete or move, another folder,
//! the Calendar or Contacts screen), when Rustle locks or goes to the tray, and when
//! the window that started it closes.

use std::cell::RefCell;
use std::time::Duration;

use gpui::{Context, EntityId, KeyBinding, Window, actions};
use rustle_domain::MessageId;
#[cfg(not(test))]
use rustle_winshell::speech::Voice;
use rustle_winshell::speech::{AVAILABLE, mail_text};
#[cfg(test)]
use tests::FakeVoice as Voice;

use super::actions::{Act, Button};
use super::{MailView, Screen};
use crate::icons::Icon;
use crate::state::BodyView;

actions!(rustle_read_aloud, [ReadAloud]);

/// The key for Read aloud / Stop reading (the same as in Edge).
const KEY: &str = "ctrl-shift-u";

pub(super) fn key_bindings() -> Vec<KeyBinding> {
    vec![KeyBinding::new(KEY, ReadAloud, Some("MailView && MailScreen"))]
}

/// What the view needs from a voice; a fake one stands in for Windows in tests.
pub(super) trait Speaker {
    fn speak(&self, text: &str) -> Result<(), String>;
    fn stop(&self);
    fn is_speaking(&self) -> bool;
    fn take_error(&self) -> Option<String>;
}

#[cfg(not(test))]
impl Speaker for Voice {
    fn speak(&self, text: &str) -> Result<(), String> {
        Voice::speak(self, text)
    }
    fn stop(&self) {
        Voice::stop(self);
    }
    fn is_speaking(&self) -> bool {
        Voice::is_speaking(self)
    }
    fn take_error(&self) -> Option<String> {
        Voice::take_error(self)
    }
}

/// The voice, and which mail it reads for which window.
pub(super) struct Reading<S, W> {
    /// Made at the first use and kept: making a voice takes a moment.
    voice: Option<S>,
    /// The window (its view) and the mail, while the voice reads.
    now: Option<(W, MessageId)>,
    /// Counts the starts, so an old watch knows a newer reading took over.
    round: u64,
}

/// What a watch finds when it looks at the voice.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Check {
    /// Still reading: look again later.
    Reading,
    /// Done or stopped; `Some` when the voice could not read.
    Done(Option<String>),
    /// A newer reading took over: this watch can end quietly.
    Replaced,
}

impl<S: Speaker, W: Copy + Eq> Reading<S, W> {
    pub(super) const fn new() -> Self {
        Self { voice: None, now: None, round: 0 }
    }

    /// Is mail `id` being read (in any window)?
    pub(super) fn reads(&self, id: MessageId) -> bool {
        self.now.is_some_and(|(_, now)| now == id)
    }

    /// Start reading `text` for mail `id` in `window`. `make` makes the voice the first time.
    /// Returns the round, for [`Reading::check`].
    pub(super) fn start(
        &mut self,
        window: W,
        id: MessageId,
        text: &str,
        make: impl FnOnce() -> Option<S>,
    ) -> Result<u64, String> {
        if self.voice.is_none() {
            self.voice = make();
        }
        let Some(voice) = &self.voice else { return Err("Windows has no voice for reading aloud".into()) };
        voice.speak(text)?;
        self.round += 1;
        self.now = Some((window, id));
        Ok(self.round)
    }

    /// Stop whatever is read. True when something was being read.
    pub(super) fn stop(&mut self) -> bool {
        if self.now.take().is_none() {
            return false;
        }
        if let Some(voice) = &self.voice {
            voice.stop();
        }
        true
    }

    /// Stop when `window` started the reading and `shown` (the mail it shows now) is
    /// not that mail any more. True when it stopped.
    pub(super) fn keep_in_step(&mut self, window: W, shown: Option<MessageId>) -> bool {
        match self.now {
            Some((w, id)) if w == window && shown != Some(id) => self.stop(),
            _ => false,
        }
    }

    /// Stop when `window` started the reading (that window is gone).
    pub(super) fn stop_for(&mut self, window: W) -> bool {
        match self.now {
            Some((w, _)) if w == window => self.stop(),
            _ => false,
        }
    }

    /// Is reading `round` still going?
    pub(super) fn check(&mut self, round: u64) -> Check {
        if round != self.round {
            return Check::Replaced;
        }
        if self.now.is_some() && self.voice.as_ref().is_some_and(S::is_speaking) {
            return Check::Reading;
        }
        self.now = None;
        Check::Done(self.voice.as_ref().and_then(S::take_error))
    }

    /// Stop and let go of the voice.
    pub(super) fn let_go(&mut self) {
        self.stop();
        self.voice = None;
    }
}

thread_local! {
    static READING: RefCell<Reading<Voice, EntityId>> = const { RefCell::new(Reading::new()) };
}

/// Stop reading (the window went to the tray, or Rustle locks).
pub fn stop_reading() {
    if READING.with_borrow_mut(Reading::stop) {
        tracing::info!("reading aloud stopped");
    }
}

/// Stop, and let go of the voice, at the end (see `spellcheck::let_go`).
pub fn let_go_of_voice() {
    READING.with_borrow_mut(Reading::let_go);
}

impl MailView {
    /// The Read aloud / Stop reading button for the open mail. It is there while the
    /// text still loads too (a click then does nothing), so the row does not jump.
    /// While it reads, the button is lit and stays in the row when the row folds.
    pub(super) fn read_aloud_button(&self) -> Option<Button> {
        if !AVAILABLE {
            return None;
        }
        let reading = match &self.state.body {
            BodyView::Ready(id, _) => READING.with_borrow(|r| r.reads(*id)),
            _ => false,
        };
        Some(if reading {
            Button::new(Act::ReadAloud, "read-aloud", Icon::StopReading, "Stop reading", "Ctrl Shift U").lit().main()
        } else {
            Button::new(Act::ReadAloud, "read-aloud", Icon::Speaker, "Read aloud", "Ctrl Shift U")
        })
    }

    /// Ctrl+Shift+U.
    pub(super) fn read_aloud_key(&mut self, _: &ReadAloud, _: &mut Window, cx: &mut Context<Self>) {
        if AVAILABLE {
            self.toggle_read_aloud(cx);
        }
    }

    /// Only the message pane has the voice controls. A context menu can itself
    /// contain Stop, so opening it must leave the current reading alone.
    pub(super) fn voice_can_read(&self, id: MessageId) -> bool {
        (self.reader || self.screen == Screen::Mail)
            && self.compose.is_none()
            && !self.show_drafts
            && !self.show_outbox
            && !self.show_snoozed
            && self.state.reading().is_some_and(|mail| mail.id == id)
    }

    /// Called on every draw: stop when the mail that is read is no longer on screen.
    /// `shown` is the mail in the reading pane (also while it loads again).
    pub(super) fn sync_reading(&self, shown: Option<MessageId>, cx: &Context<Self>) {
        let shown = shown.filter(|id| self.voice_can_read(*id));
        if READING.with_borrow_mut(|r| r.keep_in_step(cx.entity_id(), shown)) {
            tracing::info!("reading aloud stopped: the mail is no longer on screen");
        }
    }

    pub(super) fn voice_text(&self) -> Option<String> {
        let BodyView::Ready(id, body) = &self.state.body else { return None };
        if !self.voice_can_read(*id) {
            return None;
        }
        let m = self.state.reading()?;
        let from = m.from.as_ref().map(|a| a.display().to_string()).unwrap_or_default();
        Some(mail_text(&from, &m.subject, &body.text))
    }

    pub(super) fn toggle_read_aloud(&mut self, cx: &mut Context<Self>) {
        let BodyView::Ready(id, _) = &self.state.body else { return };
        let id = *id;
        if READING.with_borrow(|r| r.reads(id)) {
            stop_reading();
            cx.notify();
            return;
        }
        let Some(text) = self.voice_text() else { return };
        match READING.with_borrow_mut(|r| r.start(cx.entity_id(), id, &text, Voice::new)) {
            Ok(round) => {
                tracing::info!(chars = text.len(), "reading a mail aloud");
                self.watch_reading(round, cx);
            }
            Err(e) => {
                tracing::warn!(error = %e, "could not read aloud");
                self.state.status = crate::state::Status::Error(format!("Could not read aloud: {e}"));
            }
        }
        cx.notify();
    }

    /// The button turns back to "Read aloud" when the voice is done, and the reading
    /// stops when the window is gone.
    fn watch_reading(&mut self, round: u64, cx: &mut Context<Self>) {
        let me = cx.entity_id();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                if this.upgrade().is_none() {
                    if READING.with_borrow_mut(|r| r.stop_for(me)) {
                        tracing::info!("reading aloud stopped: the window closed");
                    }
                    return;
                }
                let failed = match READING.with_borrow_mut(|r| r.check(round)) {
                    Check::Reading => continue,
                    Check::Replaced => return,
                    Check::Done(failed) => failed,
                };
                let _ = this.update(cx, |view, cx| {
                    if let Some(e) = failed {
                        view.state.status = crate::state::Status::Error(format!("Could not read aloud: {e}"));
                    }
                    cx.notify()
                });
                return;
            }
        })
        .detach();
    }
}

/// Verify the same utterance is still playing, without a stop or restart.
#[cfg(test)]
pub(super) fn assert_reading(id: MessageId, text: &str) {
    READING.with_borrow(|r| {
        let voice = r.voice.as_ref().expect("test voice was started");
        assert!(r.reads(id));
        assert!(voice.is_speaking());
        assert_eq!(voice.said.borrow().as_slice(), [text]);
    });
}

#[cfg(test)]
pub(super) fn assert_stopped(text: &str) {
    READING.with_borrow(|r| {
        let voice = r.voice.as_ref().expect("test voice was started");
        assert!(r.now.is_none());
        assert!(!voice.is_speaking());
        assert_eq!(voice.said.borrow().as_slice(), [text, "<stop>"]);
    });
    let_go_of_voice();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell as Log};
    use std::rc::Rc;

    /// A voice that writes down what it was told.
    #[derive(Default)]
    pub(super) struct FakeVoice {
        pub(super) said: Rc<Log<Vec<String>>>,
        speaking: Rc<Cell<bool>>,
        error: Rc<Log<Option<String>>>,
        fail_to_start: bool,
    }

    impl FakeVoice {
        pub(super) fn new() -> Option<Self> {
            Some(Self::default())
        }
    }

    impl Speaker for FakeVoice {
        fn speak(&self, text: &str) -> Result<(), String> {
            if self.fail_to_start {
                return Err("voice is gone".into());
            }
            self.said.borrow_mut().push(text.to_string());
            self.speaking.set(true);
            Ok(())
        }
        fn stop(&self) {
            self.said.borrow_mut().push("<stop>".into());
            self.speaking.set(false);
        }
        fn is_speaking(&self) -> bool {
            self.speaking.get()
        }
        fn take_error(&self) -> Option<String> {
            self.error.borrow_mut().take()
        }
    }

    struct Setup {
        reading: Reading<FakeVoice, u8>,
        said: Rc<Log<Vec<String>>>,
        speaking: Rc<Cell<bool>>,
        error: Rc<Log<Option<String>>>,
    }

    fn setup() -> Setup {
        let voice = FakeVoice::default();
        let (said, speaking, error) = (voice.said.clone(), voice.speaking.clone(), voice.error.clone());
        let mut reading = Reading::new();
        reading.voice = Some(voice);
        Setup { reading, said, speaking, error }
    }

    const MAIN: u8 = 1;
    const POP_OUT: u8 = 2;
    const A: MessageId = MessageId(10);
    const B: MessageId = MessageId(11);

    fn stops(s: &Setup) -> usize {
        s.said.borrow().iter().filter(|t| *t == "<stop>").count()
    }

    #[test]
    fn stop_button_stops_and_a_second_stop_does_nothing() {
        let mut s = setup();
        s.reading.start(MAIN, A, "Hello", || None).unwrap();
        assert!(s.reading.reads(A));
        assert!(s.reading.stop());
        assert!(!s.reading.reads(A));
        assert!(!s.speaking.get());
        assert!(!s.reading.stop());
        assert_eq!(stops(&s), 1);
    }

    #[test]
    fn another_mail_or_no_mail_on_screen_stops_the_reading() {
        let mut s = setup();
        s.reading.start(MAIN, A, "Hello", || None).unwrap();
        // The same mail (also while it loads again) keeps reading.
        assert!(!s.reading.keep_in_step(MAIN, Some(A)));
        assert!(s.speaking.get());
        // Another mail selected, or the one after a delete or move.
        assert!(s.reading.keep_in_step(MAIN, Some(B)));
        assert!(!s.speaking.get());

        s.reading.start(MAIN, A, "Hello", || None).unwrap();
        // Mail closed, another folder with nothing selected, or the Calendar screen.
        assert!(s.reading.keep_in_step(MAIN, None));
        assert!(!s.reading.reads(A));
        assert_eq!(stops(&s), 2);
    }

    #[test]
    fn a_window_that_did_not_start_the_reading_does_not_stop_it() {
        let mut s = setup();
        s.reading.start(POP_OUT, A, "Hello", || None).unwrap();
        assert!(!s.reading.keep_in_step(MAIN, Some(B)));
        assert!(!s.reading.keep_in_step(MAIN, None));
        assert!(!s.reading.stop_for(MAIN));
        assert!(s.reading.reads(A));
        // The pop-out window closes: its reading stops.
        assert!(s.reading.stop_for(POP_OUT));
        assert!(!s.speaking.get());
    }

    #[test]
    fn lock_tray_and_quit_stop_the_voice() {
        let mut s = setup();
        s.reading.start(MAIN, A, "Hello", || None).unwrap();
        s.reading.let_go();
        assert!(!s.speaking.get());
        assert_eq!(stops(&s), 1);
        assert!(s.reading.voice.is_none());
    }

    #[test]
    fn the_watch_sees_done_failed_and_replaced() {
        let mut s = setup();
        let first = s.reading.start(MAIN, A, "One", || None).unwrap();
        assert_eq!(s.reading.check(first), Check::Reading);
        let second = s.reading.start(MAIN, B, "Two", || None).unwrap();
        assert_eq!(s.reading.check(first), Check::Replaced);
        s.speaking.set(false);
        *s.error.borrow_mut() = Some("no sound".into());
        assert_eq!(s.reading.check(second), Check::Done(Some("no sound".into())));
        assert!(!s.reading.reads(B));
        // Stopped by hand: the watch ends without an error.
        let third = s.reading.start(MAIN, A, "Three", || None).unwrap();
        s.reading.stop();
        assert_eq!(s.reading.check(third), Check::Done(None));
    }

    #[test]
    fn the_voice_is_made_once_and_a_failed_start_reads_nothing() {
        let mut reading: Reading<FakeVoice, u8> = Reading::new();
        assert!(reading.start(MAIN, A, "Hi", || None).is_err());
        assert!(!reading.reads(A));
        let made = Cell::new(0);
        let make = || {
            made.set(made.get() + 1);
            Some(FakeVoice::default())
        };
        reading.start(MAIN, A, "Hi", make).unwrap();
        reading.start(MAIN, B, "Hi", || unreachable!("the voice is kept")).unwrap();
        assert_eq!(made.get(), 1);

        let mut broken: Reading<FakeVoice, u8> = Reading::new();
        let err = broken.start(MAIN, A, "Hi", || Some(FakeVoice { fail_to_start: true, ..Default::default() }));
        assert_eq!(err, Err("voice is gone".into()));
        assert!(!broken.reads(A));
    }
}
