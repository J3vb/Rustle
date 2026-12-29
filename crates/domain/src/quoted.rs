//! What a reply or forward carries to keep the original's formatting.

use serde::{Deserialize, Serialize};

use crate::MessageId;

/// What the engine needs to build the HTML of a reply or forward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedOriginal {
    pub message: MessageId,
    /// The HTML of what the user wrote, without the quote.
    pub own_html: String,
    /// The lines above the quote ("On … wrote:", or the forwarded mail's header).
    pub heading: String,
    /// A reply indents the original, a forward does not.
    pub reply: bool,
}

/// A picture shown inside the HTML as `cid:…`.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InlinePicture {
    pub cid: String,
    pub mime: String,
    #[serde(with = "base64_bytes")]
    pub data: Vec<u8>,
}

impl std::fmt::Debug for InlinePicture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "InlinePicture({}, {} bytes)", self.mime, self.data.len())
    }
}

mod base64_bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(data: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(data))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        STANDARD.decode(String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}
