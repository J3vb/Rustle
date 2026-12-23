//! Text that does not say which character set it is in. Old mail programs send Western
//! European letters like that, as single bytes that are not UTF-8.

use std::borrow::Cow;

use mail_parser::Charset;

/// `bytes` read as windows-1252, when they are not UTF-8 and hold no UTF-8 letter
/// either. `None` otherwise: UTF-8 with one broken byte stays UTF-8.
pub(crate) fn unnamed(bytes: &[u8]) -> Option<String> {
    let mut broken = false;
    for chunk in bytes.utf8_chunks() {
        if !chunk.valid().is_ascii() {
            return None;
        }
        broken |= !chunk.invalid().is_empty();
    }
    broken.then(|| Charset::Windows1252.decode(bytes).into_owned())
}

/// A mail whose header lines are all UTF-8 (or plain ASCII) comes back as it is.
/// Otherwise the header block alone, with the other lines read by [`unnamed`].
/// For reading headers only.
pub(crate) fn readable_head(raw: &[u8]) -> Cow<'_, [u8]> {
    let mut end = 0;
    for line in raw.split_inclusive(|b| *b == b'\n') {
        end += line.len();
        if matches!(line, b"\n" | b"\r\n") {
            break;
        }
    }
    let head = &raw[..end];
    if std::str::from_utf8(head).is_ok() {
        return Cow::Borrowed(raw);
    }
    let mut out = Vec::with_capacity(head.len());
    for line in head.split_inclusive(|b| *b == b'\n') {
        match unnamed(line) {
            Some(text) => out.extend_from_slice(text.as_bytes()),
            None => out.extend_from_slice(line),
        }
    }
    Cow::Owned(out)
}
