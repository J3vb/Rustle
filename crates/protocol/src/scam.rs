//! Scam checks, the way Thunderbird does them and a little more: when a mail is opened,
//! look at what its headers say about the sender and at every link it shows. No network:
//! everything comes from the mail itself and from what the user's own mail server wrote
//! in it (`Authentication-Results`).
//!
//! Signs about the sender:
//! - the receiving server says DMARC failed, or SPF failed and no DKIM signature passed;
//! - the sender's name shows another mail address or site than the real address;
//! - the sender's name is a well-known company and the address is not that company's
//!   (see `brands.rs`); then the first link that does not go to the company is named too;
//! - the sender's site name uses look-alike letters from other alphabets.
//!
//! Signs about links come from [`crate::safelink::check`]: a link that shows one site and
//! goes to another, hides its site behind an `@`, goes to a bare IP address on the
//! internet, or uses look-alike letters.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;

use rustle_domain::{MessageBody, ScamSign};

use crate::safelink::{self, Concern};

/// More link signs than this say nothing new; the rest are left out.
const MAX_LINK_SIGNS: usize = 5;
/// A mail with more links than this has only the first ones checked. High on purpose: a low
/// limit lets a mail put decoy links in front of the one that lies about where it goes.
const MAX_LINKS: usize = 50_000;

/// Every sign that this mail may be a scam: sender signs first, then link signs.
pub fn signs(raw: &[u8], body: &MessageBody) -> Vec<ScamSign> {
    let fields = crate::headers::top_fields(raw);
    let from = crate::headers::parse(raw).from;
    signs_with(&fields, from.as_ref(), body)
}

pub(crate) fn signs_with(
    fields: &[String],
    from: Option<&rustle_domain::Address>,
    body: &MessageBody,
) -> Vec<ScamSign> {
    let mut out = Vec::new();
    let mut claim = None;
    if let Some(from) = from {
        let domain = domain_of(&from.email);
        if !domain.is_empty() {
            let ascii_domain = ascii_domain_of(&domain);
            if sender_results(fields, &ascii_domain).failed() {
                out.push(ScamSign::SenderNotVerified { domain: domain.clone() });
            }
            if let Some(shown) = from.name.as_deref().and_then(|name| name_shows_other(name, &ascii_domain)) {
                out.push(ScamSign::NameShowsOther { shown, real: from.email.to_lowercase() });
            } else if let Some(found) =
                from.name.as_deref().and_then(|name| crate::brands::false_claim(name, &ascii_domain))
            {
                out.push(ScamSign::NameClaimsBrand { brand: found.name.clone(), real: from.email.to_lowercase() });
                claim = Some((found, ascii_domain.clone()));
            }
            if is_look_alike(&domain) {
                out.push(ScamSign::LookAlikeSender { domain });
            }
        }
    }
    out.extend(link_signs(body));
    if let Some((claim, sender)) = claim
        && let Some(site) = link_outside(body, &claim, &sender)
    {
        out.push(ScamSign::LinkOutsideBrand { brand: claim.name, site });
    }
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

/// The site of the first link that goes neither to the claimed company nor to the sender.
fn link_outside(body: &MessageBody, claim: &crate::brands::Claim, sender: &str) -> Option<String> {
    body.lines
        .iter()
        .flat_map(|line| {
            let in_text = line.spans.iter().filter_map(|span| span.link.as_deref());
            in_text.chain(line.image.as_ref().and_then(|image| image.link.as_deref()))
        })
        .take(MAX_LINKS)
        .map(|url| safelink::check(url, &[]).site)
        .find(|site| !site.is_empty() && !claim.owns(site) && !safelink::same_site(site, sender))
}

/// Punycode form of an IDN domain so it matches what `safelink::shown_site` returns.
fn ascii_domain_of(domain: &str) -> String {
    if domain.is_ascii() {
        return domain.to_string();
    }
    url::Url::parse(&format!("https://{domain}"))
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_else(|| domain.to_string())
}

/// True when the receiving server's `Authentication-Results` field(s) say the sender failed:
/// `dmarc=fail`, or `spf=fail` with no aligned `dkim=pass`.
pub fn auth_failed(value: &str) -> bool {
    auth_results(&[value.to_string()], None, true).failed()
}

/// True when the receiving server checked who sent this mail and nothing it found confirms
/// the address on the From line: no DMARC pass, and no DKIM or SPF pass for the sender's
/// own domain. "Always show pictures from this sender" trusts the From line, which a forger
/// can write too, so it does not count for such a mail. False when the server says nothing
/// at all: then there is nothing to go by.
pub fn sender_unconfirmed(raw: &[u8]) -> bool {
    let fields = crate::headers::top_fields(raw);
    let Some(from) = crate::headers::parse(raw).from else { return false };
    let domain = domain_of(&from.email);
    if domain.is_empty() {
        return false;
    }
    let results = sender_results(&fields, &ascii_domain_of(&domain));
    results.given && !results.confirmed()
}

/// What the receiving server found out about the sender of a mail from `domain`.
fn sender_results(fields: &[String], domain: &str) -> AuthResults {
    // Fields above the first Received are all the receiving server's own: every mail
    // server stamps a Received (RFC 5321 §4.4) above what the sender wrote. Fields
    // below one may hold a copy the sender wrote.
    let name = "Authentication-Results";
    let has_received =
        fields.iter().any(|f| f.split_once(':').is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("Received")));
    let all_ours = has_received && !crate::headers::fields_before_received(fields, name).is_empty();
    let auth_headers = crate::headers::fields_in_first_hop(fields, name);
    auth_results(&auth_headers, Some(domain), all_ours)
}

