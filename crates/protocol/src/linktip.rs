//! What the small box under the mouse says about a link in a mail: the site it goes to,
//! the whole address, and a warning when the safe-links checks ([`crate::safelink`])
//! find a trick. The same words are used in the clean view and in the original look.

use crate::safelink::{self, Concern};

/// The longest address the box shows. Longer ones are cut in the middle, so the site at
/// the start and the end of the address both stay in view.
pub const MAX_ADDRESS: usize = 300;

/// The words of the box for one link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkTip {
    /// First line, in bold: the site, or "Write to …" for a mail address.
    pub title: String,
    /// The explanation of what is wrong with the link, when something is.
    pub warning: Option<String>,
    /// The whole address (cut in the middle past [`MAX_ADDRESS`]). Empty for a mail address.
    pub address: String,
}

/// The box for a link to `url`. `shown` are the texts the mail shows for that link, for
/// the check that the text and the link name the same site. `None` for links that lead
/// nowhere a click would go (not a web or mail address).
pub fn link_tip(url: &str, shown: &[String]) -> Option<LinkTip> {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("mailto:") {
        let to = url[7..].split('?').next().unwrap_or_default();
        let to = crate::headers::one_line(&percent_decoded(to));
        if to.is_empty() {
            return None;
        }
        return Some(LinkTip {
            title: format!("Write to {}", cut_middle(&to, 80)),
            warning: None,
            address: String::new(),
        });
    }
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return None;
    }
    let check = safelink::check(url, shown);
    if check.site.is_empty() {
        return None;
    }
    let address = cut_middle(&crate::headers::one_line(url), MAX_ADDRESS);
    // A very long site name loses its start, never its end: the end is the real site.
    let site = keep_end(&check.site, MAX_SITE);
    if check.is_fine() {
        return Some(LinkTip { title: plain_site(&site), warning: None, address });
    }
    let reasons: Vec<String> = check.concerns.iter().map(|c| explain_short(c, &site)).collect();
    Some(LinkTip { title: format!("Careful: goes to {site}"), warning: Some(reasons.join(" ")), address })
}

/// The longest site name the box's first line shows (Windows cuts a tooltip title at 99).
const MAX_SITE: usize = 80;

/// `text` with its start left out when it is longer than `max` characters.
fn keep_end(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let end: String = text.chars().skip(count - (max - 1)).collect();
    format!("…{end}")
}

/// The site as people write it: without a leading `www.`.
fn plain_site(site: &str) -> String {
    site.strip_prefix("www.").filter(|rest| rest.contains('.')).unwrap_or(site).to_string()
}

/// The reason in a few words, for a small box (the warning card says more).
fn explain_short(concern: &Concern, site: &str) -> String {
    match concern {
        Concern::Mismatch { shown } => format!("The mail shows {shown}, the link goes somewhere else."),
        Concern::HiddenSite => "The address hides its real site.".to_string(),
        Concern::IpAddress => format!("The link goes to a number ({site}), not a site name."),
        Concern::LookAlike => "The site name uses look-alike letters.".to_string(),
    }
}

/// `text` with the middle left out when it is longer than `max` characters.
pub fn cut_middle(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max || max < 3 {
        return text.to_string();
    }
    let keep = max - 1;
    let head = keep * 2 / 3;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}…{end}")
}

/// `%40` read as `@`; anything that is not valid UTF-8 afterwards stays as written.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex =
            (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn a_web_link_shows_its_site_and_whole_address() {
        let tip = link_tip("https://www.coolblue.be/en/track?order=1", &shown(&["Track your order"])).unwrap();
        assert_eq!(tip.title, "coolblue.be");
        assert_eq!(tip.address, "https://www.coolblue.be/en/track?order=1");
        assert_eq!(tip.warning, None);
    }

    #[test]
    fn a_link_whose_text_names_another_site_warns() {
        let tip = link_tip("https://paypa1-login.ru/verify", &shown(&["Log in at paypal.com"])).unwrap();
        assert_eq!(tip.title, "Careful: goes to paypa1-login.ru");
        assert_eq!(tip.warning.as_deref(), Some("The mail shows paypal.com, the link goes somewhere else."));
        assert_eq!(tip.address, "https://paypa1-login.ru/verify");
    }

    #[test]
    fn a_bare_number_address_warns() {
        let tip = link_tip("http://192.168.4.20/login", &[]).unwrap();
        assert!(tip.title.starts_with("Careful"), "{tip:?}");
        assert!(tip.warning.unwrap().contains("192.168.4.20"));
    }

    #[test]
    fn a_mail_link_says_who_it_writes_to() {
        let tip = link_tip("mailto:help%40shop.example?subject=Hi", &[]).unwrap();
        assert_eq!(tip.title, "Write to help@shop.example");
        assert!(tip.address.is_empty());
        assert_eq!(link_tip("mailto:?subject=x", &[]), None);
    }

    #[test]
    fn links_that_go_nowhere_get_no_box() {
        for url in ["javascript:alert(1)", "file:///c:/x", "", "#top", "http://"] {
            assert_eq!(link_tip(url, &[]), None, "{url}");
        }
    }

    #[test]
    fn a_long_address_keeps_its_start_and_end() {
        let url = format!("https://shop.example/{}end", "a".repeat(400));
        let tip = link_tip(&url, &[]).unwrap();
        assert_eq!(tip.address.chars().count(), MAX_ADDRESS);
        assert!(tip.address.starts_with("https://shop.example/"));
        assert!(tip.address.ends_with("end"));
        assert!(tip.address.contains('…'));
    }

    #[test]
    fn cutting_never_splits_a_letter() {
        let text = "é".repeat(50);
        let cut = cut_middle(&text, 10);
        assert_eq!(cut.chars().count(), 10);
        assert_eq!(cut_middle("short", 10), "short");
    }

    #[test]
    fn mailto_nul_and_bidi_controls_are_stripped() {
        let tip = link_tip("mailto:real@bank.be%00@evil.example", &[]).unwrap();
        assert!(!tip.title.contains('\0'));
        assert!(tip.title.contains("evil.example"), "NUL cannot truncate the shown address: {}", tip.title);
    }

    #[test]
    fn a_very_long_site_name_keeps_its_end_in_the_title() {
        let host = format!(
            "www.bank.be.{}.evil.example",
            "x".repeat(60)
                .chars()
                .collect::<Vec<_>>()
                .chunks(20)
                .map(|c| c.iter().collect::<String>())
                .collect::<Vec<_>>()
                .join(".")
        );
        let url = format!("https://{host}/login?{}", "q".repeat(120));
        let tip = link_tip(&url, &[]).unwrap();
        assert!(tip.title.ends_with("evil.example"), "{}", tip.title);
        assert!(tip.title.chars().count() <= 99, "{}", tip.title);
    }
}
