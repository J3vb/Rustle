//! Safe links: before a web link from a mail is opened, look for the tricks that
//! phishing mail uses. The text of the link shows one site and the link goes to another,
//! the address hides the real site behind an `@`, the site is a bare IP address, or its
//! name uses letters from other alphabets that look like ours ("pаypal" with a Cyrillic а).
//!
//! No network: everything is read from the address and the text the mail shows.

use url::{Host, Url};

/// Something about a link that the user should know before it opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Concern {
    /// The mail shows this web address, but the link goes to another site.
    Mismatch { shown: String },
    /// Text before an `@` in the address, which makes it look like another site.
    HiddenSite,
    /// The site is a bare number (IP address) instead of a name.
    IpAddress,
    /// The site's name uses letters of other alphabets that can look like ours.
    LookAlike,
}

impl Concern {
    /// One sentence in plain words. `site` is where the link really goes.
    pub fn explain(&self, site: &str) -> String {
        match self {
            Concern::Mismatch { shown } => format!("The mail shows {shown}, but the link goes to {site}."),
            Concern::HiddenSite => format!("The address hides its real site. It goes to {site}."),
            Concern::IpAddress => format!("The link goes to a number ({site}) instead of a site name."),
            Concern::LookAlike => {
                format!("The site name uses letters that look like normal ones but are not. It is really {site}.")
            }
        }
    }
}

/// What was found about one link.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinkCheck {
    /// The site the link really goes to, as the browser will see it (`xn--` form for
    /// names in other alphabets). Empty for links that are not web addresses.
    pub site: String,
    pub concerns: Vec<Concern>,
}

impl LinkCheck {
    pub fn is_fine(&self) -> bool {
        self.concerns.is_empty()
    }
}

/// Look at a web link before it opens. `shown` are the texts the mail shows for it
/// (more than one when the same address is linked from several places). Links that are
/// not `http`/`https` get no concerns here.
pub fn check(url: &str, shown: &[String]) -> LinkCheck {
    let Ok(parsed) = Url::parse(url.trim()) else { return LinkCheck::default() };
    if !matches!(parsed.scheme(), "http" | "https") {
        return LinkCheck::default();
    }
    let Some(host) = parsed.host() else { return LinkCheck::default() };
    let site = host.to_string().to_ascii_lowercase();
    let mut concerns = Vec::new();
    for text in shown {
        if let Some(shown_site) = shown_site(text)
            && !same_site(&shown_site, &site)
            && !concerns.iter().any(|c| matches!(c, Concern::Mismatch { shown } if *shown == shown_site))
        {
            concerns.push(Concern::Mismatch { shown: shown_site });
        }
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        concerns.push(Concern::HiddenSite);
    }
    match host {
        Host::Ipv4(_) | Host::Ipv6(_) => concerns.push(Concern::IpAddress),
        Host::Domain(name) => {
            if name.split('.').any(|label| label.starts_with("xn--")) {
                concerns.push(Concern::LookAlike);
            }
        }
    }
    LinkCheck { site, concerns }
}

/// The address to hand to the system's browser: read as a browser reads it and written
/// out again, so only a clean `http`/`https` address reaches the shell. `None` for
/// anything else.
pub fn clean_web_address(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some()).then(|| parsed.to_string())
}

/// Endings that are common enough that a text like "shop.be" is surely a web address
/// and not a file name like "invoice.pdf".
const KNOWN_ENDINGS: &[&str] = &[
    "com", "net", "org", "info", "biz", "io", "co", "app", "dev", "shop", "online", "store", "site", "xyz", "me", "tv",
    "eu", "be", "nl", "de", "fr", "uk", "lu", "es", "it", "pt", "at", "ch", "dk", "se", "no", "fi", "pl", "cz", "ie",
    "us", "ca", "au", "nz", "jp", "cn", "in", "br", "ru", "gov", "edu",
];

/// The site a link's text shows, when the text is a web address ("www.bank.be",
/// "https://bank.be/login", "bank.com"). `None` for ordinary words like "Click here".
pub fn shown_site(text: &str) -> Option<String> {
    let t = text.trim().trim_end_matches(['.', ',', ';', ':', '!', '?', ')', '>']).trim_start_matches(['(', '<']);
    if t.is_empty() || t.chars().any(char::is_whitespace) || t.contains('@') {
        return None;
    }
    let lower = t.to_lowercase();
    let has_scheme = lower.starts_with("http://") || lower.starts_with("https://");
    let full = if has_scheme { t.to_string() } else { format!("https://{t}") };
    let parsed = Url::parse(&full).ok()?;
    let host = match parsed.host()? {
        Host::Domain(d) => d.to_ascii_lowercase(),
        // "3.50" reads as an IP address too: only an address written out in full counts.
        Host::Ipv4(ip) => return (has_scheme || lower.starts_with(&ip.to_string())).then(|| ip.to_string()),
        Host::Ipv6(ip) => return has_scheme.then(|| format!("[{ip}]")),
    };
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    let ending = labels[labels.len() - 1];
    let ending_ok = ending.len() >= 2 && ending.chars().all(|c| c.is_ascii_alphabetic()) || ending.starts_with("xn--");
    if !ending_ok {
        return None;
    }
    let sure = has_scheme || host.starts_with("www.") || KNOWN_ENDINGS.contains(&ending);
    sure.then_some(host)
}