/// The receiving server's answers about one mail.
#[derive(Default)]
struct AuthResults {
    /// The server gave at least one answer.
    given: bool,
    dmarc: Option<String>,
    spf: Option<String>,
    /// DKIM passed for the sender's own domain.
    dkim_pass: bool,
    /// SPF passed, and the server that sent the mail belongs to the sender's own domain.
    spf_pass: bool,
}

impl AuthResults {
    fn dmarc_passed(&self) -> bool {
        // Microsoft writes `bestguesspass` for a domain without a DMARC rule whose mail would pass one.
        matches!(self.dmarc.as_deref(), Some("pass" | "bestguesspass"))
    }

    fn failed(&self) -> bool {
        match self.dmarc.as_deref() {
            Some("fail") => true,
            _ if self.dmarc_passed() => false,
            // `dmarc=none` only says the domain has no DMARC rule. It does not clear a failed SPF.
            _ => self.spf.as_deref() == Some("fail") && !self.dkim_pass,
        }
    }

    fn confirmed(&self) -> bool {
        !self.failed() && (self.dmarc_passed() || self.dkim_pass || self.spf_pass)
    }
}

fn auth_results(headers: &[String], from_domain: Option<&str>, all_ours: bool) -> AuthResults {
    let mut found = AuthResults::default();
    // Only the receiving server's own results count: a field a sender put in the mail
    // names another server (RFC 8601 §5). A sender can also copy the receiving server's
    // name, so unless all fields are the server's own, only the topmost one can say
    // "pass"; a field further down with the same name can only add a failure.
    let server_of = |value: &str| {
        let parts = auth_results_parts(value);
        if starts_with_a_result(&parts) {
            return String::new();
        }
        parts
            .first()
            .and_then(|id| id.split_whitespace().next())
            .map(|id| id.trim_end_matches('.').to_ascii_lowercase())
            .unwrap_or_default()
    };
    // A pass that does not say for which domain cannot vouch for the sender.
    let aligned = |named: Option<String>| match (from_domain, named) {
        (Some(from), Some(domain)) => safelink::same_site(&ascii_domain_of(&domain), from),
        (Some(_), None) => false,
        (None, _) => true,
    };
    let ours = headers.first().map(|v| server_of(v)).unwrap_or_default();
    for (n, value) in headers.iter().filter(|v| server_of(v) == ours).enumerate() {
        let trusted = all_ours || n == 0;
        let parts = auth_results_parts(value);
        let server_names = usize::from(!starts_with_a_result(&parts));
        for part in parts.into_iter().skip(server_names) {
            let Some((method, rest)) = part.trim().split_once('=') else { continue };
            let method = method.trim().split('/').next().unwrap_or_default().trim().to_ascii_lowercase();
            let result = rest.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
            let failed = result == "fail";
            found.given |= matches!(method.as_str(), "dmarc" | "spf" | "dkim");
            match method.as_str() {
                // A failure always counts; otherwise the first trusted answer stands.
                "dmarc" if failed || (trusted && found.dmarc.is_none()) => found.dmarc = Some(result),
                "spf" if failed || (trusted && found.spf.is_none()) => {
                    found.spf_pass = result == "pass" && aligned(clause_domain(rest, &["smtp.mailfrom"]));
                    found.spf = Some(result);
                }
                "dkim" if trusted && result == "pass" => {
                    found.dkim_pass |= aligned(clause_domain(rest, &["header.d", "header.i"]));
                }
                _ => {}
            }
        }
    }
    found
}

