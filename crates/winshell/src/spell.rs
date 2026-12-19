//! Spell check with Windows' own spell checker (`ISpellChecker`), the one Word and Edge
//! use, with the user's own dictionary. Only text goes in; nothing leaves the PC.
//! The checker lives on a thread of its own (see `worker`). The calls below may wait
//! for Windows, so the app makes them on its background executor.

use std::ops::Range;

/// True where [`Checker::new`] can work.
pub const AVAILABLE: bool = cfg!(windows);

/// Most suggestions shown for one word.
pub const MAX_SUGGESTIONS: usize = 6;

pub struct Checker {
    #[cfg(windows)]
    inner: crate::worker::Worker<windows::Win32::Globalization::ISpellChecker>,
    language: String,
}

impl Checker {
    /// A checker for `language` (like "nl-BE"), or for Windows' own language when empty.
    /// `None` where there is no spell checker for it.
    pub fn new(language: &str) -> Option<Self> {
        #[cfg(windows)]
        {
            let wanted = language.to_string();
            let (found, found_language) = std::sync::mpsc::sync_channel(1);
            let inner = crate::worker::Worker::start("spell-check", move || {
                let (checker, language) = windows_impl::checker(&wanted)?;
                let _ = found.send(language);
                Some(checker)
            })?;
            // Sent before the worker said it was ready.
            let language = found_language.try_recv().ok()?;
            Some(Self { inner, language })
        }
        #[cfg(not(windows))]
        {
            let _ = language;
            None
        }
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    /// The misspelled words of `text`, as byte ranges, in order. `None` when the checker
    /// fails or times out. Only a complete check can report no mistakes.
    pub fn check(&self, text: &str) -> Option<Vec<Range<usize>>> {
        #[cfg(windows)]
        {
            let owned = text.to_string();
            let units = self.inner.ask(move |checker| windows_impl::check(checker, &owned))?;
            let units = units.map_err(|e| tracing::warn!(error = %e, "Windows spell check failed")).ok()?;
            Some(utf16_ranges_to_bytes(text, &units))
        }
        #[cfg(not(windows))]
        {
            let _ = text;
            Some(Vec::new())
        }
    }

    /// Words that may have been meant, best first.
    pub fn suggest(&self, word: &str) -> Vec<String> {
        #[cfg(windows)]
        {
            let word = word.to_string();
            self.inner.ask(move |checker| windows_impl::suggest(checker, &word)).unwrap_or_default()
        }
        #[cfg(not(windows))]
        {
            let _ = word;
            Vec::new()
        }
    }

    /// Put the word in the user's own dictionary (shared with other Windows programs).
    pub fn add(&self, word: &str) {
        #[cfg(windows)]
        {
            let word = word.to_string();
            self.inner.tell(move |checker| windows_impl::add(checker, &word));
        }
        #[cfg(not(windows))]
        let _ = word;
    }
}

/// The languages Windows can check, like "en-US" and "nl-NL".
pub fn languages() -> Vec<String> {
    #[cfg(windows)]
    {
        crate::worker::once("spell-languages", windows_impl::languages).unwrap_or_default()
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// Turn many places in UTF-16 units (in order, as Windows gives them) into byte ranges,
/// in one walk over the text. Places that don't fall on whole characters are left out.
pub fn utf16_ranges_to_bytes(text: &str, places: &[(u32, u32)]) -> Vec<Range<usize>> {
    // Every place's start and end, in units, with where it goes.
    let mut wanted: Vec<(usize, usize, bool)> = Vec::with_capacity(places.len() * 2);
    for (i, (start, len)) in places.iter().enumerate() {
        wanted.push((*start as usize, i, false));
        wanted.push(((*start as usize).saturating_add(*len as usize), i, true));
    }
    wanted.sort_unstable();
    let mut found: Vec<(Option<usize>, Option<usize>)> = vec![(None, None); places.len()];
    let mut next = 0;
    let mut units = 0usize;
    let mut note = |units: usize, byte: usize, next: &mut usize| {
        while *next < wanted.len() && wanted[*next].0 <= units {
            let (at, i, end) = wanted[*next];
            if at == units {
                if end { found[i].1 = Some(byte) } else { found[i].0 = Some(byte) }
            }
            *next += 1;
        }
    };
    for (byte, c) in text.char_indices() {
        note(units, byte, &mut next);
        units += c.len_utf16();
    }
    note(units, text.len(), &mut next);
    found.into_iter().filter_map(|(a, b)| Some(a?..b?)).filter(|r| r.start < r.end).collect()
}

/// Turn a place in UTF-16 units (what Windows counts in) into a byte range of `text`.
/// `None` when it does not fall on whole characters inside the text.
pub fn utf16_to_bytes(text: &str, start: u32, len: u32) -> Option<Range<usize>> {
    let (start, end) = (start as usize, (start as usize).saturating_add(len as usize));
    let mut units = 0usize;
    let (mut from, mut to) = (None, None);
    for (byte, c) in text.char_indices() {
        if units == start {
            from = Some(byte);
        }
        if units == end {
            to = Some(byte);
            break;
        }
        units += c.len_utf16();
    }
    if units == end && to.is_none() {
        to = Some(text.len());
    }
    if units == start && from.is_none() {
        from = Some(text.len());
    }
    let (from, to) = (from?, to?);
    (from < to).then_some(from..to)
}

/// An ordinary end of enumeration is distinct from a failed Next or property read.
#[cfg(any(windows, test))]
fn collect_errors<E>(mut next: impl FnMut() -> Result<Option<(u32, u32)>, E>) -> Result<Vec<(u32, u32)>, E> {
    let mut out = Vec::new();
    while let Some(range) = next()? {
        out.push(range);
    }
    Ok(out)
}

#[cfg(windows)]
#[expect(unsafe_code, reason = "spell checker calls into Windows; each block says why it is safe")]
mod windows_impl {
    use windows::Win32::Globalization::{
        GetUserDefaultLocaleName, ISpellChecker, ISpellCheckerFactory, ISpellingError, SpellCheckerFactory,
    };
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IEnumString};
    use windows::core::{HSTRING, PWSTR};

    use super::MAX_SUGGESTIONS;

    fn factory() -> Option<ISpellCheckerFactory> {
        // SAFETY: makes a fresh COM object; the worker's thread already joined MTA COM.
        match unsafe { CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER) } {
            Ok(f) => Some(f),
            Err(e) => {
                tracing::warn!(error = %e, "no spell checker in Windows");
                None
            }
        }
    }

    fn windows_language() -> String {
        let mut buf = [0u16; 85];
        // SAFETY: `buf` is a stack buffer of LOCALE_NAME_MAX_LENGTH (85) and Windows is told its size.
        let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
        if n <= 1 {
            return "en-US".into();
        }
        let len = (n as usize).min(buf.len());
        String::from_utf16_lossy(&buf[..len - 1])
    }

    /// Read a string Windows made and free it.
    fn take(p: PWSTR) -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: `p` is a non-null, zero-ended string Windows made for us with CoTaskMemAlloc;
        // it is read once, then freed once, and not used after.
        let s = unsafe { p.to_string() }.unwrap_or_default();
        // SAFETY: see above.
        unsafe { CoTaskMemFree(Some(p.0 as *const _)) };
        s
    }

