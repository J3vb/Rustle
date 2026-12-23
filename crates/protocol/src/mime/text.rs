//! Plain text normalization, invisible character stripping, span tidying, and URL linkification.

use rustle_domain::{BodyLine, Span};

/// Characters some senders use to pad or hide text; they draw as nothing or as gaps.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{034F}' | '\u{00AD}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{2060}'
            ..='\u{2064}' | '\u{FEFF}' | '\u{180E}'
    )
}

pub(super) fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !is_invisible(*c))
        .map(|c| match c {
            '\u{00A0}' | '\u{2007}' | '\t' => ' ',
            '\u{2028}' | '\u{2029}' => '\n',
            _ => c,
        })
        .collect()
}

/// Lines that are only drawing: rules, borders, rows of dashes.
pub(super) fn is_decoration(text: &str) -> bool {
    let t = text.trim();
    t.chars().count() >= 3 && t.chars().all(|c| matches!(c, '─'..='╿' | '-' | '_' | '=' | '*' | '~' | '|' | '+' | ' '))
}

/// Join with the previous span when the style is the same.
pub(super) fn push_span(spans: &mut Vec<Span>, span: Span) {
    if let Some(last) = spans.last_mut()
        && last.bold == span.bold
        && last.italic == span.italic
        && last.link == span.link
    {
        last.text.push_str(&span.text);
        return;
    }
    spans.push(span);
}

/// html2text marks quotes, headings and bullets with text prefixes; turn them into line properties.
pub(super) fn strip_prefixes(mut spans: Vec<Span>) -> BodyLine {
    let mut line = BodyLine::default();
    if let Some(first) = spans.first_mut() {
        let mut t = first.text.as_str();
        while let Some(rest) = t.strip_prefix("> ") {
            line.quote = line.quote.saturating_add(1);
            t = rest;
        }
        let hashes = t.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && t[hashes..].starts_with(' ') {
            line.heading = true;
            t = &t[hashes + 1..];
        }
        let t = match t.strip_prefix("* ") {
            Some(rest) => format!("• {rest}"),
            None => t.to_string(),
        };
        first.text = t;
    }
    spans.retain(|s| !s.text.is_empty());
    line.spans = spans;
    line
}

/// A mail shows at most this many lines. Each one takes memory far beyond its own few
/// bytes: 9 MB of short lines took 1.4 GB.
pub(super) const MAX_LINES: usize = 200_000;

/// Cuts a text that is too long and says so, in the words for a mail that was cut.
pub(super) fn cap_lines(lines: &mut Vec<BodyLine>) {
    if lines.len() > MAX_LINES {
        tracing::warn!("a mail has too many lines, the rest is left out");
        lines.truncate(MAX_LINES);
        lines.extend(plain_lines(crate::bounded::CUT_NOTE));
    }
}

/// Plain text: quote depth from leading ">", and web addresses made clickable. At most one
/// line more than [`MAX_LINES`] is read, so that [`cap_lines`] sees there was more.
pub(super) fn plain_lines(text: &str) -> Vec<BodyLine> {
    text.replace(['\u{2028}', '\u{2029}'], "\n")
        .lines()
        .take(MAX_LINES + 1)
        .map(|raw| {
            let mut rest = raw;
            let mut quote = 0u8;
            loop {
                let t = rest.trim_start_matches(' ');
                match t.strip_prefix('>') {
                    Some(r) => {
                        quote = quote.saturating_add(1);
                        rest = r;
                    }
                    None => break,
                }
            }
            let rest = if quote > 0 { rest.strip_prefix(' ').unwrap_or(rest) } else { rest };
            BodyLine { spans: linkify(&clean(rest)), quote, ..Default::default() }
        })
        .collect()
}

fn url_prefix_at(text: &str, i: usize) -> bool {
    let bytes = text.as_bytes();
    let Some(&first) = bytes.get(i) else { return false };
    let tail = &bytes[i..];
    let has_prefix = match first {
        b'h' | b'H' => {
            tail.get(..8).is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
                || tail.get(..7).is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
        }
        b'w' | b'W' => tail.get(..4).is_some_and(|b| b.eq_ignore_ascii_case(b"www.")),
        _ => false,
    };
    has_prefix && (i == 0 || !text[..i].chars().next_back().is_some_and(char::is_alphanumeric))
}