/// Outlook.com and Microsoft 365 leave the server's name out and begin with SPF.
fn starts_with_a_result(parts: &[String]) -> bool {
    parts.first().is_some_and(|first| first.trim_start().to_ascii_lowercase().starts_with("spf="))
}

/// The domain a result clause names: `header.d=...` or `header.i=...` inside `dkim=pass ...`,
/// `smtp.mailfrom=...` inside `spf=pass ...`. The first of `keys` wins when both are there.
fn clause_domain(rest: &str, keys: &[&str]) -> Option<String> {
    let mut found: Vec<Option<String>> = vec![None; keys.len()];
    for word in clause_words(rest).iter().skip(1) {
        let Some((k, v)) = word.split_once('=') else { continue };
        let Some(at) = keys.iter().position(|key| k.eq_ignore_ascii_case(key)) else { continue };
        // A full address names its domain after the last `@`.
        let domain = v.rsplit_once('@').map_or(v, |(_, d)| d);
        let domain = domain.trim_matches(['"', '\'', '<', '>']).trim_end_matches('.');
        if !domain.is_empty() && found[at].is_none() {
            found[at] = Some(domain.to_ascii_lowercase());
        }
    }
    found.into_iter().flatten().next()
}

/// The words of a result clause. `header.d = example.org` is one word (RFC 8601 lets space
/// sit around `=`). White space inside a quoted string does not end a word: the name
/// before the `@` of an address is the sender's to choose, and between quotes it could
/// otherwise pose as a `header.d=` or `smtp.mailfrom=` of its own.
fn clause_words(rest: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut cur = String::new();
    let (mut in_quotes, mut escaped) = (false, false);
    for c in rest.chars() {
        if escaped {
            escaped = false;
            cur.push(c);
            continue;
        }
        match c {
            '\\' if in_quotes => {
                escaped = true;
                cur.push(c);
            }
            '"' => {
                in_quotes = !in_quotes;
                cur.push(c);
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() {
                    words.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        words.push(cur);
    }
    let mut joined: Vec<String> = Vec::new();
    for word in words {
        match joined.last_mut() {
            Some(last) if last.ends_with('=') || word.starts_with('=') => last.push_str(&word),
            _ => joined.push(word),
        }
    }
    joined
}

/// Split an RFC 8601 `Authentication-Results` header on top-level `;`, skipping RFC 5322
/// `( ... )` comments (with `\` escapes) and preserving `"..."` quoted strings (with `\` escapes)
/// so neither a quoted `;` nor a quoted `(` can inject or hide results.
fn auth_results_parts(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            escaped = false;
            if depth == 0 {
                cur.push(c);
            }
            continue;
        }
        if depth > 0 {
            match c {
                '\\' => escaped = true,
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            continue;
        }
        if in_quotes {
            match c {
                '\\' => {
                    escaped = true;
                    cur.push(c);
                }
                '"' => {
                    in_quotes = false;
                    cur.push(c);
                }
                _ => cur.push(c),
            }
            continue;
        }
        match c {
            '(' => depth = 1,
            '"' => {
                in_quotes = true;
                cur.push(c);
            }
            ';' => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    parts
}

/// A mail address or a site in the sender's name that is not the sender's own site:
/// "PayPal <service@paypal.com>" shown by a mail from evil.example. `None` when the name
/// shows nothing like that.
pub fn name_shows_other(name: &str, domain: &str) -> Option<String> {
    let domain = ascii_domain_of(domain);
    for word in name.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '<' | '>'
                    | '"'
                    | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | ','
                    | ';'
                    | '|'
                    | '•'
                    | '→'
                    | '—'
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
                    | '«'
                    | '»'
            )
    }) {
        let word = word.trim_end_matches(['.', ':', '!', '?']);
        let email_candidate = if !word.to_ascii_lowercase().starts_with("http://")
            && !word.to_ascii_lowercase().starts_with("https://")
            && let Some((_, after_colon)) = word.split_once(':')
            && after_colon.contains('@')
        {
            after_colon
        } else {
            word
        };
        if let Some((user, site)) = email_candidate.rsplit_once('@') {
            let site = ascii_domain_of(&site.to_lowercase());
            if !user.is_empty() && site.contains('.') && !safelink::same_site(&site, &domain) {
                return Some(email_candidate.to_lowercase());
            }
            continue;
        }
        if let Some(site) = safelink::shown_site(word)
            && !safelink::same_site(&site, &domain)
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
    let mut empty_text_hosts: HashSet<String> = HashSet::new();
    let mut known: HashSet<(&str, String)> = HashSet::new();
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
            let trimmed = text.trim();
            if !links.contains_key(url) {
                // Only deduplicate plain non-wrapper links without bidi controls so wrapped
                // image links (Safe Links / Google /url) are always unwrapped and checked individually.
                if trimmed.is_empty()
                    && !safelink::is_wrapper_or_bidi(url)
                    && let Ok(parsed) = url::Url::parse(url.trim())
                    && parsed.username().is_empty()
                    && parsed.password().is_none()
                    && let Some(host) = parsed.host_str()
                    && !empty_text_hosts.insert(host.to_ascii_lowercase())
                {
                    continue;
                }
                if order.len() >= MAX_LINKS {
                    continue;
                }
                order.push(url);
            }
            let texts = links.entry(url).or_default();
            if !trimmed.is_empty() && known.insert((url, text.clone())) {
                texts.push(text);
            }
        }
    }
    let mut out: Vec<ScamSign> = Vec::new();
    add_checked(&mut out, order.into_iter().map(|url| (url, links[url].as_slice())));
    out
}

