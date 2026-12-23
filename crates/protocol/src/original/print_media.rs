//! What of a mail's style sheets is read for printing: which `@media` blocks and `<style>`
//! elements count, and which text the rule reader may see.

use html5ever::Attribute;

use super::print_rules::pixels;

/// The width of the window a mail is read in on a PC, in CSS pixels. A rule for screens at
/// least this wide shows there, so it counts for what is printed too.
const WIDE_SCREEN: f64 = 800.0;

/// `print`, `screen` or `all`, and `min-width` conditions a wide window meets. Every other
/// query is not followed: what it hides stays on the page. No query at all is every medium.
pub(crate) fn matches_media(query: &str, medium: &str) -> bool {
    query.trim_ascii().is_empty()
        || query.split(',').any(|one| matches_query(&one.trim_ascii().to_ascii_lowercase(), medium))
}

fn matches_query(query: &str, medium: &str) -> bool {
    let query = query.strip_prefix("only ").unwrap_or(query).trim_ascii();
    let kind = |name: &str| name == medium || name == "all";
    let mut parts = query.split('(');
    let head = parts.next().unwrap_or_default().trim_ascii();
    let mut conditions = parts.peekable();
    if conditions.peek().is_none() {
        return kind(head);
    }
    if !head.is_empty() && !head.strip_suffix("and").is_some_and(|name| kind(name.trim_ascii())) {
        return false;
    }
    conditions.all(|part| {
        part.split_once(')').is_some_and(|(condition, after)| {
            matches!(after.trim_ascii(), "" | "and") && min_width(condition).is_some_and(|px| px <= WIDE_SCREEN)
        })
    })
}

/// Whether a query may match in a window on a PC. For rules that show what others hide:
/// only what surely does not match there (paper, a narrow screen, dark colours) says no.
pub(crate) fn may_match_pc(query: &str) -> bool {
    query.trim_ascii().is_empty() || query.to_ascii_lowercase().split(',').any(may_match_one)
}

fn may_match_one(query: &str) -> bool {
    let query = query.trim_ascii();
    let query = query.strip_prefix("only ").unwrap_or(query).trim_ascii();
    if query.starts_with("not ") || query.contains(" or ") {
        return true;
    }
    let mut parts = query.split('(');
    let head = parts.next().unwrap_or_default().trim_ascii();
    let kind = head.strip_suffix("and").unwrap_or(head).trim_ascii();
    matches!(kind, "" | "all" | "screen")
        && parts.all(|part| {
            let condition = part.split(')').next().unwrap_or_default();
            let Some((feature, value)) = condition.split_once(':') else { return true };
            match feature.trim_ascii() {
                "max-width" | "max-device-width" => width(value).is_none_or(|px| px >= WIDE_SCREEN),
                "prefers-color-scheme" => value.trim_ascii() != "dark",
                _ => true,
            }
        })
}

/// The width in `min-width: 600px`, `None` for any other condition.
fn min_width(condition: &str) -> Option<f64> {
    let (feature, value) = condition.split_once(':')?;
    if !matches!(feature.trim_ascii().to_ascii_lowercase().as_str(), "min-width" | "min-device-width") {
        return None;
    }
    width(value)
}

/// A width in pixels, `em` or `rem`, in pixels.
fn width(value: &str) -> Option<f64> {
    let value = value.trim_ascii().to_ascii_lowercase();
    match value.strip_suffix("rem").or_else(|| value.strip_suffix("em")) {
        Some(n) => n.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).map(|n| n * 16.0),
        None => pixels(&value),
    }
}

pub(super) fn applies_to(attrs: &[Attribute], medium: &str) -> bool {
    attrs.iter().all(|a| match &*a.name.local {
        "type" => a.value.trim_ascii().eq_ignore_ascii_case("text/css"),
        "media" => matches_media(&a.value, medium),
        "title" | "disabled" | "scoped" => false,
        _ => true,
    })
}

/// Keep punctuation inside quoted text, attribute selectors and functions out of the rule parser.
/// Preserve a simple :not() argument only when it cannot contain any rule delimiters,
/// and a `min-width` condition, which [`matches_media`] reads.
pub(super) fn mask_values(css: &str) -> String {
    let css = super::normalize_css_for_scan(css);
    let mut result = String::with_capacity(css.len());
    let mut chars = css.chars();
    let mut quote = None;
    let mut depth = 0;
    while let Some(c) = chars.next() {
        if c == '\\' {
            // An escape is digits and one space here: that is how the reader above writes it.
            chars = chars.as_str().trim_start_matches(|c: char| c.is_ascii_hexdigit()).chars();
            let _ = chars.next();
            result.push('?');
        } else if let Some(q) = quote {
            if c == q || matches!(c, '\r' | '\n' | '\x0c') {
                quote = None;
            }
        } else if matches!(c, '"' | '\'') {
            quote = Some(c);
            result.push('?');
        } else if c == '('
            && depth == 0
            && result.get(result.len().saturating_sub(4)..).is_some_and(|s| s.eq_ignore_ascii_case(":not"))
            && let Some(arg) = simple_argument(chars.as_str())
        {
            result.push('(');
            result.push_str(arg.trim_ascii());
            result.push(')');
            chars = chars.as_str()[arg.len() + 1..].chars();
        } else if c == '('
            && depth == 0
            && let Some(condition) = up_to_closing(chars.as_str())
            && min_width(condition).is_some()
        {
            result.push('(');
            result.push_str(condition);
            result.push(')');
            chars = chars.as_str()[condition.len() + 1..].chars();
        } else if matches!(c, '(' | '[') {
            depth += 1;
            result.push('?');
        } else if depth > 0 {
            if matches!(c, ')' | ']') {
                depth -= 1;
            }
        } else {
            result.push(c);
        }
    }
    result
}

/// The text up to a `)`, when no other bracket comes first. Each `(` of a sheet reads ahead
/// like this, so reading past another bracket would read a sheet of brackets over and over.
fn up_to_closing(tail: &str) -> Option<&str> {
    let end = tail.find(['(', ')', '[', ']'])?;
    (tail.as_bytes()[end] == b')').then(|| &tail[..end])
}

fn simple_argument(tail: &str) -> Option<&str> {
    let arg = up_to_closing(tail)?;
    arg.trim_ascii()
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'#' | b':' | b'_' | b'-' | b'*'))
        .then_some(arg)
}
