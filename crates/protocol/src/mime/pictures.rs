//! The pictures inside a mail that its text and page ask for by name (`cid:…`).

use std::collections::HashMap;

use mail_parser::{Message, MessagePart};

use super::{MAX_INLINE_IMAGE_BYTES, mime_of};

/// The pictures of one mail by their Content-ID. Made in one pass: measuring a picture
/// reads all of it, and a mail can ask for a hundred thousand that are not there.
pub(super) struct Pictures<'m>(HashMap<String, MessagePart<'m>>);

impl<'m> Pictures<'m> {
    /// For two pictures with the same name the first one counts, too large ones not at all.
    pub(super) fn of(msg: &'m Message<'m>) -> Self {
        let mut by_name = HashMap::new();
        for part in msg.html_body().chain(msg.attachments()) {
            let Some(id) = part.content_id().map(str::trim) else { continue };
            let name = id.strip_prefix('<').and_then(|s| s.strip_suffix('>')).unwrap_or(id).trim();
            if name.is_empty() || !mime_of(&part).starts_with("image/") {
                continue;
            }
            let name = name.to_ascii_lowercase();
            if !by_name.contains_key(&name) && part.decoded_len() <= MAX_INLINE_IMAGE_BYTES {
                by_name.insert(name, part);
            }
        }
        Self(by_name)
    }

    /// The picture with this name (in lower case) as (mime type, bytes).
    pub(super) fn get(&self, name: &str) -> Option<(String, Vec<u8>)> {
        let part = self.0.get(name)?;
        let bytes = part.decoded().into_owned();
        (bytes.len() <= MAX_INLINE_IMAGE_BYTES).then(|| (mime_of(part), bytes))
    }
}