/// Adds the signs of links that only the mail's own page has (a picture button with a
/// `data:` picture, an image map `<area>`), which the text view leaves out. `links` is
/// the page's link address → shown texts. Signs already in `signs` are not added twice.
pub(crate) fn add_page_link_signs(signs: &mut Vec<ScamSign>, links: &HashMap<String, Vec<String>>) {
    let mut page: Vec<(&str, &[String])> = links.iter().map(|(url, texts)| (url.as_str(), texts.as_slice())).collect();
    page.sort_unstable_by_key(|(url, _)| *url);
    page.truncate(MAX_LINKS);
    let (mut link, other): (Vec<ScamSign>, Vec<ScamSign>) = std::mem::take(signs).into_iter().partition(is_link_sign);
    add_checked(&mut link, page.into_iter());
    *signs = other;
    signs.extend(link);
}

fn is_link_sign(sign: &ScamSign) -> bool {
    matches!(
        sign,
        ScamSign::LinkMismatch { .. }
            | ScamSign::HiddenSiteLink { .. }
            | ScamSign::IpLink { .. }
            | ScamSign::LookAlikeLink { .. }
            | ScamSign::LinkOutsideBrand { .. }
    )
}

/// Checks each link and adds its signs to `out`, each once, up to [`MAX_LINK_SIGNS`].
fn add_checked<'a>(out: &mut Vec<ScamSign>, links: impl Iterator<Item = (&'a str, &'a [String])>) {
    for (url, shown) in links {
        if out.len() >= MAX_LINK_SIGNS {
            break;
        }
        let check = safelink::check(url, shown);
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
    }
    out.truncate(MAX_LINK_SIGNS);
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
