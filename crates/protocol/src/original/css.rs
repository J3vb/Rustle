//! The mail's own styles (a `<style>` sheet or a `style` attribute), with everything taken
//! out that loads something from the internet or lays the mail over the rest of the page.
//!
//! The text is first read the way a browser reads CSS ([`normalize_css_for_scan`]): comments
//! out, `\` escapes turned into the characters they stand for. What a browser reads as text
//! inside a string or inside an address stays as it was written. The two must agree: where
//! this reader thinks it is inside a string and the browser does not, an escaped `u\72l(`
//! stays hidden from the checks below and the browser still loads its address.

use std::cell::RefCell;
use std::rc::Rc;

use markup5ever_rcdom::{Handle, Node, NodeData};

use super::is_safe_raster_data_image;

/// Clean the sheet of a `<style>` element. A browser takes all the text directly inside
/// the element as one sheet, so pieces that a comment or a tag split up (which can happen
/// inside `<svg>`) are joined first: cleaned one by one, `u` and `rl(...)` both pass.
pub(super) fn clean_sheet(style: &Handle) {
    let mut children = style.children.borrow_mut();
    let mut css = String::new();
    for child in children.iter() {
        if let NodeData::Text { contents } = &child.data {
            css.push_str(&contents.borrow());
        }
    }
    children.clear();
    if css.is_empty() {
        return;
    }
    let text = Node::new(NodeData::Text { contents: RefCell::new(clean_style(&css, true).into()) });
    text.parent.set(Some(Rc::downgrade(style)));
    children.push(text);
}

/// The name that is being read (`url`, `background`, ...), to know a real `url(` from a
/// longer name that ends in the same letters. Only short names matter, so it stops growing.
#[derive(Default)]
struct Name {
    text: String,
}

impl Name {
    fn push(&mut self, c: char) {
        if self.text.len() < 8 {
            self.text.push(c.to_ascii_lowercase());
        }
    }

    /// A character that is part of the name but can never spell `url`.
    fn spoil(&mut self) {
        self.push('\u{1}');
    }

    fn is_url(&self) -> bool {
        self.text == "url"
    }
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_') || !c.is_ascii()
}

