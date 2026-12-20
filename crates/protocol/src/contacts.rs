//! Contacts as Rustle keeps them, and reading vCards (CardDAV).

use std::borrow::Cow;

/// One contact from an address book.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RemoteContact {
    /// Where it lives on the server: card URL or the provider's id.
    pub source: String,
    /// Changes whenever the contact changes.
    pub etag: String,
    pub name: String,
    pub emails: Vec<String>,
}

/// Lines joined back together (a line starting with a space continues the one before).
fn unfold(text: &str) -> impl Iterator<Item = Cow<'_, str>> {
    let mut lines = text.lines().peekable();
    std::iter::from_fn(move || {
        let mut line = Cow::Borrowed(lines.next()?);
        while let Some(next) = lines.next_if(|next| next.starts_with([' ', '\t'])) {
            line.to_mut().push_str(&next[1..]);
        }
        Some(line)
    })
}

/// A CardDAV resource has one ETag, so it must contain exactly one complete
/// card. Check logical lines so a folded note cannot introduce a boundary.
pub(crate) fn single_vcard(text: &str) -> bool {
    let boundary = |line: &str, marker: &str| {
        line.split_once(':').is_some_and(|(key, value)| {
            key.eq_ignore_ascii_case(marker) && value.trim().eq_ignore_ascii_case("VCARD")
        })
    };
    let mut lines = unfold(text.trim());
    if !lines.next().is_some_and(|line| boundary(&line, "BEGIN")) {
        return false;
    }
    let mut ended = false;
    for line in lines {
        if ended || boundary(&line, "BEGIN") {
            return false;
        }
        ended = boundary(&line, "END");
    }
    ended
}

fn unescape(v: &str) -> String {
    let mut out = String::new();
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push(' '),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn split_vcard_line(line: &str) -> Option<(&str, &str)> {
    let mut in_quotes = false;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => return Some((&line[..i], &line[i + 1..])),
            _ => {}
        }
    }
    None
}

fn split_unescaped_semicolons(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            ';' => {
                out.push(&value[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&value[start..]);
    out
}

fn valid_vcard_email(s: &str) -> bool {
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else { return false };
    !local.is_empty() && !domain.is_empty() && !domain.contains('@') && domain.contains('.')
}

/// Name and email addresses from one vCard (version 3 or 4).
pub fn parse_vcard(text: &str) -> Option<(String, Vec<String>)> {
    if !single_vcard(text) {
        return None;
    }
    let (mut full, mut structured, mut org) = (None, None, None);
    let mut emails = Vec::new();
    for line in unfold(text.trim()) {
        let Some((key, value)) = split_vcard_line(&line) else { continue };
        let name = key.split(';').next().unwrap_or("").rsplit('.').next().unwrap_or("").to_ascii_uppercase();
        match name.as_str() {
            "FN" => full = Some(crate::headers::one_line(&unescape(value))),
            "N" => {
                let parts: Vec<String> = split_unescaped_semicolons(value)
                    .into_iter()
                    .map(|p| crate::headers::one_line(&unescape(p)))
                    .collect();
                let given = parts.get(1).cloned().unwrap_or_default();
                let family = parts.first().cloned().unwrap_or_default();
                structured = Some(format!("{given} {family}").trim().to_string());
            }
            "ORG" => {
                let first = split_unescaped_semicolons(value).into_iter().next().unwrap_or("");
                org = Some(crate::headers::one_line(&unescape(first)));
            }
            "EMAIL" => {
                let raw = crate::headers::one_line(&unescape(value));
                let trimmed = raw.trim();
                let v = if trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")) {
                    trimmed[7..].trim().to_string()
                } else {
                    trimmed.to_string()
                };
                if valid_vcard_email(&v) && !emails.iter().any(|e: &String| e.eq_ignore_ascii_case(&v)) {
                    emails.push(v);
                }
            }
            _ => {}
        }
    }
    let name = [full, structured, org].into_iter().flatten().find(|n| !n.is_empty()).unwrap_or_default();
    Some((name, emails))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_card_can_have_folded_values_but_not_another_card() {
        let card = "begin:vcard\r\nFN:Test\r\nNOTE:Text\r\n BEGIN:VCARD\r\nEND:VCARD\r\n";
        assert_eq!(parse_vcard(card).unwrap().0, "Test");
        assert!(parse_vcard(&format!("{card}{card}")).is_none());
        assert!(parse_vcard(&format!("BEGIN:VCARD\n{card}END:VCARD")).is_none());
        assert!(parse_vcard(&format!("{card}BEGIN:VCARD")).is_none());
    }

    #[test]
    fn reads_names_and_addresses() {
        let card = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Ann Janssens\r\nN:Janssens;Ann;;;\r\n\
            item1.EMAIL;TYPE=INTERNET:ann@example.net\r\nEMAIL;TYPE=work:ann.j@exam\r\n ple.org\r\nEND:VCARD\r\n";
        let (name, emails) = parse_vcard(card).unwrap();
        assert_eq!(name, "Ann Janssens");
        assert_eq!(emails, vec!["ann@example.net", "ann.j@example.org"]);
    }

    #[test]
    fn falls_back_to_structured_name_then_company() {
        let n = "BEGIN:VCARD\nVERSION:4.0\nN:Peeters;Bart;;;\nEND:VCARD\n";
        assert_eq!(parse_vcard(n).unwrap().0, "Bart Peeters");
        let org = "BEGIN:VCARD\nFN:\nORG:Bakkerij De Molen\\, Gent;Sales\nEMAIL:info@example.be\nEND:VCARD";
        assert_eq!(parse_vcard(org).unwrap(), ("Bakkerij De Molen, Gent".into(), vec!["info@example.be".into()]));
        assert_eq!(parse_vcard("not a card"), None);
        assert_eq!(parse_vcard("BEGIN:VCARD\nFN:Truncated\n"), None);
    }

    #[test]
    fn strips_mailto_case_insensitively_and_deduplicates() {
        let card = "BEGIN:VCARD\nFN:Bo\nEMAIL:MAILTO:bo@example.com\nEMAIL:BO@example.com\nEND:VCARD\n";
        assert_eq!(parse_vcard(card).unwrap(), ("Bo".into(), vec!["bo@example.com".into()]));
    }

    #[test]
    fn quoted_param_colon_and_escaped_semicolon_are_parsed() {
        let card = "BEGIN:VCARD\nFN;ALTID=\"urn:uuid:1\":Alice\nEMAIL;LABEL=\"a:b\":alice@example.com\nEMAIL:bad address@x\nEND:VCARD\n";
        assert_eq!(parse_vcard(card).unwrap(), ("Alice".into(), vec!["alice@example.com".into()]));
        let org = "BEGIN:VCARD\nORG:A\\;B Co;Dept\nEMAIL:x@example.com\nEND:VCARD\n";
        assert_eq!(parse_vcard(org).unwrap(), ("A;B Co".into(), vec!["x@example.com".into()]));
    }
}
