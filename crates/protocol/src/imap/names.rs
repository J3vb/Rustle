//! Search keys and folder names as they go over the wire to the IMAP server.

use std::borrow::Cow;

use crate::ProtocolError;

/// Reject IMAP search keys containing control characters or unbalanced grouping/quoting.
pub(crate) fn validate_search_key(key: &str) -> Result<(), ProtocolError> {
    if key.trim().is_empty() || key.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(ProtocolError::Imap(async_imap::error::Error::Bad("invalid IMAP search key".into())));
    }
    let mut depth = 0i32;
    let mut in_quotes = false;
    let mut escaped = false;
    for b in key.bytes() {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if in_quotes => escaped = true,
            b'"' => in_quotes = !in_quotes,
            // `{N}` starts a literal: the server would read the next command as its text.
            b'{' | b'}' if !in_quotes => {
                return Err(ProtocolError::Imap(async_imap::error::Error::Bad("literal in IMAP search key".into())));
            }
            b'(' if !in_quotes => depth += 1,
            b')' if !in_quotes => {
                depth -= 1;
                if depth < 0 {
                    return Err(ProtocolError::Imap(async_imap::error::Error::Bad(
                        "unbalanced IMAP search key".into(),
                    )));
                }
            }
            _ => {}
        }
    }
    if in_quotes || depth != 0 {
        return Err(ProtocolError::Imap(async_imap::error::Error::Bad("unterminated IMAP search key".into())));
    }
    Ok(())
}

/// Encode a canonical mailbox path (Modified UTF-7 from storage/`LIST`, or raw UTF-8) for the wire:
/// - When `UTF8=ACCEPT` is enabled (RFC 6855 §3), servers expect raw UTF-8, so stored Modified UTF-7
///   paths (e.g. `Caf&AOk-`, `Tom &- Jerry`) are decoded to UTF-8.
/// - Otherwise, non-ASCII UTF-8 paths are encoded as RFC 3501 Modified UTF-7 while ASCII paths
///   (including already-encoded Modified UTF-7) pass through unchanged.
pub(crate) fn encode_wire_mailbox(path: &str, utf8_enabled: bool) -> Cow<'_, str> {
    if utf8_enabled {
        if path.contains('&') { Cow::Owned(rustle_domain::decode_folder_name(path)) } else { Cow::Borrowed(path) }
    } else if path.is_ascii() {
        Cow::Borrowed(path)
    } else {
        Cow::Owned(rustle_domain::encode_folder_name(path))
    }
}

/// The text of a name or delimiter from `LIST` as the server means it. imap-proto 0.17 hands
/// a quoted string over with its escapes: `\"` for a quote and `\\` for a backslash
/// (RFC 3501). A literal has none and looks the same here, so only text that can have stood
/// in quotes is touched: every quote and backslash in it part of such a pair.
pub(crate) fn unescape_quoted(text: &str) -> Cow<'_, str> {
    if !text.contains('\\') {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(escaped @ ('"' | '\\')) => out.push(escaped),
                _ => return Cow::Borrowed(text),
            },
            '"' => return Cow::Borrowed(text),
            other => out.push(other),
        }
    }
    Cow::Owned(out)
}

/// Normalize a server `LIST` mailbox name into Rustle's canonical Modified UTF-7 path form so
/// stored folder paths stay identical whether or not `ENABLE UTF8=ACCEPT` was negotiated.
pub(crate) fn canonical_mailbox(name: &str, utf8_enabled: bool) -> String {
    if utf8_enabled { rustle_domain::encode_folder_name(name) } else { name.to_string() }
}
