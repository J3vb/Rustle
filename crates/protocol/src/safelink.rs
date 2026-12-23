//! Safe links: before a web link from a mail is opened, look for the tricks that
//! phishing mail uses. The text of the link shows one site and the link goes to another,
//! the address hides the real site behind an `@`, the site is a bare IP address, or its
//! name uses letters from other alphabets that look like ours ("pаypal" with a Cyrillic а).
//!
//! No network: everything is read from the address and the text the mail shows.

use std::collections::HashSet;

use rustle_domain::Span;
use url::{Host, Url};

/// Sites a warning names at most. Two that differ already make one.
const MAX_MISMATCHES: usize = 16;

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
    /// The address to open: always the link itself. A wrapper link (Microsoft Safe Links,
    /// Google's redirect) is checked by the address it wraps, but still opened through
    /// the wrapper, so its own check at click time keeps working.
    pub open: String,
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
    let open = url.to_string();
    let Ok(mut parsed) = Url::parse(url.trim()) else { return LinkCheck { open, ..Default::default() } };
    let mut suspicious_wrapper = false;
    let mut outer_userinfo = false;
    let mut extra_targets: Vec<Url> = Vec::new();
    for _ in 0..3 {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            outer_userinfo = true;
        }
        match unwrapped(&parsed) {
            Unwrap::One(inner) => parsed = inner,
            Unwrap::Conflicting(targets) => {
                suspicious_wrapper = true;
                let mut iter = targets.into_iter();
                if let Some(first) = iter.next() {
                    parsed = first;
                }
                extra_targets.extend(iter);
            }
            Unwrap::None => break,
        }
    }
    if !matches!(unwrapped(&parsed), Unwrap::None) {
        suspicious_wrapper = true;
    }
    if !matches!(parsed.scheme(), "http" | "https") {
        return LinkCheck { open, ..Default::default() };
    }
    let Some(host) = parsed.host() else { return LinkCheck { open, ..Default::default() } };
    let mut site = host.to_string().to_ascii_lowercase();
    let mut concerns = Vec::new();
    let shown_list = distinct_sites(shown.iter().flat_map(|text| shown_sites(text)));
    let check_target = |target: &Url, concerns: &mut Vec<Concern>| -> Option<(String, bool)> {
        if !matches!(target.scheme(), "http" | "https") {
            return None;
        }
        let host = target.host()?;
        let t_site = host.to_string().to_ascii_lowercase();
        let mut risky = false;
        for shown_site in &shown_list {
            if !same_site(shown_site, &t_site) {
                risky = true;
                if concerns.len() >= MAX_MISMATCHES {
                    break;
                }
                if !concerns.iter().any(|c| matches!(c, Concern::Mismatch { shown } if *shown == *shown_site)) {
                    concerns.push(Concern::Mismatch { shown: shown_site.clone() });
                }
            }
        }
        if !target.username().is_empty() || target.password().is_some() {
            risky = true;
            if !concerns.contains(&Concern::HiddenSite) {
                concerns.push(Concern::HiddenSite);
            }
        }
        match host {
            Host::Ipv4(_) | Host::Ipv6(_) => {
                risky = true;
                if !concerns.contains(&Concern::IpAddress) {
                    concerns.push(Concern::IpAddress);
                }
            }
            Host::Domain(name) => {
                if name.split('.').any(|label| label.starts_with("xn--")) {
                    risky = true;
                    if !concerns.contains(&Concern::LookAlike) {
                        concerns.push(Concern::LookAlike);
                    }
                }
            }
        }
        Some((t_site, risky))
    };

    let primary_risky = check_target(&parsed, &mut concerns).is_some_and(|(_, r)| r);
    for alt in &extra_targets {
        if let Some((alt_site, alt_risky)) = check_target(alt, &mut concerns)
            && alt_risky
            && !primary_risky
        {
            site = alt_site;
        }
    }
    if (suspicious_wrapper || outer_userinfo) && !concerns.contains(&Concern::HiddenSite) {
        concerns.push(Concern::HiddenSite);
    }
    if url.chars().any(is_bidi_control) && !concerns.contains(&Concern::LookAlike) {
        concerns.push(Concern::LookAlike);
    }
    LinkCheck { site, open, concerns }
}

/// True when `url` is a known redirect wrapper (Microsoft Safe Links or Google `/url`)
/// or contains bidi control characters — used by scam checks to avoid unsafe host dedup.
pub(crate) fn is_wrapper_or_bidi(url: &str) -> bool {
    if url.chars().any(is_bidi_control) {
        return true;
    }
    Url::parse(url.trim()).ok().is_some_and(|u| !matches!(unwrapped(&u), Unwrap::None))
}

