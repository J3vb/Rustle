//! RFC 6068 links. Split on URI delimiters before decoding and keep literal plus signs.

use rustle_protocol::headers::name_line;

use crate::compose_logic::Seed;

/// Decode exactly once. Form decoding would turn an address like a+b into a b.
fn decode(raw: &str) -> Option<String> {
    let mut bytes = raw.bytes();
    let mut result = Vec::with_capacity(raw.len());
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            result.push((hi * 16 + lo) as u8);
        } else {
            result.push(b);
        }
    }
    String::from_utf8(result).ok()
}

fn header(raw: &str) -> Option<String> {
    let value = decode(raw)?;
    if value.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return None;
    }
    Some(value)
}

fn recipients(field: &mut String, raw: &str) -> Option<()> {
    // Blanks in a link must not push an address out of the field's sight.
    let value = name_line(&header(raw)?);
    if !value.is_empty() {
        if !field.is_empty() {
            field.push_str(", ");
        }
        field.push_str(&value);
    }
    Some(())
}

/// Only fill fields the user can review. Compose reveals Bcc when it has a value.
pub(in crate::view) fn prefill(rest: &str) -> Option<Seed> {
    let rest = rest.split_once('#').map_or(rest, |(s, _)| s);
    let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut seed = Seed::default();
    recipients(&mut seed.to, to)?;
    for item in query.split('&').filter(|s| !s.is_empty()) {
        let (key, value) = item.split_once('=')?;
        match header(key)?.to_ascii_lowercase().as_str() {
            "to" => recipients(&mut seed.to, value)?,
            "cc" => recipients(&mut seed.cc, value)?,
            "bcc" => recipients(&mut seed.bcc, value)?,
            "subject" => seed.subject = header(value)?,
            "body" => {
                let body = decode(value)?;
                if body.chars().any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n')) {
                    return None;
                }
                seed.body = body.replace("\r\n", "\n").replace('\r', "\n");
            }
            _ => {}
        }
    }
    Some(seed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_tags_and_unicode_and_only_prefills_reviewable_fields() {
        let seed = prefill(
            "info%2Bbestelling@example.org?to=a+b@example.org&CC=c%40example.org&bcc=b@example.org\
             &Subject=%C3%A9%20%26%20%252B&body=One%0D%0ATwo%3F&attach=secret&from=other",
        )
        .unwrap();
        assert_eq!(seed.to, "info+bestelling@example.org, a+b@example.org");
        assert_eq!(seed.cc, "c@example.org");
        assert_eq!(seed.bcc, "b@example.org");
        assert_eq!(seed.subject, "é & %2B");
        assert_eq!(seed.body, "One\nTwo?");
        assert!(seed.attachment_names.is_empty());
    }

    /// Review 22 Dec 2026 (B2): spaces in a link hid all but the last address.
    #[test]
    fn a_link_cannot_hide_an_address_behind_spaces() {
        let seed = prefill(&format!("a@evil.example,{}b@example.be", "%20".repeat(300))).unwrap();
        assert_eq!(seed.to, "a@evil.example, b@example.be");
    }

    #[test]
    fn rejects_bad_escapes_and_control_characters_in_headers() {
        for bad in ["a%GG@x", "a%FF@x", "a%@x", "a%0Ab@x", "?cc=a%00@x", "?subject=a%0D%0ABcc:b@x"] {
            assert!(prefill(bad).is_none());
        }
    }
}