/// Strip CSS `/* ... */` comments and decode simple `\` escapes so obfuscated
/// `@import`, `url(...)`, and `image-set(...)` cannot evade filtering.
pub(super) fn normalize_css_for_scan(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let bytes = css.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    let mut name = Name::default();
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                if bytes[i + 1] == b'\r' && bytes.get(i + 2) == Some(&b'\n') {
                    out.push_str("\\\r\n");
                    i += 3;
                    continue;
                }
                let next = css[i + 1..].chars().next().unwrap_or(' ');
                out.push('\\');
                out.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            // Per CSS Syntax Level 3 §4.3.4, an unescaped newline ends a string as <bad-string-token>.
            if matches!(b, b'\n' | b'\r' | 0x0C) || b == q {
                quote = None;
            }
            let Some(ch) = css[i..].chars().next() else { break };
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            name = Name::default();
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            name = Name::default();
            out.push(' ');
            continue;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            let (ch, next_i) = decode_css_escape(css, i);
            // Never decode HTML-significant characters (<, >, /, &) so serialized <style> cannot break out.
            if let Some(ch) = ch
                && !matches!(ch, '"' | '\'' | '\\' | '(' | ')' | '<' | '>' | '/' | '&')
            {
                name.push(ch);
                out.push(ch);
                i = next_i;
                continue;
            }
            // Kept as written, whole: an escaped quote or slash is part of a name, and must
            // not start a string or a comment here when it does not in the browser.
            let end = next_i.max(i + 1);
            name.spoil();
            out.push_str(&css[i..end]);
            // The space that ends an escape in digits. Without it the next decoded character
            // can become its last digit: `\7\35 rl(` came out as `\75rl(`, which is `url(`.
            if bytes[i + 1].is_ascii_hexdigit() && !bytes[end - 1].is_ascii_whitespace() {
                out.push(' ');
            }
            i = end;
            continue;
        }
        if b == b'(' && name.is_url() {
            name = Name::default();
            out.push('(');
            i += 1;
            let after_space = bytes[i..].iter().position(|c| !c.is_ascii_whitespace()).map_or(bytes.len(), |n| i + n);
            if !matches!(bytes.get(after_space), Some(b'"' | b'\'')) {
                // An address without quotes runs to the first `)`. A quote or a `/*` in it is a
                // plain character to the browser, not the start of a string or a comment.
                while i < bytes.len() && bytes[i] != b')' {
                    let escaped = usize::from(bytes[i] == b'\\' && i + 1 < bytes.len());
                    let Some(ch) = css[i + escaped..].chars().next() else { break };
                    let end = i + escaped + ch.len_utf8();
                    out.push_str(&css[i..end]);
                    i = end;
                }
            }
            continue;
        }
        let Some(ch) = css[i..].chars().next() else { break };
        if is_name_char(ch) {
            name.push(ch);
        } else {
            name = Name::default();
            // `#url(` and `@url(` are a colour and a rule name, not an address.
            if matches!(ch, '#' | '@') {
                name.spoil();
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn decode_css_escape(css: &str, backslash_pos: usize) -> (Option<char>, usize) {
    let bytes = css.as_bytes();
    let Some(&next) = bytes.get(backslash_pos + 1) else { return (None, bytes.len()) };
    if next.is_ascii_hexdigit() {
        let mut hex_end = backslash_pos + 1;
        while hex_end < bytes.len() && hex_end < backslash_pos + 7 && bytes[hex_end].is_ascii_hexdigit() {
            hex_end += 1;
        }
        let mut after = hex_end;
        if bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
            after += 1;
        }
        let ch = u32::from_str_radix(&css[backslash_pos + 1..hex_end], 16)
            .ok()
            .and_then(char::from_u32)
            .filter(|c| !c.is_control());
        return (ch, after);
    }
    if next == b'\n' || next == b'\r' {
        return (None, backslash_pos + 1);
    }
    let ch = css[backslash_pos + 1..].chars().next();
    let len = ch.map_or(0, char::len_utf8);
    (ch.filter(|c| !c.is_control()), backslash_pos + 1 + len)
}

fn unescape_css_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let (ch, next_i) = decode_css_escape(s, i);
            if let Some(ch) = ch {
                out.push(ch);
            }
            i = next_i;
            continue;
        }
        let Some(ch) = s[i..].chars().next() else { break };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn clean_style(css: &str, for_style_tag: bool) -> String {
    let css = normalize_css_for_scan(css);
    let lower = css.to_ascii_lowercase();
    let mut out = String::with_capacity(css.len());
    // What is written out, safe to stand inside a <style> element.
    let keep = |out: &mut String, text: &str| {
        for ch in text.chars() {
            if for_style_tag && ch == '<' {
                out.push_str("\\3c ");
            } else {
                out.push(ch);
            }
        }
    };
    let mut i = 0;
    // Up to here a `content:` was read already, and a string.
    let (mut content_read, mut string_read) = (0, 0);
    // In `[href="..."]` or `@namespace "..."`: a string there is not shown on the page.
    let mut not_shown = false;
    while i < css.len() {
        if i >= string_read {
            match css.as_bytes()[i] {
                b'\\' => {
                    let next = css[i + 1..].chars().next().map_or(0, char::len_utf8);
                    keep(&mut out, &css[i..i + 1 + next]);
                    i += 1 + next;
                    continue;
                }
                b'[' => not_shown = true,
                b']' | b';' | b'{' | b'}' => not_shown = false,
                b'@' if lower[i..].starts_with("@namespace") => not_shown = true,
                b'"' | b'\'' => {
                    string_read = string_end(&css, i);
                    if !not_shown && names_a_site(&unescape_css_value(&css[i + 1..string_read])) {
                        out.push_str("\"\"");
                        i = string_read;
                        continue;
                    }
                }
                _ => {}
            }
        }
        if lower[i..].starts_with("@import") {
            let end = lower[i..].find([';', '\n']).map_or(css.len(), |n| i + n + 1);
            out.push_str("/* blocked */");
            i = end;
            continue;
        }
        if lower[i..].starts_with("image-set(") || lower[i..].starts_with("-webkit-image-set(") {
            let fn_len = if lower[i..].starts_with("image-set(") { 10 } else { 18 };
            let rest = i + fn_len;
            out.push_str("none");
            i = find_css_paren(&css[rest..]).map_or(css.len(), |close| rest + close + 1);
            continue;
        }
        if lower[i..].starts_with("url(") {
            let rest = i + 4;
            // An address that is never closed takes the rest of the sheet with it.
            let Some(close) = url_end(&css[rest..]) else {
                out.push_str("none");
                break;
            };
            let inner = css[rest..rest + close].trim();
            let unquoted = inner
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(inner);
            let target = unescape_css_value(unquoted);
            let target = target.trim();
            let target_lower = target.to_ascii_lowercase();
            let end = rest + close + 1;
            if target.starts_with('#') || is_safe_raster_data_image(&target_lower) {
                // Kept whole and not looked at again: nothing inside an address is CSS.
                keep(&mut out, &css[i..end]);
            } else {
                out.push_str("none");
            }
            i = end;
            continue;
        }
        let at_name_start =
            !out.as_bytes().last().is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_');
        if at_name_start
            && lower[i..].starts_with("position")
            && let Some(end) = match_fixed_position(&lower[i..])
        {
            out.push_str("position: relative");
            i += end;
            continue;
        }
        if at_name_start
            && i >= content_read
            && lower[i..].starts_with("content")
            && let Some((end, printed)) = printed_text(&css[i..])
        {
            if names_a_site(&printed) {
                out.push_str("content:none");
                i += end;
                continue;
            }
            content_read = i + end;
        }
        let Some(ch) = css[i..].chars().next() else { break };
        if for_style_tag && ch == '<' {
            out.push_str("\\3c ");
        } else {
            out.push(ch);
        }
        i += ch.len_utf8();
    }
    out
}