enum Unwrap {
    None,
    One(Url),
    Conflicting(Vec<Url>),
}

/// The address inside a wrapper link that passes the click on after its own check: Microsoft 365's
/// Safe Links (`*.safelinks.protection.outlook.com/?url=…`) and Google's
/// `www.google.com/url?q=…`. `None` for every other link.
fn unwrapped(url: &Url) -> Unwrap {
    let Some(host) = url.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()) else {
        return Unwrap::None;
    };
    let keys: &[&str] =
        if host == "safelinks.protection.outlook.com" || host.ends_with(".safelinks.protection.outlook.com") {
            &["url"]
        } else if matches!(host.as_str(), "www.google.com" | "google.com") && url.path() == "/url" {
            &["q", "url"]
        } else {
            return Unwrap::None;
        };
    let mut targets: Vec<Url> = Vec::new();
    for (k, v) in url.query_pairs() {
        if !keys.iter().any(|want| k.eq_ignore_ascii_case(want)) {
            continue;
        }
        if let Ok(inner) = Url::parse(&v)
            && matches!(inner.scheme(), "http" | "https")
        {
            targets.push(inner);
        }
    }
    let Some(first) = targets.first().cloned() else { return Unwrap::None };
    if targets.iter().skip(1).any(|other| other != &first) { Unwrap::Conflicting(targets) } else { Unwrap::One(first) }
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// The address to hand to the system's browser: read as a browser reads it and written
/// out again, so only a clean `http`/`https` address reaches the shell. `None` for
/// anything else.
pub fn clean_web_address(url: &str) -> Option<String> {
    let parsed = Url::parse(url.trim()).ok()?;
    (matches!(parsed.scheme(), "http" | "https") && parsed.host().is_some()).then(|| parsed.to_string())
}

/// Invisible characters (Unicode "format" characters) that can hide inside a link's
/// text to make "paypal.com" fail to read as an address.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}'
        | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0000}'..='\u{E007F}')
}

/// Endings that are common enough that a word like "shop.be" is surely a web address
/// and not a file name like "invoice.pdf" or "README.md". Words with `www.` or
/// `https://` count whatever their ending.
const KNOWN_ENDINGS: &[&str] = &[
    "com", "net", "org", "info", "biz", "io", "co", "app", "dev", "shop", "online", "store", "site", "xyz", "me", "tv",
    "ai", "eu", "be", "nl", "de", "fr", "uk", "lu", "es", "it", "pt", "at", "ch", "dk", "se", "no", "fi", "pl", "cz",
    "ie", "us", "ca", "au", "nz", "jp", "cn", "in", "br", "ru", "gov", "edu", "bank", "email", "link", "click",
];

/// Every site the text of a link shows: each word of it that is a web address.
pub fn shown_sites(text: &str) -> Vec<String> {
    let clean: String = text.chars().filter(|c| !is_invisible(*c)).collect();
    let mut out: Vec<String> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    for word in clean.split(|c: char| c.is_whitespace() || matches!(c, '|' | '•' | '→' | '—' | '–')) {
        if let Some(site) = shown_site(word)
            && known.insert(site.clone())
        {
            out.push(site);
        }
    }
    out
}

/// The site one word of a link's text shows, when it is a web address ("www.bank.be",
/// "https://bank.be/login", "bank.com"). `None` for ordinary words like "Click".
pub fn shown_site(text: &str) -> Option<String> {
    let clean: String = text.chars().filter(|c| !is_invisible(*c)).collect();
    // A name starts and ends with a letter or a digit. A `*`, an arrow or a quote around it
    // is still that name to the reader; `***@gmail.com` and `#bol.com` are something else.
    let around = |c: char| !c.is_alphanumeric() && !matches!(c, '@' | '#');
    let mut t = clean.trim_start_matches(around).trim_end_matches(around);
    if t.is_empty() || t.starts_with('@') || t.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = t.to_lowercase();
    // Strip leading label prefixes like "Login:https://bank.be" or "Visit:bank.be" (not schemes or IPv6).
    if !lower.starts_with("http://")
        && !lower.starts_with("https://")
        && !t.starts_with('[')
        && let Some((prefix, rest)) = t.split_once(':')
        && !rest.starts_with("//")
        && !rest.is_empty()
        && prefix.chars().all(|c| c.is_alphabetic() || c == '_' || c == '-')
    {
        t = rest;
    }
    if is_initials_and_name(t) {
        return None;
    }
    let lower = t.to_lowercase();
    let has_scheme = lower.starts_with("http://") || lower.starts_with("https://");
    let full = if has_scheme { t.to_string() } else { format!("https://{t}") };
    let parsed = Url::parse(&full).ok()?;
    // Plain email addresses ("alice@bank.be") are not web links, but URLs with `@` in the
    // path or query ("https://paypal.com/verify?email=me@x.com" or "paypal.com/@support") are.
    if !has_scheme && (!parsed.username().is_empty() || parsed.password().is_some()) {
        return None;
    }
    let host = match parsed.host()? {
        // `www.bank.be.` (with the dot at the end) is the same site as `www.bank.be`.
        Host::Domain(d) => d.trim_end_matches('.').to_ascii_lowercase(),
        // "3.50" reads as an IP address too: only an address written out in full counts.
        Host::Ipv4(ip) => return (has_scheme || lower.starts_with(&ip.to_string())).then(|| ip.to_string()),
        Host::Ipv6(ip) => return has_scheme.then(|| format!("[{ip}]")),
    };
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
        return None;
    }
    let ending = labels[labels.len() - 1];
    let sure = has_scheme || host.starts_with("www.") || KNOWN_ENDINGS.contains(&ending);
    sure.then_some(host)
}