pub(super) fn linkify(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let bytes = text.as_bytes();
    let mut cursor = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if !matches!(bytes[i], b'h' | b'H' | b'w' | b'W') || !url_prefix_at(text, i) {
            i += 1;
            continue;
        }
        let tail = &text[i..];
        let mut end = tail.find(|c: char| c.is_whitespace() || c == '<' || c == '>' || c == '"').unwrap_or(tail.len());
        let candidate = &tail[..end];
        let mut round = candidate.matches(')').count().saturating_sub(candidate.matches('(').count());
        let mut square = candidate.matches(']').count().saturating_sub(candidate.matches('[').count());
        while end > 0 {
            match bytes[i + end - 1] {
                b')' if round > 0 => round -= 1,
                b']' if square > 0 => square -= 1,
                b'.' | b',' | b';' | b':' | b'!' | b'?' => {}
                _ => break,
            }
            end -= 1;
        }
        let url = &tail[..end];
        if url.len() <= 4 {
            i += end.max(1);
            continue;
        }
        if cursor < i {
            spans.push(Span { text: text[cursor..i].to_string(), ..Default::default() });
        }
        let target = if url.as_bytes().get(..4).is_some_and(|b| b.eq_ignore_ascii_case(b"www.")) {
            format!("https://{url}")
        } else {
            url.to_string()
        };
        spans.push(Span { text: url.to_string(), link: Some(target), ..Default::default() });
        i += end;
        cursor = i;
    }
    if cursor < text.len() {
        spans.push(Span { text: text[cursor..].to_string(), ..Default::default() });
    }
    spans
}

/// Trim line ends, drop drawing-only lines, squeeze blank runs (also inside quotes)
/// and remove blank lines at the start and end.
pub(super) fn tidy(lines: Vec<BodyLine>) -> Vec<BodyLine> {
    let mut out: Vec<BodyLine> = Vec::with_capacity(lines.len());
    for mut line in lines {
        if let Some(last) = line.spans.last_mut() {
            let trimmed = last.text.trim_end().len();
            last.text.truncate(trimmed);
        }
        line.spans.retain(|s| !s.text.is_empty());
        if is_decoration(&line.text()) {
            line.spans.clear();
        }
        if line.is_blank() {
            line.spans.clear();
            if out.last().is_none_or(|l| l.is_blank()) {
                continue;
            }
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.is_blank()) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_joiners_and_line_breaks_and_balanced_link_delimiters() {
        let lines = plain_lines("می\u{200c}روم\u{2028}👩\u{200d}💻\u{2029}end");
        assert_eq!(lines[0].text(), "می\u{200c}روم");
        assert_eq!(lines[1].text(), "👩\u{200d}💻");
        assert_eq!(lines[2].text(), "end");
        let spans = linkify("(https://example.org/wiki/City_(State)).");
        assert_eq!(spans[1].link.as_deref(), Some("https://example.org/wiki/City_(State)"));
    }

    #[test]
    fn linkifies_urls_and_handles_large_text_in_linear_time() {
        let spans = linkify("See www. and WWW.Example.COM, or https://rust-lang.org/! foohttp://ignored");
        assert_eq!(
            spans.iter().map(|s| (s.text.as_str(), s.link.as_deref())).collect::<Vec<_>>(),
            vec![
                ("See www. and ", None),
                ("WWW.Example.COM", Some("https://WWW.Example.COM")),
                (", or ", None),
                ("https://rust-lang.org/", Some("https://rust-lang.org/")),
                ("! foohttp://ignored", None),
            ]
        );

        let noisy = "http: www. abcdef ".repeat(6000);
        let start = std::time::Instant::now();
        let big = linkify(&noisy);
        assert!(start.elapsed() < std::time::Duration::from_millis(200));
        assert_eq!(big.len(), 1);
        let schemes = "http:// ".repeat(2000);
        let start = std::time::Instant::now();
        assert!(!linkify(&schemes).is_empty());
        assert!(start.elapsed() < std::time::Duration::from_millis(200));
    }
}
