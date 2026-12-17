//! Contacts as Rustle keeps them, and reading vCards (CardDAV).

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
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        match (line.strip_prefix([' ', '\t']), lines.last_mut()) {
            (Some(rest), Some(last)) => last.push_str(rest),
            _ => lines.push(line.to_string()),
        }
    }
    lines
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

/// Name and email addresses from vCard text (version 3 or 4). The first card counts.
pub fn parse_vcard(text: &str) -> Option<(String, Vec<String>)> {
    let mut in_card = false;
    let (mut full, mut structured, mut org) = (None, None, None);
    let mut emails = Vec::new();
    for line in unfold(text) {
        let Some((key, value)) = line.split_once(':') else { continue };
        let name = key.split(';').next().unwrap_or("").rsplit('.').next().unwrap_or("").to_ascii_uppercase();
        match name.as_str() {
            "BEGIN" if value.trim().eq_ignore_ascii_case("VCARD") => in_card = true,
            "END" if value.trim().eq_ignore_ascii_case("VCARD") => break,
            _ if !in_card => {}
            "FN" => full = Some(unescape(value).trim().to_string()),
            "N" => {
                let parts: Vec<String> = value.split(';').map(|p| unescape(p).trim().to_string()).collect();
                let given = parts.get(1).cloned().unwrap_or_default();
                let family = parts.first().cloned().unwrap_or_default();
                structured = Some(format!("{given} {family}").trim().to_string());
            }
            "ORG" => org = Some(unescape(value.split(';').next().unwrap_or("")).trim().to_string()),
            "EMAIL" => {
                let raw = unescape(value);
                let trimmed = raw.trim();
                let v = if trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")) {
                    trimmed[7..].trim().to_string()
                } else {
                    trimmed.to_string()
                };
                if v.contains('@') && !emails.iter().any(|e: &String| e.eq_ignore_ascii_case(&v)) {
                    emails.push(v);
                }
            }
            _ => {}
        }
    }
    if !in_card {
        return None;
    }
    let name = [full, structured, org].into_iter().flatten().find(|n| !n.is_empty()).unwrap_or_default();
    Some((name, emails))
}

#[cfg(test)]
mod tests {
    use super::*;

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
    }

    #[test]
    fn strips_mailto_case_insensitively_and_deduplicates() {
        let card = "BEGIN:VCARD\nFN:Bo\nEMAIL:MAILTO:bo@example.com\nEMAIL:BO@example.com\nEND:VCARD\n";
        assert_eq!(parse_vcard(card).unwrap(), ("Bo".into(), vec!["bo@example.com".into()]));
    }
}
