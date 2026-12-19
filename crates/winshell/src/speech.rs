//! Read a mail aloud with the voice Windows has (SAPI). The text is always spoken
//! as plain text: markup in a mail can't change the voice, its speed or its volume.

/// True where [`Voice::new`] can work.
pub const AVAILABLE: bool = cfg!(windows);

/// The voice lives on a thread of its own (see `worker`): the window's thread only
/// waits for answers.
pub struct Voice {
    #[cfg(windows)]
    voice: crate::worker::Worker<windows::Win32::Media::Speech::ISpVoice>,
    /// Why the last reading could not start, once known (see [`Voice::take_error`]).
    #[cfg(windows)]
    error: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    /// True while a `speak` request is pending or active; cleared on error, `stop`, or `SPRS_DONE`.
    #[cfg(windows)]
    active: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Monotonic generation bumped on every `speak`/`stop` so an earlier failing or completing
    /// request cannot clear state belonging to a newer `speak`.
    #[cfg(windows)]
    epoch: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[cfg_attr(windows, expect(unsafe_code, reason = "SAPI calls into Windows; each block says why it is safe"))]
impl Voice {
    /// `None` where there is no voice.
    pub fn new() -> Option<Self> {
        #[cfg(windows)]
        {
            use windows::Win32::Media::Speech::{ISpVoice, SpVoice};
            use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
            let voice = crate::worker::Worker::start("read-aloud", || {
                // SAFETY: makes a fresh in-process COM object; the worker's thread joined COM.
                match unsafe { CoCreateInstance::<_, ISpVoice>(&SpVoice, None, CLSCTX_INPROC_SERVER) } {
                    Ok(voice) => Some(voice),
                    Err(e) => {
                        tracing::warn!(error = %e, "Windows has no voice to read aloud");
                        None
                    }
                }
            })?;
            Some(Self { voice, error: Default::default(), active: Default::default(), epoch: Default::default() })
        }
        #[cfg(not(windows))]
        None
    }

    /// Start reading `text`; whatever was being read stops. Returns at once; only a
    /// voice that is gone is an error here.
    pub fn speak(&self, text: &str) -> Result<(), String> {
        #[cfg(windows)]
        {
            use std::sync::atomic::Ordering;

            use windows::Win32::Media::Speech::{SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK};
            if !self.voice.is_alive() {
                self.active.store(false, Ordering::SeqCst);
                return Err("the Windows voice stopped".into());
            }
            let my_epoch = self.epoch.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
            *self.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.active.store(true, Ordering::SeqCst);
            let text: String = text.chars().filter(|&c| c != '\0').collect();
            let flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32;
            // Not waited for: the first time, the voice takes a while to load, and it then
            // speaks anyway. A failure comes back through `take_error`.
            let error = self.error.clone();
            let active = self.active.clone();
            let epoch = self.epoch.clone();
            self.voice.tell(move |voice| {
                if epoch.load(Ordering::SeqCst) != my_epoch {
                    return;
                }
                let text = windows::core::HSTRING::from(text);
                // SAFETY: `text` is a valid wide string for the call; SAPI copies it before it
                // returns, also with SPF_ASYNC.
                if let Err(e) = unsafe { voice.Speak(&text, flags, None) } {
                    tracing::warn!(error = %e, "the voice could not read the mail");
                    if epoch.load(Ordering::SeqCst) == my_epoch {
                        *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                        active.store(false, Ordering::SeqCst);
                    }
                }
            });
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let _ = text;
            Err("reading aloud needs Windows".into())
        }
    }

    pub fn stop(&self) {
        #[cfg(windows)]
        {
            use std::sync::atomic::Ordering;

            use windows::Win32::Media::Speech::{SPF_ASYNC, SPF_PURGEBEFORESPEAK};
            self.epoch.fetch_add(1, Ordering::SeqCst);
            *self.error.lock().unwrap_or_else(|e| e.into_inner()) = None;
            self.active.store(false, Ordering::SeqCst);
            let flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32;
            self.voice.tell(move |voice| {
                // SAFETY: a null text with SPF_PURGEBEFORESPEAK is SAPI's documented way to stop.
                let _ = unsafe { voice.Speak(windows::core::PCWSTR::null(), flags, None) };
            });
        }
    }

    /// Why the last [`Voice::speak`] could not start reading, once (it does not wait for
    /// the voice, so a failure is known only later).
    pub fn take_error(&self) -> Option<String> {
        #[cfg(windows)]
        {
            self.error.lock().unwrap_or_else(|e| e.into_inner()).take()
        }
        #[cfg(not(windows))]
        None
    }

    /// Still reading (or about to start) what [`Voice::speak`] was given.
    pub fn is_speaking(&self) -> bool {
        #[cfg(windows)]
        {
            use std::sync::atomic::Ordering;

            use windows::Win32::Media::Speech::{SPRS_DONE, SPVOICESTATUS};
            if !self.active.load(Ordering::SeqCst) || !self.voice.is_alive() {
                return false;
            }
            let my_epoch = self.epoch.load(Ordering::SeqCst);
            let active = self.active.clone();
            let epoch = self.epoch.clone();
            // Asked twice a second by the window: a short wait, never behind a slow start.
            let speaking = self.voice.ask_within(std::time::Duration::from_millis(100), move |voice| {
                if !active.load(Ordering::SeqCst) || epoch.load(Ordering::SeqCst) != my_epoch {
                    return false;
                }
                let mut status = SPVOICESTATUS::default();
                // SAFETY: `status` lives on the stack for the call; a null bookmark pointer is allowed.
                let ok = unsafe { voice.GetStatus(&mut status, std::ptr::null_mut()) }.is_ok();
                // "Not done" counts while active: the first time, the voice takes a moment before it speaks.
                let still = ok && status.dwRunningState & SPRS_DONE.0 as u32 == 0;
                if !still && epoch.load(Ordering::SeqCst) == my_epoch {
                    active.store(false, Ordering::SeqCst);
                }
                still
            });
            // No answer while the voice is still loading counts as speaking only while active and alive.
            speaking.unwrap_or_else(|| self.active.load(Ordering::SeqCst) && self.voice.is_alive())
        }
        #[cfg(not(windows))]
        false
    }
}

/// What is read for a mail: who sent it, the subject, then the text without quoted
/// lines (the earlier mails a reply carries along).
pub fn mail_text(from: &str, subject: &str, body: &str) -> String {
    let mut out = String::new();
    let from = from.trim();
    if !from.is_empty() {
        out.push_str(&format!("From {from}.\n"));
    }
    let subject = subject.trim();
    if !subject.is_empty() {
        let stop = if subject.ends_with(['.', '?', '!']) { "" } else { "." };
        out.push_str(&format!("{subject}{stop}\n"));
    }
    for line in body.lines() {
        let line = line.trim_end();
        if line.trim_start().starts_with('>') {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim_end().replace('\0', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_lines_are_skipped_and_sender_and_subject_come_first() {
        let text = mail_text("Anna", "Lunch?", "Friday at noon?\n\n> On Monday you wrote:\n>> old\nSee you");
        assert_eq!(text, "From Anna.\nLunch?\nFriday at noon?\n\nSee you");
        assert_eq!(mail_text(" ", "", "Hi"), "Hi");
        assert!(mail_text("", "Offer", "").starts_with("Offer."));
    }

    #[test]
    fn embedded_nuls_are_stripped_from_spoken_text() {
        assert_eq!(mail_text("A\0nna", "Sub\0ject", "Hello\0 world"), "From Anna.\nSubject.\nHello world");
    }

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_there_is_no_voice() {
        assert!(Voice::new().is_none());
    }
}