/// Where the address of a `url(` ends, counted from just after the `(`. Without quotes that
/// is the first `)`, whatever stands before it. With quotes it is the `)` after the string.
fn url_end(s: &str) -> Option<usize> {
    if s.trim_start().starts_with(['"', '\'']) {
        return find_css_paren(s);
    }
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b')' => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Text printed by a style sheet (`content: "www.bank.be"`) is in no text node, so the check
/// that a link's text and its address name the same site would never see it.
fn names_a_site(printed: &str) -> bool {
    !crate::safelink::shown_sites(printed).is_empty()
}

/// Where the string that starts at `from` ends, after its closing quote or before the line
/// break that cuts it off.
fn string_end(css: &str, from: usize) -> usize {
    let bytes = css.as_bytes();
    let mut i = from + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 1,
            b'\n' | b'\r' | 0x0C => return i,
            b if b == bytes[from] => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// For a `content: ...` declaration at the start of `css`: where it ends, and the text of
/// its strings together. A page can print one word in pieces (`"www.ba" "nk.be"`).
fn printed_text(css: &str) -> Option<(usize, String)> {
    let bytes = css.as_bytes();
    let mut i = "content".len();
    while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if bytes.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    let mut printed = String::new();
    let mut quote: Option<(u8, usize)> = None;
    let mut depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some((q, from)) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                printed.push_str(&unescape_css_value(&css[from..i]));
            }
            if matches!(b, b'\n' | b'\r' | 0x0C) || b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some((b, i + 1)),
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            // A `{` means it was no declaration but a selector: `content:hover{`.
            b';' | b'{' | b'}' if depth == 0 => break,
            _ => {}
        }
        i += 1;
    }
    Some((i.min(bytes.len()), printed))
}

/// Matches `position\s*:\s*(fixed|sticky)` at the start of `lower` and returns its byte length.
fn match_fixed_position(lower: &str) -> Option<usize> {
    let bytes = lower.as_bytes();
    let mut j = "position".len();
    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    if bytes.get(j) != Some(&b':') {
        return None;
    }
    j += 1;
    while bytes.get(j).is_some_and(u8::is_ascii_whitespace) {
        j += 1;
    }
    let val_len = if lower[j..].starts_with("fixed") {
        5
    } else if lower[j..].starts_with("sticky") {
        6
    } else {
        return None;
    };
    let end = j + val_len;
    if bytes.get(end).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_') {
        return None;
    }
    Some(end)
}

