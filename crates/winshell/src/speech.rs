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
}

#[cfg_attr(windows, expect(unsafe_code, reason = "SAPI calls into Windows; each block says why it is safe"))]
impl Voice {
    /// `None` where there is no voice.
    pub fn new() -> Option<Self> {
        #[cfg(windows)]
        {
            use windows::Win32::Media::Speech::{ISpVoice, SpVoice};
            use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
            let voice = crate::worker::Worker::start("read-aloud", || {
                // SAFETY: makes a fresh COM object; the worker's thread has COM (`com::ensure`).
                match unsafe { CoCreateInstance::<_, ISpVoice>(&SpVoice, None, CLSCTX_ALL) } {
                    Ok(voice) => Some(voice),
                    Err(e) => {
                        tracing::warn!(error = %e, "Windows has no voice to read aloud");
                        None
                    }
                }
            })?;
            Some(Self { voice, error: Default::default() })
        }
        #[cfg(not(windows))]
        None
    }

    /// Start reading `text`; whatever was being read stops. Returns at once; only a
    /// voice that is gone is an error here.
    pub fn speak(&self, text: &str) -> Result<(), String> {
        #[cfg(windows)]
        {
            use windows::Win32::Media::Speech::{SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK};
            let text = text.to_string();
            let flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0 | SPF_IS_NOT_XML.0) as u32;
            // Not waited for: the first time, the voice takes a while to load, and it then
            // speaks anyway. A failure comes back through `take_error`.
            let error = self.error.clone();
            self.voice.tell(move |voice| {
                let text = windows::core::HSTRING::from(text);
                // SAFETY: `text` is a valid wide string for the call; SAPI copies it before it
                // returns, also with SPF_ASYNC.
                if let Err(e) = unsafe { voice.Speak(&text, flags, None) } {
                    tracing::warn!(error = %e, "the voice could not read the mail");
                    *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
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
            use windows::Win32::Media::Speech::{SPF_ASYNC, SPF_PURGEBEFORESPEAK};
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
            use windows::Win32::Media::Speech::{SPRS_DONE, SPVOICESTATUS};
            // Asked twice a second by the window: a short wait, never behind a slow start.
            let speaking = self.voice.ask_within(std::time::Duration::from_millis(100), |voice| {
                let mut status = SPVOICESTATUS::default();
                // SAFETY: `status` lives on the stack for the call; a null bookmark pointer is allowed.
                let ok = unsafe { voice.GetStatus(&mut status, std::ptr::null_mut()) }.is_ok();
                // "Not done" counts: the first time, the voice takes a moment before it speaks.
                ok && status.dwRunningState & SPRS_DONE.0 as u32 == 0
            });
            // No answer (the voice is still loading or busy) counts as speaking: the Stop
            // button stays.
            speaking.unwrap_or(true)
        }
        #[cfg(not(windows))]
        false
    }
}

/// What is read for a mail: who sent it, the subject, then the text without quoted
/// lines (the earlier mails a reply carries along).
pub fn mail_text(from: &str, subject: &str, body: &str) -> String {
    let mut out = String::new();
    if !from.trim().is_empty() {
        out.push_str(&format!("From {}.\n", from.trim()));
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
    out.trim_end().to_string()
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

    #[cfg(not(windows))]
    #[test]
    fn elsewhere_there_is_no_voice() {
        assert!(Voice::new().is_none());
    }
}
