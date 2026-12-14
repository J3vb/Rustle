//! Leaving a mailing list: what the mail's `List-Unsubscribe` headers offer (RFC 2369,
//! RFC 8058), and the checks before Rustle acts on them. No I/O.

use rustle_domain::Unsubscribe;
use url::{Host, Url};

/// Longer addresses are ignored: no real list needs them.
const MAX_ADDRESS: usize = 2048;

/// The ways to unsubscribe that the headers of this mail offer. `None` when it offers none.
pub fn from_raw(raw: &[u8]) -> Option<Unsubscribe> {
    let (list, post) = list_headers(raw);
    let list = list?;
    let one_click_allowed =
        post.is_some_and(|p| p.split(',').any(|v| v.trim().eq_ignore_ascii_case("List-Unsubscribe=One-Click")));
    let mut found = Unsubscribe::default();
    for address in addresses(&list) {
        let lower = address.to_ascii_lowercase();
        if lower.starts_with("mailto:") {
            if found.mail.is_none() && mailto(&address).is_some() {
                found.mail = Some(address);
            }
        } else if lower.starts_with("https://") || lower.starts_with("http://") {
            if Url::parse(&address).is_err() {
                continue;
            }
            if one_click_allowed && found.one_click.is_none() && one_click_target(&address).is_some() {
                found.one_click = Some(address.clone());
            }
            if found.web.is_none() {
                found.web = Some(address);
            }
        }
    }
    (found != Unsubscribe::default()).then_some(found)
}

/// The values of `List-Unsubscribe` and `List-Unsubscribe-Post` in the top headers.
fn list_headers(raw: &[u8]) -> (Option<String>, Option<String>) {
    let end = find(raw, b"\r\n\r\n").or_else(|| find(raw, b"\n\n")).unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut fields: Vec<String> = Vec::new();
    for line in head.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = fields.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
        } else {
            fields.push(line.trim_end().to_string());
        }
    }
    let value = |name: &str| {
        fields.iter().find_map(|f| {
            let (key, value) = f.split_once(':')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim().to_string())
        })
    };
    (value("List-Unsubscribe"), value("List-Unsubscribe-Post"))
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The addresses between `<` and `>`, in order.
fn addresses(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find('<') {
        let Some(len) = rest[start + 1..].find('>') else { break };
        let address: String = rest[start + 1..start + 1 + len].chars().filter(|c| !c.is_whitespace()).collect();
        if !address.is_empty() && address.len() <= MAX_ADDRESS {
            out.push(address);
        }
        rest = &rest[start + 1 + len + 1..];
    }
    out
}

/// A mail to send to leave the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailtoParts {
    pub to: String,
    pub subject: String,
    pub body: String,
}

/// Read a `mailto:` address: one recipient, and the subject and text it asks for
/// ("unsubscribe" when it asks for none). `None` when it has no plain address.
pub fn mailto(address: &str) -> Option<MailtoParts> {
    let rest = address.get(7..).filter(|_| address[..7].eq_ignore_ascii_case("mailto:"))?;
    let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
    let to = decode(to)?.trim().to_string();
    let plain = to.split('@').count() == 2
        && !to.starts_with('@')
        && !to.ends_with('@')
        && !to
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || hides(c) || matches!(c, ',' | ';' | '<' | '>' | '"'));
    if !plain {
        return None;
    }
    let mut subject = String::new();
    let mut body = String::new();
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = decode(value).unwrap_or_default();
        let value: String = value.chars().filter(|c| *c == '\n' || !(c.is_control() || hides(*c))).collect();
        if key.eq_ignore_ascii_case("subject") {
            subject = value.replace('\n', " ");
        } else if key.eq_ignore_ascii_case("body") {
            body = value;
        }
    }
    if subject.trim().is_empty() {
        subject = "unsubscribe".into();
    }
    Some(MailtoParts { to, subject, body })
}