/// A name written without its space ("J.De" from "J.De Smet", "Dr.De Vos"), not a site:
/// initials or a title, each with its capital, then a word with a capital. A site is
/// written "j.de", "X.com" or with `www.` or `https://` in front.
fn is_initials_and_name(word: &str) -> bool {
    const TITLES: &[&str] = &["dr", "mr", "mrs", "ms", "mw", "ir", "ing", "prof", "st", "fam"];
    let capital = |part: &str| part.chars().next().is_some_and(char::is_uppercase);
    let Some((before, name)) = word.rsplit_once('.') else { return false };
    // "Ing." is a title, but "ING.BE" is the bank.
    let bank = before.eq_ignore_ascii_case("ing") && ["be", "nl"].iter().any(|e| name.eq_ignore_ascii_case(e));
    capital(name)
        && !bank
        && name.chars().all(char::is_alphabetic)
        && !["com", "net", "org"].iter().any(|ending| name.eq_ignore_ascii_case(ending))
        && before
            .split('.')
            .all(|part| capital(part) && (part.chars().count() == 1 || TITLES.contains(&part.to_lowercase().as_str())))
}

/// The texts of the links on one line of a mail, in order. A link's text can be split over
/// styled spans ("bank." + bold "com"): spans next to each other with the same link are one
/// text. Two links apart stay two texts, also when they go to the same address.
pub fn link_runs(spans: &[Span]) -> Vec<(&str, String)> {
    let mut runs: Vec<(&str, String)> = Vec::new();
    let mut previous: Option<&str> = None;
    for span in spans {
        let url = span.link.as_deref();
        match (url, runs.last_mut()) {
            (Some(url), Some((last, text))) if previous == Some(url) && *last == url => text.push_str(&span.text),
            (Some(url), _) => runs.push((url, span.text.clone())),
            (None, _) => {}
        }
        previous = url;
    }
    runs
}

/// True when both names belong to the same site: "www.bank.be" and "login.bank.be" do,
/// "bank.be" and "bank.be.evil.net" do not, and neither do two names on a shared host
/// where anyone can get one ("good.github.io", "evil.github.io").
pub fn same_site(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim_end_matches('.').to_ascii_lowercase(), b.trim_end_matches('.').to_ascii_lowercase());
    a == b || base_name(&a) == base_name(&b)
}

/// One name for each site: the first of all names that are the [`same_site`].
pub(crate) fn distinct_sites(names: impl Iterator<Item = String>) -> Vec<String> {
    let mut known: HashSet<String> = HashSet::new();
    names.filter(|name| known.insert(base_name(name).to_string())).collect()
}