    fn strings(list: IEnumString, max: usize) -> Vec<String> {
        let mut out = Vec::new();
        while out.len() < max {
            let mut item = [PWSTR::null()];
            let mut got = 0u32;
            // SAFETY: room for one string, and `got` lives on the stack for the call.
            let hr = unsafe { list.Next(&mut item, Some(&mut got)) };
            if hr.is_err() || got == 0 {
                break;
            }
            out.push(take(item[0]));
        }
        out
    }

    /// The checker and the language it checks (Windows' own when `language` is empty).
    pub fn checker(language: &str) -> Option<(ISpellChecker, String)> {
        let factory = factory()?;
        let language = if language.is_empty() { windows_language() } else { language.to_string() };
        let tag = HSTRING::from(language.replace('\0', ""));
        // SAFETY: `tag` is a valid wide string for the call.
        if !unsafe { factory.IsSupported(&tag) }.is_ok_and(|b| b.as_bool()) {
            tracing::info!(%language, "Windows has no spell checker for this language");
            return None;
        }
        // SAFETY: as above.
        match unsafe { factory.CreateSpellChecker(&tag) } {
            Ok(checker) => Some((checker, language)),
            Err(e) => {
                tracing::warn!(error = %e, "could not start the spell checker");
                None
            }
        }
    }

    pub fn check(checker: &ISpellChecker, text: &str) -> windows::core::Result<Vec<(u32, u32)>> {
        // Replace embedded NULs 1:1 with spaces so UTF-16 offsets stay aligned with `text`.
        let clean = if text.contains('\0') { std::borrow::Cow::Owned(text.replace('\0', " ")) } else { text.into() };
        // SAFETY: the text is a valid wide string for the call; COM keeps what it needs.
        let errors = unsafe { checker.Check(&HSTRING::from(clean.as_ref())) }?;
        super::collect_errors(|| {
            let mut error: Option<ISpellingError> = None;
            // SAFETY: `error` lives on the stack and Windows fills it or leaves it None.
            unsafe { errors.Next(&mut error) }.ok()?;
            let Some(error) = error else { return Ok(None) };
            // SAFETY: plain getters on an error object Windows just gave us.
            let range = unsafe { (error.StartIndex()?, error.Length()?) };
            Ok(Some(range))
        })
    }