/// Characters that change how text around them reads (direction marks, invisible
/// spaces): with them a card could show another address or subject than is sent.
fn hides(c: char) -> bool {
    matches!(c, '\u{00AD}' | '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let byte = text.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The site a one-click POST may go to: only `https`, a real name (no IP address,
/// no user name, no local name like `localhost` or `router.lan`), the normal port.
/// `None` for anything else, so a mail cannot make Rustle send a request into your
/// own network.
pub fn one_click_target(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return None;
    }
    let Some(Host::Domain(name)) = url.host() else { return None };
    // A name with a dot at the end is the same site, but the request would look it up
    // again by that other spelling: refused, so the checked address is the one used.
    if name.ends_with('.') {
        return None;
    }
    let name = name.to_ascii_lowercase();
    let local = !name.contains('.')
        || [".localhost", ".local", ".lan", ".home", ".internal", ".intranet", ".corp", ".home.arpa"]
            .iter()
            .any(|end| name.ends_with(end));
    (!local).then_some(name)
}

/// The body of a one-click POST (RFC 8058).
pub const ONE_CLICK_BODY: &str = "List-Unsubscribe=One-Click";

#[cfg(test)]
mod tests {
    use super::*;

    fn mail(headers: &str) -> Vec<u8> {
        format!("From: News <news@shop.example>\r\nSubject: Sale\r\n{headers}\r\nhello\r\n").into_bytes()
    }

    #[test]
    fn one_click_needs_the_post_header() {
        let raw = mail(
            "List-Unsubscribe: <mailto:leave@shop.example?subject=stop>,\r\n <https://shop.example/u/123>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n",
        );
        let u = from_raw(&raw).unwrap();
        assert_eq!(u.one_click.as_deref(), Some("https://shop.example/u/123"));
        assert_eq!(u.web.as_deref(), Some("https://shop.example/u/123"));
        assert_eq!(u.mail.as_deref(), Some("mailto:leave@shop.example?subject=stop"));

        let raw = mail("list-unsubscribe: <https://shop.example/u/123>\r\n");
        let u = from_raw(&raw).unwrap();
        assert_eq!(u.one_click, None, "a web page only, without the POST header");
        assert_eq!(u.web.as_deref(), Some("https://shop.example/u/123"));
    }

    #[test]
    fn no_header_or_nothing_usable_gives_none() {
        assert_eq!(from_raw(&mail("")), None);
        assert_eq!(from_raw(&mail("List-Unsubscribe: <javascript:alert(1)>, <file:///c:/x>\r\n")), None);
        // A header in the body is not a header.
        assert_eq!(from_raw(b"From: a@b.example\r\n\r\nList-Unsubscribe: <https://x.example/>\r\n"), None);
    }

    #[test]
    fn one_click_never_goes_into_your_own_network() {
        for no in [
            "http://shop.example/u",
            "https://192.168.1.1/u",
            "https://[::1]/u",
            "https://localhost/u",
            "https://router.lan/u",
            "https://nas.local/u",
            "https://user@shop.example/u",
            "https://shop.example:8443/u",
            "https://intranet/u",
            "https://shop.example./u",
        ] {
            assert_eq!(one_click_target(no), None, "{no}");
        }
        assert_eq!(one_click_target("https://List.Shop.example/u?id=1").as_deref(), Some("list.shop.example"));
        let raw =
            mail("List-Unsubscribe: <https://192.168.1.1/u>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n");
        let u = from_raw(&raw).unwrap();
        assert_eq!(u.one_click, None);
        assert_eq!(
            u.web.as_deref(),
            Some("https://192.168.1.1/u"),
            "still a page to open, after a card that names its site"
        );
    }

    #[test]
    fn mailto_gives_one_address_and_a_subject() {
        assert_eq!(
            mailto("mailto:leave%2B42@shop.example?subject=Stop%20please&body=bye"),
            Some(MailtoParts { to: "leave+42@shop.example".into(), subject: "Stop please".into(), body: "bye".into() })
        );
        assert_eq!(mailto("MAILTO:leave@shop.example").unwrap().subject, "unsubscribe");
        for no in ["mailto:", "mailto:a@b.example,c@d.example", "mailto:nobody", "mailto:%zz", "https://x.example"] {
            assert_eq!(mailto(no), None, "{no}");
        }
        assert_eq!(mailto("mailto:moc.evil%E2%80%AE@shop.example"), None, "direction marks in the address");
        let turned = mailto("mailto:a@b.example?subject=Stop%E2%80%AEtxt.exe").unwrap();
        assert_eq!(turned.subject, "Stoptxt.exe");
        let odd = mailto("mailto:a@b.example?subject=x%0D%0ABcc:%20evil@x.example").unwrap();
        assert!(!odd.subject.contains('\r') && !odd.subject.contains('\n'), "{:?}", odd.subject);
    }
}