/// True when both names belong to the same site: "www.bank.be" and "login.bank.be" do,
/// "bank.be" and "bank.be.evil.net" do not.
pub fn same_site(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_end_matches('.').to_ascii_lowercase(), b.trim_end_matches('.').to_ascii_lowercase());
    a == b || base_name(&a) == base_name(&b)
}

/// The name a site is registered under: the last two parts ("bank.be"), or three where
/// the country uses a second level ("bank.co.uk").
fn base_name(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    if n <= 2 {
        return host;
    }
    let second = labels[n - 2];
    let country = labels[n - 1].len() == 2;
    let keep = if country && matches!(second, "co" | "com" | "org" | "net" | "gov" | "ac" | "edu" | "ltd" | "plc") {
        3
    } else {
        2
    };
    if n <= keep {
        return host;
    }
    let skip: usize = labels[..n - keep].iter().map(|l| l.len() + 1).sum();
    &host[skip..]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|t| t.to_string()).collect()
    }

    #[test]
    fn plain_link_with_ordinary_text_is_fine() {
        let c = check("https://www.bank.be/login", &shown(&["Log in here"]));
        assert!(c.is_fine());
        assert_eq!(c.site, "www.bank.be");
    }

    #[test]
    fn text_with_the_same_site_is_fine() {
        for text in ["www.bank.be", "bank.be", "https://bank.be/", "login.bank.be", "HTTPS://WWW.BANK.BE."] {
            assert!(check("https://secure.bank.be/x?y=1", &shown(&[text])).is_fine(), "{text}");
        }
    }

    #[test]
    fn text_that_shows_another_site_is_a_mismatch() {
        let c = check("https://bank.be.evil.net/login", &shown(&["www.bank.be"]));
        assert_eq!(c.concerns, vec![Concern::Mismatch { shown: "www.bank.be".into() }]);
        assert_eq!(c.site, "bank.be.evil.net");
        assert_eq!(
            c.concerns[0].explain(&c.site),
            "The mail shows www.bank.be, but the link goes to bank.be.evil.net."
        );
    }

    #[test]
    fn mismatch_is_named_once_for_texts_that_repeat() {
        let c = check("https://evil.net/", &shown(&["paypal.com", "https://paypal.com", "Click"]));
        assert_eq!(c.concerns, vec![Concern::Mismatch { shown: "paypal.com".into() }]);
    }

    #[test]
    fn two_level_country_names_are_kept_apart() {
        assert!(!same_site("bank.co.uk", "evil.co.uk"));
        assert!(same_site("www.bank.co.uk", "login.bank.co.uk"));
        assert!(!same_site("bank.be", "bank.be.evil.net"));
    }

    #[test]
    fn words_and_file_names_are_not_web_addresses() {
        for text in ["Click here", "invoice.pdf", "version 1.2", "3.50", "jan@bank.be", "", "a.b", "report.docx"] {
            assert_eq!(shown_site(text), None, "{text}");
        }
        assert_eq!(shown_site("(www.shop.example)").as_deref(), Some("www.shop.example"));
        assert_eq!(shown_site("shop.be,").as_deref(), Some("shop.be"));
    }

    #[test]
    fn text_before_an_at_sign_hides_the_site() {
        let c = check("https://www.bank.be@evil.net/login", &[]);
        assert_eq!(c.site, "evil.net");
        assert_eq!(c.concerns, vec![Concern::HiddenSite]);
    }

    #[test]
    fn bare_ip_addresses_are_named() {
        assert_eq!(check("http://192.168.10.5/pay", &[]).concerns, vec![Concern::IpAddress]);
        assert_eq!(check("http://[::1]:8080/", &[]).concerns, vec![Concern::IpAddress]);
    }

    #[test]
    fn letters_from_other_alphabets_are_named() {
        // The "а" is Cyrillic.
        let c = check("https://pаypal.com/", &shown(&["Pay now"]));
        assert_eq!(c.concerns, vec![Concern::LookAlike]);
        assert!(c.site.starts_with("xn--"), "{}", c.site);
        // And the text that shows the real paypal.com is a mismatch too.
        let c = check("https://pаypal.com/", &shown(&["paypal.com"]));
        assert!(c.concerns.contains(&Concern::Mismatch { shown: "paypal.com".into() }));
    }

    #[test]
    fn only_clean_web_addresses_go_to_the_browser() {
        assert_eq!(
            clean_web_address(" https://Bank.be/a b?c=\"d\" ").as_deref(),
            Some("https://bank.be/a%20b?c=%22d%22")
        );
        for no in ["javascript:alert(1)", "file:///c:/x", "https://", "\\\\host\\share", "ms-settings:", ""] {
            assert_eq!(clean_web_address(no), None, "{no}");
        }
    }

    #[test]
    fn mail_and_other_links_are_not_checked() {
        assert!(check("mailto:a@evil.net", &shown(&["bank.be"])).is_fine());
        assert!(check("not a url", &[]).is_fine());
        assert!(check("ftp://192.168.0.1/", &[]).is_fine());
    }
}