    pub fn suggest(checker: &ISpellChecker, word: &str) -> Vec<String> {
        let clean = word.replace('\0', "");
        // SAFETY: the word is a valid wide string for the call.
        match unsafe { checker.Suggest(&HSTRING::from(clean)) } {
            Ok(list) => strings(list, MAX_SUGGESTIONS),
            Err(_) => Vec::new(),
        }
    }

    pub fn add(checker: &ISpellChecker, word: &str) {
        let clean = word.replace('\0', "");
        // SAFETY: the word is a valid wide string for the call.
        if let Err(e) = unsafe { checker.Add(&HSTRING::from(clean)) } {
            tracing::warn!(error = %e, "could not add a word to the dictionary");
        }
    }

    pub fn languages() -> Vec<String> {
        let Some(factory) = factory() else { return Vec::new() };
        // SAFETY: a plain call on a live factory; the list it gives is read by `strings`.
        match unsafe { factory.SupportedLanguages() } {
            Ok(list) => strings(list, usize::MAX),
            Err(_) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_enumeration_is_never_a_clean_or_partial_check() {
        let mut results = [Ok(Some((3, 5))), Err("Windows failed")].into_iter();
        assert_eq!(collect_errors(|| results.next().unwrap()), Err("Windows failed"));
        assert_eq!(collect_errors(|| Ok::<_, ()>(None)), Ok(Vec::new()));
    }

    #[test]
    fn windows_places_become_byte_ranges() {
        let text = "Hé 😀 wrld";
        // "wrld" starts after "Hé " (3 units) + the emoji (2 units) + a space.
        assert_eq!(utf16_to_bytes(text, 6, 4), Some(9..13));
        assert_eq!(&text[9..13], "wrld");
        assert_eq!(utf16_to_bytes(text, 0, 2), Some(0..3), "é is 2 bytes");
        assert_eq!(utf16_to_bytes(text, 4, 1), None, "half an emoji");
        assert_eq!(utf16_to_bytes(text, 9, 5), None, "past the end");
        assert_eq!(utf16_to_bytes(text, 3, 0), None, "empty");
        assert_eq!(utf16_ranges_to_bytes(text, &[(0, 2), (4, 1), (6, 4), (9, 5)]), vec![0..3, 9..13]);
    }

    /// Ask until Windows answers. A slow machine (CI) may answer later than the
    /// worker waits; that is "no answer this time", which these tests are not about.
    #[cfg(windows)]
    fn answered<R>(mut ask: impl FnMut() -> Option<R>) -> R {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            if let Some(answer) = ask() {
                return answer;
            }
            assert!(std::time::Instant::now() < deadline, "Windows' spell checker never answered");
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }

    /// The real spell checker of the Windows CI machine (English is always there).
    /// Flaky on CI (PR 132): a slow first Suggest gave no answer in time, which looked
    /// like no suggestions.
    #[cfg(windows)]
    #[test]
    fn windows_finds_a_misspelled_word_and_suggests_one() {
        let Some(checker) = Checker::new("en-US") else { panic!("no en-US spell checker") };
        let text = "This sentense is fine.";
        let wrong = answered(|| checker.check(text));
        assert_eq!(wrong, vec![5..13]);
        let suggested = answered(|| Some(checker.suggest("sentense")).filter(|s| !s.is_empty()));
        assert!(suggested.iter().any(|s| s == "sentence"), "{suggested:?}");
        assert!(languages().iter().any(|l| l.starts_with("en")));
    }

    /// CI crash (PR 126): a checker made on a thread without COM of its own lived in
    /// the shared apartment that another thread (the virus check's) held open. When
    /// that thread left COM, the checker died and the next use crashed the tests.
    #[cfg(windows)]
    #[test]
    #[expect(unsafe_code, reason = "plays the other thread that joins and leaves COM")]
    fn a_checker_outlives_another_thread_leaving_com() {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
        let (joined_tx, joined_rx) = std::sync::mpsc::channel();
        let (leave_tx, leave_rx) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            // SAFETY: plain call; undone below on this same thread.
            let ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
            joined_tx.send(()).unwrap();
            leave_rx.recv().unwrap();
            if ok {
                // SAFETY: matches the successful CoInitializeEx on this thread.
                unsafe { CoUninitialize() };
            }
        });
        joined_rx.recv().unwrap();
        let checker = std::thread::spawn(move || {
            let checker = Checker::new("en-US").expect("an en-US spell checker");
            leave_tx.send(()).unwrap();
            other.join().unwrap();
            answered(|| checker.check("This sentense is fine."))
        });
        assert_eq!(checker.join().unwrap(), vec![5..13]);
    }
}