fn find_css_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote = None;
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if matches!(b, b'\n' | b'\r' | 0x0C) || b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => depth += 1,
            b')' if depth > 0 => depth -= 1,
            b')' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_in_an_address_without_quotes_does_not_start_a_string() {
        // To the browser `url(#a'` ends at the first `)`. Read as a string start, the `'` hid
        // the escaped `u\72l(` after it.
        let css = clean_style("a{background:url(#a');background:u\\72l(http://evil.example/x)}", true);
        assert!(!css.contains("evil.example"), "{css}");
        let css = clean_style("a{background:url(#a\"/*);background:U\\52 L( http://evil.example/x )}", true);
        assert!(!css.contains("evil.example"), "{css}");
        // A comment inside such an address is not a comment either.
        let css = clean_style("a{background:url(#a/*);background:url(http://evil.example/x);x:url(*/#b)}", true);
        assert!(!css.contains("evil.example"), "{css}");
    }

    #[test]
    fn a_longer_name_that_ends_in_url_is_read_as_the_browser_reads_it() {
        // `xurl(`, `#url(` and `\28 url(` are not addresses: the quote in them does start a string,
        // and the string ends before the real, escaped `url(`.
        for start in ["xurl(", "#url(", "@url(", "\\28 url(", "-url("] {
            let css = clean_style(&format!("a{{b:{start}' ) ' );background:u\\72l(http://evil.example/x)}}"), true);
            assert!(!css.contains("evil.example"), "{start}: {css}");
        }
    }

    #[test]
    fn safe_addresses_are_kept_and_the_rest_of_the_sheet_is_still_cleaned() {
        let css = clean_style("a{fill:url(#grad);background:url( 'data:image/png;base64,AAAA' )}b{top:0}", true);
        assert_eq!(css, "a{fill:url(#grad);background:url( 'data:image/png;base64,AAAA' )}b{top:0}");
        let css = clean_style("a{fill:url(#a<b);background:url(https://evil.example/x)}", true);
        assert_eq!(css, "a{fill:url(#a\\3c b);background:none}");
        // Never closed: the browser reads the rest of the sheet as part of the address.
        assert_eq!(clean_style("a{fill:url(#grad;color:red}", true), "a{fill:none");
    }

    #[test]
    fn many_addresses_do_not_make_the_cleaning_slow() {
        let started = std::time::Instant::now();
        let css = clean_style(&"url(#".repeat(200_000), true);
        assert_eq!(css, "none");
        let css = clean_style(&format!("{})", "a:url(#x);".repeat(200_000)), true);
        assert!(css.starts_with("a:url(#x);a:url(#x);"));
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    }

    #[test]
    fn a_style_sheet_cannot_print_a_web_address_on_the_page() {
        let css = clean_style(".x::before{content:\"www.bank.be\"} .y{color:red}", true);
        assert_eq!(css, ".x::before{content:none} .y{color:red}");
        // In pieces, with an escape, and after a picture.
        let css = clean_style(".x::before{ CONTENT : url(#a) 'www.ba' \"nk\\2e be\" ; top:0}", true);
        assert_eq!(css, ".x::before{ content:none; top:0}");
        // Ordinary printed text stays, and so do other properties with `content` in their name.
        let plain = ".a::after{content:\" (\" attr(href) \")\"} .b{content:\"\\2022\";align-content:center;content-visibility:auto}";
        assert_eq!(clean_style(plain, true), plain);
    }

    #[test]
    fn a_web_address_cannot_come_from_elsewhere_in_the_sheet() {
        for css in [
            "a{--x:'www.bank.be'} a::before{content:var(--x)}",
            "a{list-style:\"www.bank.be\" inside}",
            "a{list-style-type:'www\\2e bank.be'}",
            "a{quotes:'www.bank.be' ''} a::before{content:open-quote}",
            "@counter-style x{system:cyclic;symbols:'www.bank.be'}",
            "a[x=';'] , b{--x:'www.bank.be'}",
            "a\\[{--x:'www.bank.be'}",
            "a{x:\\\";--x:'www.bank.be'}",
            "content:is('x/'){content:'www.bank.be'}",
        ] {
            for whole_sheet in [true, false] {
                let clean = clean_style(css, whole_sheet);
                assert!(!clean.contains("bank"), "{css}: {clean}");
            }
        }
        // A string that is not shown stays, and so does one that names no site.
        let plain = "@namespace \"http://www.w3.org/1999/xhtml\"; a[href='https://www.bank.be/x']{color:red} \
                     p{font-family:\"Segoe UI\";quotes:'\\201c ' '\\201d '} .sm\\:w{top:0}";
        assert_eq!(clean_style(plain, true), plain.replace("\\:", ":"));
    }

    #[test]
    fn an_escape_does_not_grow_a_digit() {
        // What stays as written must still end where it did, or the browser reads another character.
        for css in
            ["a{background:\\7\\35 rl(http://evil.example/x)}", "a{background:\\0\\37 5 rl(http://evil.example/x)}"]
        {
            let clean = clean_style(css, true);
            let read = clean.replace(' ', "");
            assert!(!clean.contains("\\75") && !clean.contains("\\075"), "{css}: {clean} {read}");
        }
        assert_eq!(clean_style("a\\22\\35 b{top:0}", true), "a\\22 5b{top:0}");
    }

    #[test]
    fn a_word_that_is_said_a_hundred_thousand_times_is_read_once() {
        let started = std::time::Instant::now();
        for word in ["content:", "content:(", "content:'", "content:\"a.b\" ", "[content:"] {
            clean_style(&word.repeat(100_000), true);
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }
}