/// The name a site is registered under, from the public suffix list ("bank.be",
/// "bank.co.uk", "good.github.io").
fn base_name(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    psl::domain_str(host).unwrap_or(host)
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

    #[test]
    fn invisible_characters_do_not_hide_a_mismatch() {
        for text in ["paypal.com\u{200E}", "www.bank.be \u{200B}", "pay\u{00AD}pal.com", "Log in at paypal.com now"] {
            let c = check("https://evil.net/", &shown(&[text]));
            assert!(matches!(c.concerns[..], [Concern::Mismatch { .. }]), "{text:?}: {c:?}");
        }
    }

    #[test]
    fn shared_hosts_are_different_sites() {
        assert!(!same_site("good.github.io", "evil.github.io"));
        assert!(!same_site("bank.web.app", "evil.web.app"));
        assert!(same_site("www.bank.be", "bank.be"));
        assert_eq!(shown_site("paypal.ai").as_deref(), Some("paypal.ai"));
    }

    #[test]
    fn wrapper_links_are_checked_and_opened_by_what_they_wrap() {
        let wrapped =
            "https://eur01.safelinks.protection.outlook.com/?url=https%3A%2F%2Fwww.bank.be%2Fx&data=05&reserved=0";
        let c = check(wrapped, &shown(&["www.bank.be"]));
        assert!(c.is_fine(), "{c:?}");
        assert_eq!(c.site, "www.bank.be");
        assert_eq!(c.open, wrapped, "opened through the wrapper, so its own check still runs");
        let c = check("https://www.google.com/url?q=https://evil.net/&sa=D", &shown(&["www.bank.be"]));
        assert_eq!(c.site, "evil.net");
        assert!(!c.is_fine());
        let c = check("https://eur01.safelinks.protection.outlook.com/?url=javascript%3Aalert(1)", &[]);
        assert_eq!(c.site, "eur01.safelinks.protection.outlook.com", "a wrapped non-web address is not unwrapped");
        let bare = "https://safelinks.protection.outlook.com/?url=https%3A%2F%2Fwww.bank.be%2Fx";
        assert_eq!(check(bare, &shown(&["www.bank.be"])).site, "www.bank.be");
        let g = check("https://www.google.com/url?url=https%3A%2F%2Fevil.net%2F&sa=D", &shown(&["www.bank.be"]));
        assert_eq!(g.site, "evil.net");
        assert!(!g.is_fine());
        let bidi = check("https://example.com/\u{202E}fdp.exe", &[]);
        assert!(bidi.concerns.contains(&Concern::LookAlike));
    }

    #[test]
    fn file_names_in_link_texts_are_not_sites() {
        for text in ["README.md", "src/main.rs", "setup.py", "See build.sh for more", "notes.pdf"] {
            assert!(check("https://github.com/x/y/blob/main/README.md", &shown(&[text])).is_fine(), "{text}");
        }
    }

    #[test]
    fn shown_site_handles_at_in_urls_and_quotes_and_flags_conflicting_wrappers() {
        assert_eq!(shown_site("https://paypal.com/verify?email=me@x.com").as_deref(), Some("paypal.com"));
        assert_eq!(shown_site("\"paypal.com\"").as_deref(), Some("paypal.com"));
        assert_eq!(shown_site("[bank.be]").as_deref(), Some("bank.be"));
        assert_eq!(shown_site("me@paypal.com"), None);
        for marked in ["*www.bank.be*", "➤www.bank.be", "=> www.bank.be…", "~https://www.bank.be/login~", "🔒bank.be"]
        {
            assert!(!check("https://evil.example/", &shown(&[marked])).is_fine(), "{marked}");
        }
        for other in ["#bol.com", "@bol.com", "***@gmail.com", "j…@bank.be", "...", "->", "3.50*"] {
            assert!(check("https://evil.example/", &shown(&[other])).is_fine(), "{other}");
        }
        let c = check("https://evil.example/", &shown(&["https://paypal.com/verify?email=me@x.com"]));
        assert!(c.concerns.iter().any(|x| matches!(x, Concern::Mismatch { .. })), "{c:?}");
        let dup = check(
            "https://www.google.com/url?q=https%3A%2F%2Fbank.be%2F&url=https%3A%2F%2Fevil.example%2F",
            &shown(&["bank.be"]),
        );
        assert!(dup.concerns.contains(&Concern::HiddenSite), "{dup:?}");
        assert!(dup.concerns.iter().any(|x| matches!(x, Concern::Mismatch { .. })), "{dup:?}");
        assert_eq!(dup.site, "evil.example", "suspicious secondary target becomes reported site");

        // Trailing dot & uppercase query parameter name still unwrap.
        let dot = check("https://www.google.com./url?URL=https%3A%2F%2Fevil.net%2F", &shown(&["www.bank.be"]));
        assert_eq!(dot.site, "evil.net");
        assert!(dot.concerns.iter().any(|x| matches!(x, Concern::Mismatch { .. })), "{dot:?}");

        // Outer userinfo on a redirect wrapper must still raise HiddenSite.
        let userinfo = check("https://bank.be@www.google.com/url?q=https%3A%2F%2Fbank.be%2F", &[]);
        assert!(userinfo.concerns.contains(&Concern::HiddenSite), "{userinfo:?}");

        // Prefix punctuation in link text does not hide a spoofed domain.
        assert_eq!(shown_site("Login:https://bank.be/pay").as_deref(), Some("bank.be"));
        assert_eq!(shown_sites("Notice|bank.be"), vec!["bank.be".to_string()]);
    }
}
