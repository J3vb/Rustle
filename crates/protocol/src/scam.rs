//! Scam checks, the way Thunderbird does them and a little more: when a mail is opened,
//! look at what its headers say about the sender and at every link it shows. No network:
//! everything comes from the mail itself and from what the user's own mail server wrote
//! in it (`Authentication-Results`).
//!
//! Signs about the sender:
//! - the receiving server says DMARC failed, or SPF failed and no DKIM signature passed;
//! - the sender's name shows another mail address or site than the real address;
//! - the sender's site name uses look-alike letters from other alphabets.
//!
//! Signs about links come from [`crate::safelink::check`]: a link that shows one site and
//! goes to another, hides its site behind an `@`, goes to a bare IP address on the
//! internet, or uses look-alike letters.

use std::collections::BTreeMap;
use std::net::IpAddr;

use rustle_domain::{MessageBody, ScamSign};

use crate::safelink::{self, Concern};

/// More link signs than this say nothing new; the rest are left out.
const MAX_LINK_SIGNS: usize = 5;
/// A mail with more links than this has only the first ones checked.
const MAX_LINKS: usize = 1000;

/// Every sign that this mail may be a scam: sender signs first, then link signs.
pub fn signs(raw: &[u8], body: &MessageBody) -> Vec<ScamSign> {
    let fields = crate::headers::top_fields(raw);
    let from = crate::headers::parse(raw).from;
    let mut out = Vec::new();
    if let Some(from) = &from {
        let domain = domain_of(&from.email);
        if !domain.is_empty() {
            if let Some(results) = crate::headers::field(&fields, "Authentication-Results")
                && auth_failed(&results)
            {
                out.push(ScamSign::SenderNotVerified { domain: domain.clone() });
            }
            if let Some(shown) = from.name.as_deref().and_then(|name| name_shows_other(name, &domain)) {
                out.push(ScamSign::NameShowsOther { shown, real: from.email.to_lowercase() });
            }
            if is_look_alike(&domain) {
                out.push(ScamSign::LookAlikeSender { domain });
            }
        }
    }
    out.extend(link_signs(body));
    if !out.is_empty() {
        // Kinds only: the addresses can be personal.
        tracing::info!(signs = ?out.iter().map(ScamSign::kind).collect::<Vec<_>>(), "mail looks like a scam");
    }
    out
}

/// The part after the `@`, lower case, without a trailing dot.
fn domain_of(email: &str) -> String {
    email.rsplit_once('@').map(|(_, d)| d.trim().trim_end_matches('.').to_lowercase()).unwrap_or_default()
}

/// True when the first `Authentication-Results` field (the one the user's own server put on
/// top) says the sender failed: `dmarc=fail`, or `spf=fail` with no `dkim=pass`. A result
/// the sender wrote lower down is never read; a forged "fail" would only flag the forger.
pub fn auth_failed(value: &str) -> bool {
    let value = without_comments(value);
    let mut dmarc: Option<String> = None;
    let mut spf: Option<String> = None;
    let mut dkim_pass = false;
    // The first part is the name of the server that checked.
    for part in value.split(';').skip(1) {
        let Some((method, rest)) = part.trim().split_once('=') else { continue };
        let result = rest.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
        match method.trim().to_ascii_lowercase().as_str() {
            "dmarc" if dmarc.is_none() => dmarc = Some(result),
            "spf" if spf.is_none() => spf = Some(result),
            "dkim" => dkim_pass |= result == "pass",
            _ => {}
        }
    }
    match dmarc.as_deref() {
        Some("fail") => true,
        Some(_) => false,
        None => spf.as_deref() == Some("fail") && !dkim_pass,
    }
}

/// The text without `( … )` comments, which may hold any words, also "dmarc=fail".
fn without_comments(value: &str) -> String {
    let mut depth = 0usize;
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// A mail address or a site in the sender's name that is not the sender's own site:
/// "PayPal <service@paypal.com>" shown by a mail from evil.example. `None` when the name
/// shows nothing like that.
pub fn name_shows_other(name: &str, domain: &str) -> Option<String> {
    for word in name.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | '(' | ')' | ',' | ';')) {
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        if let Some((user, site)) = word.rsplit_once('@') {
            let site = site.to_lowercase();
            if !user.is_empty() && site.contains('.') && !safelink::same_site(&site, domain) {
                return Some(word.to_lowercase());
            }
            continue;
        }
        if let Some(site) = safelink::shown_site(word)
            && !safelink::same_site(&site, domain)
        {
            return Some(site);
        }
    }
    None
}

/// A site name with letters from other alphabets (`xn--` in its ASCII form, or written
/// with such letters).
fn is_look_alike(domain: &str) -> bool {
    !domain.is_ascii() || domain.split('.').any(|label| label.starts_with("xn--"))
}

/// The signs the links in the body give, each site and kind once.
fn link_signs(body: &MessageBody) -> Vec<ScamSign> {
    // Link address → the texts shown for it, in the order they come.
    let mut links: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut order: Vec<&str> = Vec::new();
    for line in &body.lines {
        // A link's text can be split over styled spans ("bank." + bold "com"): spans next
        // to each other with the same link are one text. Two links apart stay two texts.
        let mut pairs: Vec<(&str, String)> = Vec::new();
        let mut previous: Option<&str> = None;
        for span in &line.spans {
            let url = span.link.as_deref();
            match (url, pairs.last_mut()) {
                (Some(url), Some((last, text))) if previous == Some(url) && *last == url => text.push_str(&span.text),
                (Some(url), _) => pairs.push((url, span.text.clone())),
                (None, _) => {}
            }
            previous = url;
        }
        if let Some(image) = &line.image
            && let Some(url) = image.link.as_deref()
        {
            pairs.push((url, image.alt.clone()));
        }
        for (url, text) in pairs {
            if !links.contains_key(url) {
                if order.len() >= MAX_LINKS {
                    continue;
                }
                order.push(url);
            }
            let texts = links.entry(url).or_default();
            if !text.trim().is_empty() && !texts.contains(&text) {
                texts.push(text);
            }
        }
    }
    let mut out: Vec<ScamSign> = Vec::new();
    for url in order {
        let check = safelink::check(url, &links[url]);
        for concern in &check.concerns {
            let sign = match concern {
                Concern::Mismatch { shown } => {
                    ScamSign::LinkMismatch { shown: shown.clone(), site: check.site.clone() }
                }
                Concern::HiddenSite => ScamSign::HiddenSiteLink { site: check.site.clone() },
                Concern::IpAddress if is_own_network(&check.site) => continue,
                Concern::IpAddress => ScamSign::IpLink { site: check.site.clone() },
                Concern::LookAlike => ScamSign::LookAlikeLink { site: check.site.clone() },
            };
            if !out.contains(&sign) {
                out.push(sign);
            }
        }
        if out.len() >= MAX_LINK_SIGNS {
            out.truncate(MAX_LINK_SIGNS);
            break;
        }
    }
    out
}

/// An address on the user's own network (a router, a NAS): mail from home servers links
/// there all the time, so it is no scam sign. Thunderbird leaves these out too.
fn is_own_network(site: &str) -> bool {
    match site.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        Ok(IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            ip.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
        Err(_) => false,
    }
}

#[cfg(test)]
#[path = "scam_tests.rs"]
mod tests;
