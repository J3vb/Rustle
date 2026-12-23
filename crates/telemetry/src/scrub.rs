//! Blank out what a support bundle must not carry: secrets, mail text, addresses,
//! server names, IP addresses and the Windows user name.
//!
//! The log already masks addresses (`j***@example.com`) and never writes passwords or
//! tokens; this is a second, stricter pass for text that leaves the PC.
//! Each address or server gets a number (`[address 1]`, `[server 2]`), the same one
//! everywhere in the bundle, so a log still shows which lines belong together.
//! Big mail providers keep their name: "this is a Gmail account" helps to find a bug
//! and says nothing about who you are.

use std::collections::HashMap;
use std::net::{Ipv4Addr, Ipv6Addr};

/// Field names whose value is always blanked: anything that might be a secret.
const SECRET_WORDS: &[&str] = &[
    "password",
    "passwd",
    "secret",
    "token",
    "authorization",
    "bearer",
    "cookie",
    "credential",
    "apikey",
    "api_key",
    "api-key",
    "code_verifier",
    "client_assertion",
];

/// Field names whose value is mail or calendar text. A number (an id) stays.
const CONTENT_KEYS: &[&str] = &[
    "subject",
    "snippet",
    "body",
    "preview",
    "title",
    "summary",
    "location",
    "description",
    "calendar",
    "display_name",
    "attendee",
    "organizer",
    "filename",
];

/// Servers of big mail providers: their names stay in the bundle.
const PROVIDERS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "google.com",
    "googleapis.com",
    "outlook.com",
    "office365.com",
    "office.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "microsoft.com",
    "microsoftonline.com",
    "yahoo.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "apple.com",
    "aol.com",
    "gmx.com",
    "gmx.net",
    "proton.me",
    "protonmail.com",
    "fastmail.com",
    "zoho.com",
    "yandex.com",
    "telenet.be",
    "skynet.be",
    "proximus.be",
];

/// Endings that make `name.ext` a file name rather than a server.
const FILE_ENDINGS: &[&str] = &[
    "rs", "json", "jsonl", "toml", "txt", "log", "exe", "dll", "db", "html", "htm", "ics", "vcf", "eml", "pdf", "png",
    "jpg", "jpeg", "gif", "svg", "zip", "ico", "md", "lock", "part", "tmp", "docx", "xlsx", "pptx", "csv", "sys",
    "msi", "ps1", "bat", "cmd", "ttf", "otf", "wav", "webp", "bmp", "js", "css", "xml", "key", "pub",
];

/// What was blanked, to show the user.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Blanked {
    pub addresses: usize,
    pub servers: usize,
    pub ip_addresses: usize,
    pub secrets: usize,
    pub mail_text: usize,
    pub user_names: usize,
}

/// One scrubber per bundle, so a server keeps its number in every file.
#[derive(Debug, Default)]
pub struct Scrubber {
    addresses: HashMap<String, usize>,
    servers: HashMap<String, usize>,
    ips: HashMap<String, usize>,
    /// The Windows user and computer name, blanked wherever they show up.
    names: Vec<String>,
    pub blanked: Blanked,
}

impl Scrubber {
    pub fn new() -> Self {
        Self::default()
    }

    /// Also blank these words (the Windows user name, the computer name). Short ones are
    /// left out: they would blank parts of ordinary words.
    pub fn with_names(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.names = names.into_iter().filter(|n| n.chars().count() >= 3).collect();
        // Longest first: "JEROEN-PC" goes whole before "Jeroen" could blank half of it.
        self.names.sort_by_key(|n| std::cmp::Reverse(n.len()));
        self
    }

    pub fn scrub(&mut self, text: &str) -> String {
        // Log files written before the log itself left these out.
        let text = crate::mask_server_text(text);
        let text = self.values(&text);
        let text = self.addresses(&text);
        // Blank known user/computer names before generic path matching so multi-word
        // Windows profile names are redacted whole before path heuristics split on spaces.
        let text = self.names(&text);
        let text = self.user_paths(&text);
        let text = self.ips(&text);
        self.servers(&text)
    }

    /// `password="x"`, `"token":"x"`, `subject: "x"`: the value goes.
    fn values(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(sep) = rest.find([':', '=']) {
            let (before, after) = rest.split_at(sep);
            let is_secret = |key: &str| {
                let lower = key.to_ascii_lowercase();
                !key.is_empty() && SECRET_WORDS.iter().any(|w| lower.contains(w))
            };
            let mut key = key_before(before);
            // `client_secret = x`, as TOML writes it. Only for secrets: elsewhere a space
            // before the sign means the word is not a field name.
            let spaced = key_before(before.trim_end_matches(' '));
            if key.is_empty() && is_secret(spaced) {
                key = spaced;
            }
            let secret = is_secret(key);
            let content = !secret && CONTENT_KEYS.contains(&key.to_ascii_lowercase().as_str());
            out.push_str(before);
            out.push_str(&after[..1]);
            rest = &after[1..];
            if !secret && !content {
                continue;
            }
            let lead = rest.len() - rest.trim_start_matches(' ').len();
            out.push_str(&rest[..lead]);
            rest = &rest[lead..];
            let (value, tail) = split_value(rest);
            let (value, tail) = with_scheme_word(rest, value, tail);
            if value.is_empty() || (content && value.trim_matches(['"', '\\']).parse::<i64>().is_ok()) {
                continue;
            }
            let (open, close) = quotes_of(value);
            out.push_str(open);
            out.push_str("[removed]");
            out.push_str(close);
            if secret {
                self.blanked.secrets += 1;
            } else {
                self.blanked.mail_text += 1;
            }
            rest = tail;
        }
        out.push_str(rest);
        let out = blank_after_word_ci(&out, "bearer", &mut self.blanked.secrets);
        let out = blank_after_word_ci(&out, "basic", &mut self.blanked.secrets);
        blank_query_secrets(&out, &mut self.blanked.secrets)
    }

    fn addresses(&mut self, text: &str) -> String {
        let text = self.addresses_with_sep(text, "@");
        if text.contains("%40") { self.addresses_with_sep(&text, "%40") } else { text }
    }

    fn addresses_with_sep(&mut self, text: &str, sep: &str) -> String {
        if !text.contains(sep) {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(sep) {
            let (before, after) = (&rest[..at], &rest[at + sep.len()..]);
            let local_len: usize = before.chars().rev().take_while(|c| local_char(*c)).map(char::len_utf8).sum();
            let domain_len: usize = after.chars().take_while(|c| host_char(*c)).map(char::len_utf8).sum();
            let domain = after[..domain_len].trim_end_matches(['.', '-']);
            let local = &before[before.len() - local_len..];
            if local.is_empty() || !domain.contains('.') || domain.starts_with('.') {
                out.push_str(before);
                out.push_str(sep);
                rest = after;
                continue;
            }
            out.push_str(&before[..before.len() - local_len]);
            let whole = format!("{local}@{domain}").to_lowercase();
            let next = self.addresses.len() + 1;
            let n = *self.addresses.entry(whole).or_insert(next);
            self.blanked.addresses += 1;
            out.push_str(&format!("[address {n}]{sep}"));
            let shown = self.server(domain);
            out.push_str(&shown);
            rest = &after[domain.len()..];
        }
        out.push_str(rest);
        out
    }

    /// `C:\Users\jeroen\...`, also with doubled/quadrupled `\\` in JSON logs, and `/home/jeroen/`.
    fn user_paths(&mut self, text: &str) -> String {
        let bytes = text.as_bytes();
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        while i < bytes.len() {
            if let Some(after_prefix) = match_user_dir_prefix(text, i) {
                out.push_str(&text[i..after_prefix]);
                let rest = &text[after_prefix..];
                if rest.starts_with("[user]") {
                    out.push_str("[user]");
                    i = after_prefix + "[user]".len();
                    continue;
                }
                let name_len = profile_segment_len(rest);
                if name_len > 0 {
                    out.push_str("[user]");
                    self.blanked.user_names += 1;
                }
                i = after_prefix + name_len;
                continue;
            }
            let Some(ch) = text[i..].chars().next() else { break };
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn names(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        for name in &self.names {
            let wanted = name.to_lowercase();
            if wanted.is_empty() {
                continue;
            }
            // Map every byte of the case-folded string back to its original character's
            // byte span in `out`, so length-changing folds (e.g. `İ` -> `i\u{307}`) never
            // abort redaction or slice mid-codepoint.
            let mut lower = String::with_capacity(out.len());
            let mut bounds: Vec<(usize, usize)> = Vec::with_capacity(out.len());
            for (orig_start, ch) in out.char_indices() {
                let orig_end = orig_start + ch.len_utf8();
                for lc in ch.to_lowercase() {
                    let before = lower.len();
                    lower.push(lc);
                    for _ in before..lower.len() {
                        bounds.push((orig_start, orig_end));
                    }
                }
            }
            let mut done = String::with_capacity(out.len());
            let mut from = 0;
            let mut search = 0;
            while let Some(found) = lower[search..].find(&wanted) {
                let at = search + found;
                let end = at + wanted.len();
                let clean_edges = (at == 0 || bounds[at - 1].0 != bounds[at].0)
                    && (end == bounds.len() || bounds[end - 1].0 != bounds[end].0);
                let whole_word = clean_edges
                    && !lower[..at].chars().next_back().is_some_and(word_char)
                    && !lower[end..].chars().next().is_some_and(word_char);
                if whole_word {
                    let orig_at = bounds[at].0;
                    let orig_end = bounds[end - 1].1;
                    if orig_at >= from {
                        done.push_str(&out[from..orig_at]);
                        done.push_str("[user]");
                        self.blanked.user_names += 1;
                        from = orig_end;
                    }
                }
                search = end;
            }
            done.push_str(&out[from..]);
            out = done;
        }
        out
    }

    fn ips(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.char_indices().peekable();
        let mut prev: Option<char> = None;
        while let Some((start, c)) = chars.next() {
            let fits = |ch: char| ch.is_ascii_hexdigit() || ch == ':' || ch == '.';
            if !fits(c) {
                out.push(c);
                prev = Some(c);
                continue;
            }
            let mut end = start + c.len_utf8();
            let mut last = c;
            while let Some(&(i, next)) = chars.peek() {
                if !fits(next) {
                    break;
                }
                end = i + next.len_utf8();
                last = next;
                chars.next();
            }
            let run = &text[start..end];
            let after = text[end..].chars().next();
            let replaced = if !after.is_some_and(word_char) {
                if !prev.is_some_and(word_char) {
                    self.replace_ip_run(run)
                } else if let Some(rest) = run.strip_prefix(':')
                    && !rest.starts_with(':')
                {
                    // `host:81.82.83.84` or `peer:2a02:1810::5` starts with `:` right after a word char.
                    self.replace_ip_run(rest).map(|s| format!(":{s}"))
                } else {
                    None
                }
            } else {
                None
            };
            match replaced {
                Some(new) => out.push_str(&new),
                None => out.push_str(run),
            }
            prev = Some(last);
        }
        out
    }

    fn replace_ip_run(&mut self, run: &str) -> Option<String> {
        let ip = ip_in(run.trim_end_matches(['.', ':']))?;
        if ip.starts_with("127.") || ip == "::1" || ip == "::" {
            return None;
        }
        let next = self.ips.len() + 1;
        let n = *self.ips.entry(ip.to_string()).or_insert(next);
        self.blanked.ip_addresses += 1;
        Some(format!("[ip {n}]{}", &run[ip.len()..]))
    }

    fn servers(&mut self, text: &str) -> String {
        replace_runs(text, host_char, |run| {
            let host = run.trim_end_matches(['.', '-']);
            if !looks_like_server(host) {
                return None;
            }
            let shown = self.server(host);
            (shown != host).then(|| format!("{shown}{}", &run[host.len()..]))
        })
    }

    /// The name a server is shown with: its own for a big provider, else a number.
    fn server(&mut self, host: &str) -> String {
        let lower = host.to_lowercase();
        if lower.starts_with("[server ") || is_provider(&lower) {
            return host.to_string();
        }
        let next = self.servers.len() + 1;
        let n = *self.servers.entry(lower).or_insert(next);
        self.blanked.servers += 1;
        format!("[server {n}]")
    }
}

/// Match `\\+Users\\+` (case-insensitive, allowing mixed `\`/`/`), or `/+home/+` starting at `at`.
fn match_user_dir_prefix(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let sep = *bytes.get(at)?;
    if sep != b'\\' && sep != b'/' {
        return None;
    }
    let mut i = at;
    while matches!(bytes.get(i), Some(b'\\' | b'/')) {
        i += 1;
    }
    let (word, any_sep) = if text[i..].get(..5).is_some_and(|w| w.eq_ignore_ascii_case("users")) {
        (5, true)
    } else if sep == b'/' && text[i..].get(..4).is_some_and(|w| w.eq_ignore_ascii_case("home")) {
        (4, false)
    } else {
        return None;
    };
    i += word;
    let sep_start = i;
    while bytes.get(i).is_some_and(|b| if any_sep { matches!(b, b'\\' | b'/') } else { *b == sep }) {
        i += 1;
    }
    (i > sep_start).then_some(i)
}

/// Length of the user name segment right after `Users\` or `/home/`.
/// Allows spaces inside a Windows profile folder when another path separator follows shortly.
fn profile_segment_len(rest: &str) -> usize {
    let hard_stop = rest.find(['\\', '/', '"', '\'', '\n', '\r']).unwrap_or(rest.len());
    if hard_stop > 0 && hard_stop <= 64 && matches!(rest.as_bytes().get(hard_stop), Some(b'\\' | b'/')) {
        return hard_stop;
    }
    rest.find(['\\', '/', '"', '\'', ' ', '\n', '\r']).unwrap_or(rest.len())
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn local_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '*')
}

fn host_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-')
}

fn is_provider(host: &str) -> bool {
    PROVIDERS.iter().any(|p| host == *p || host.strip_suffix(p).is_some_and(|front| front.ends_with('.')))
}

/// `imap.example.be` yes; `settings.json`, `0.1.0`, `e.g` no.
fn looks_like_server(host: &str) -> bool {
    let labels: Vec<&str> = host.split('.').collect();
    let Some(last) = labels.last() else { return false };
    labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-'))
        && (2..=24).contains(&last.chars().count())
        && last.chars().all(char::is_alphabetic)
        && !FILE_ENDINGS.contains(&last.to_ascii_lowercase().as_str())
}

/// The field name right before a `:` or `=`: `"subject"`, `subject`, `\"subject\"`, `X-Api-Key`.
fn key_before(before: &str) -> &str {
    let trimmed = before.trim_end_matches(['"', '\\']);
    let len: usize = trimmed.chars().rev().take_while(|c| word_char(*c) || *c == '-').map(char::len_utf8).sum();
    &trimmed[trimmed.len() - len..]
}

/// A value right after `:` or `=`: a quoted text (also `\"..\"` inside a JSON string) or one word.
fn split_value(rest: &str) -> (&str, &str) {
    for quote in ["\\\"", "\""] {
        if let Some(inner) = rest.strip_prefix(quote) {
            let mut end = None;
            if quote == "\"" {
                let mut escaped = false;
                for (i, c) in inner.char_indices() {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        end = Some(i);
                        break;
                    }
                }
            } else {
                // Inside a Rust-debug-escaped JSON string (`\"...\"`), an inner escaped quote is `\\\"`
                // (3 backslashes), whereas the closing quote is `\"` (1 backslash) or `\\\\\"` (5, etc.): bs % 4 == 1.
                let bytes = inner.as_bytes();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'"' {
                        let mut bs = 0usize;
                        while i > bs && bytes[i - 1 - bs] == b'\\' {
                            bs += 1;
                        }
                        if bs % 4 == 1 {
                            end = Some(i - 1);
                            break;
                        }
                    }
                    i += 1;
                }
            }
            let end = end.map_or(rest.len(), |e| quote.len() + e + quote.len());
            return rest.split_at(end.min(rest.len()));
        }
    }
    let end = rest.find([' ', ',', '}', ')', ']', '\n', '"', '\\']).unwrap_or(rest.len());
    rest.split_at(end)
}

/// The IP address a run starts with: `81.82.83.84:993` gives `81.82.83.84`.
fn ip_in(run: &str) -> Option<&str> {
    if run.contains(':') && run.parse::<Ipv6Addr>().is_ok() || run.parse::<Ipv4Addr>().is_ok() {
        return Some(run);
    }
    let (ip, port) = run.rsplit_once(':')?;
    (ip.parse::<Ipv4Addr>().is_ok() && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())).then_some(ip)
}

/// `Bearer abc` after `Authorization:` is one value: the word after the scheme goes too.
fn with_scheme_word<'a>(rest: &'a str, value: &'a str, tail: &'a str) -> (&'a str, &'a str) {
    if !(value.eq_ignore_ascii_case("bearer") || value.eq_ignore_ascii_case("basic")) {
        return (value, tail);
    }
    let gap = tail.len() - tail.trim_start_matches([' ', '\t']).len();
    let word = tail[gap..].find([' ', '\t', ',', '}', ')', ']', '\n', '"', '\\']).unwrap_or(tail.len() - gap);
    rest.split_at(value.len() + gap + word)
}

fn quotes_of(value: &str) -> (&'static str, &'static str) {
    if value.starts_with("\\\"") {
        ("\\\"", if value.len() >= 4 && value.ends_with("\\\"") { "\\\"" } else { "" })
    } else if value.starts_with('"') {
        ("\"", if value.len() >= 2 && value.ends_with('"') { "\"" } else { "" })
    } else {
        ("", "")
    }
}

/// `Bearer abc.def` or `bearer\tabc.def` becomes `Bearer [removed]` (preserving leading spaces/tabs).
fn blank_after_word_ci(text: &str, word_lower: &str, count: &mut usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let wlen = word_lower.len();
    while i < text.len() {
        let prev_is_word = text[..i].chars().next_back().is_some_and(word_char);
        if !prev_is_word
            && text.get(i..i + wlen).is_some_and(|s| s.eq_ignore_ascii_case(word_lower))
            && text[i + wlen..].starts_with([' ', '\t'])
        {
            out.push_str(&text[i..i + wlen]);
            i += wlen;
            let ws_len = text[i..].len() - text[i..].trim_start_matches([' ', '\t']).len();
            out.push_str(&text[i..i + ws_len]);
            i += ws_len;
            let rest = &text[i..];
            let end = rest.find([' ', '\t', '"', '\\', ',', '\n', '\r']).unwrap_or(rest.len());
            if end > 0 && !rest.starts_with("[removed]") {
                out.push_str("[removed]");
                *count += 1;
                i += end;
            }
            continue;
        }
        let Some(ch) = text[i..].chars().next() else { break };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Blank values of secret URL query/fragment parameters (`?code=...&state=...`, `#access_token=...`).
fn blank_query_secrets(text: &str, count: &mut usize) -> String {
    const PARAMS: &[&str] = &[
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "client_assertion=",
        "code_verifier=",
        "id_token=",
        "signature=",
        "password=",
        "secret=",
        "token=",
        "state=",
        "code=",
        "sig=",
        "key=",
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let next_delim = rest.find(['?', '&', '#']);
        let next_u26 = rest.find("\\u0026");
        let (at, delim_len) = match (next_delim, next_u26) {
            (Some(a), Some(b)) if b < a => (b, 6),
            (Some(a), _) => {
                let len = if rest[a..].starts_with("&amp;") { 5 } else { 1 };
                (a, len)
            }
            (None, Some(b)) => (b, 6),
            (None, None) => break,
        };
        out.push_str(&rest[..at + delim_len]);
        rest = &rest[at + delim_len..];
        let lower = rest.get(..24).map(str::to_ascii_lowercase).unwrap_or_else(|| rest.to_ascii_lowercase());
        let Some(param) = PARAMS.iter().find(|p| lower.starts_with(**p)) else {
            continue;
        };
        out.push_str(&rest[..param.len()]);
        rest = &rest[param.len()..];
        let end = rest.find(['&', ' ', '"', '\'', '>', '\\', ',', ')', '\r', '\n', '#']).unwrap_or(rest.len());
        if end > 0 && !rest.starts_with("[removed]") {
            out.push_str("[removed]");
            *count += 1;
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

/// Hand each run of `fits` characters that stands alone (no letter, digit or `_` right
/// before or after it) to `change`, and put in what it gives back.
fn replace_runs(text: &str, fits: impl Fn(char) -> bool, mut change: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut prev: Option<char> = None;
    while let Some((start, c)) = chars.next() {
        if !fits(c) {
            out.push(c);
            prev = Some(c);
            continue;
        }
        let mut end = start + c.len_utf8();
        let mut last = c;
        while let Some(&(i, next)) = chars.peek() {
            if !fits(next) {
                break;
            }
            end = i + next.len_utf8();
            last = next;
            chars.next();
        }
        let run = &text[start..end];
        let after = text[end..].chars().next();
        let alone = !prev.is_some_and(word_char) && !after.is_some_and(word_char);
        match alone.then(|| change(run)).flatten() {
            Some(new) => out.push_str(&new),
            None => out.push_str(run),
        }
        prev = Some(last);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrub(text: &str) -> String {
        Scrubber::new().scrub(text)
    }

    /// SEC-2: log files written by 0.4.0 quote a broken `oauth_clients.toml` line, where
    /// TOML puts spaces around the `=`.
    #[test]
    fn a_secret_written_with_spaces_around_the_sign_is_blanked() {
        for line in [
            "client_secret = GOCSPX-Sup3rS3cretValue",
            r#"error="TOML parse error\n3 | client_secret = GOCSPX-Sup3rS3cretValue\n  |  ^""#,
            r#"{"error":"3 | client_secret = \"GOCSPX-Sup3rS3cretValue\n"}"#,
            "password : Sup3rS3cretValue",
        ] {
            let clean = Scrubber::new().scrub(line);
            assert!(!clean.contains("Sup3r") && clean.contains("[removed]"), "{clean}");
        }
    }

    #[test]
    fn secrets_go_whatever_way_they_are_written() {
        let s = scrub(r#"{"password":"hunter2","access_token":"ya29.abc","user":"x"}"#);
        assert_eq!(s, r#"{"password":"[removed]","access_token":"[removed]","user":"x"}"#);
        assert_eq!(scrub("login password=hunter2 ok"), "login password=[removed] ok");
        assert_eq!(
            scrub(r#"ServerConfig { refresh_token: "1//0g", port: 993 }"#),
            r#"ServerConfig { refresh_token: "[removed]", port: 993 }"#
        );
        assert_eq!(
            scrub(r#"{"message":"cfg { client_secret: \"GOCSPX-x\" }"}"#),
            r#"{"message":"cfg { client_secret: \"[removed]\" }"}"#
        );
        assert_eq!(scrub("Authorization: Bearer eyJ.abc.def done"), "Authorization: [removed] done");
        assert_eq!(scrub("sent Bearer eyJ.abc"), "sent Bearer [removed]");
        assert_eq!(scrub(r#""password":"with \"quote\" in it""#), r#""password":"[removed]""#);
    }

    #[test]
    fn mail_text_goes_but_ids_and_counts_stay() {
        assert_eq!(scrub(r#"{"subject":"Your invoice","calendar":4}"#), r#"{"subject":"[removed]","calendar":4}"#);
        assert_eq!(scrub("calendar skipped calendar=Family error=x"), "calendar skipped calendar=[removed] error=x");
        assert_eq!(scrub(r#"{"title":"Dentist"}"#), r#"{"title":"[removed]"}"#);
        assert_eq!(scrub("count=3 folder=[Inbox] took 12ms"), "count=3 folder=[Inbox] took 12ms");
    }

    #[test]
    fn addresses_get_a_number_and_big_providers_keep_their_name() {
        let mut s = Scrubber::new();
        let out = s.scrub("sync j***@gmail.com and jan.peeters@firma.be then j***@gmail.com, info@firma.be");
        assert_eq!(
            out,
            "sync [address 1]@gmail.com and [address 2]@[server 1] then [address 1]@gmail.com, [address 3]@[server 1]"
        );
        assert_eq!(s.blanked.addresses, 4);
        assert_eq!(s.scrub("firma.be"), "[server 1]", "the same server, the same number in a later file");
        assert_eq!(s.scrub("imap.firma.be:993"), "[server 2]:993");
    }

    #[test]
    fn servers_go_but_file_names_versions_and_code_paths_stay() {
        assert_eq!(scrub(r#"{"host":"mail.example.org","port":993}"#), r#"{"host":"[server 1]","port":993}"#);
        assert_eq!(
            scrub("connect imap.gmail.com:993 outlook.office365.com"),
            "connect imap.gmail.com:993 outlook.office365.com"
        );
        for keep in [
            "settings.json saved",
            "version 0.1.0",
            "rustle.2026-12-17.jsonl",
            "crates/app/src/main.rs:12",
            "rustle_engine::sync took 7.6s",
            "e.g. this",
            "2026-12-17T04:13:38.123456Z",
            "WebView2Loader.dll",
        ] {
            assert_eq!(scrub(keep), keep);
        }
    }

    #[test]
    fn ip_addresses_go_but_times_and_local_ones_stay() {
        assert_eq!(scrub("greeting from 2a02:1810:abcd:1::5 ok"), "greeting from [ip 1] ok");
        assert_eq!(scrub("peer=81.82.83.84:993"), "peer=[ip 1]:993");
        for keep in
            ["at 04:13:38 done", "127.0.0.1:5232", "::1", "rustle_engine::sync", "build 22631.4602", "dead::beef_x"]
        {
            assert_eq!(scrub(keep), keep);
        }
    }

    #[test]
    fn the_windows_user_name_goes_from_paths_and_text() {
        let mut s = Scrubber::new().with_names(["Jeroen".to_string(), "PC".to_string()]);
        assert_eq!(
            s.scrub(r#"{"db":"C:\\Users\\Jeroen\\AppData\\Local\\Rustle\\data\\rustle.db"}"#),
            r#"{"db":"C:\\Users\\[user]\\AppData\\Local\\Rustle\\data\\rustle.db"}"#
        );
        assert_eq!(
            s.scrub(r"C:\Users\jeroen\x and /home/jeroen/.rustle"),
            r"C:\Users\[user]\x and /home/[user]/.rustle"
        );
        assert_eq!(s.scrub("signed in as JEROEN on PC"), "signed in as [user] on PC", "short names are left alone");
        assert_eq!(s.scrub("Jeroens"), "Jeroens", "only whole words");
    }

    #[test]
    fn oauth_urls_basic_auth_and_extended_windows_paths_are_scrubbed() {
        let mut s = Scrubber::new().with_names(["Jeroen".to_string()]);
        assert_eq!(
            s.scrub("GET http://localhost:1234/?code=secret_code&state=csrf_tok HTTP/1.1"),
            "GET http://localhost:1234/?code=[removed]&state=[removed] HTTP/1.1"
        );
        assert_eq!(s.scrub("header Basic dXNlcjpwYXNz done"), "header Basic [removed] done");
        assert_eq!(
            s.scrub(r"\\?\C:\Users\Jeroen\AppData\Local\Rustle\rustle.db"),
            r"\\?\C:\Users\[user]\AppData\Local\Rustle\rustle.db"
        );
    }

    #[test]
    fn odd_text_does_not_panic() {
        for odd in
            ["", "=", ":", "password=", "password:\"", "\\\"", "@", "a@", "@b.c", "é@ü.be", "subject: \\\"x", "Bearer "]
        {
            let _ = scrub(odd);
        }
    }

    #[test]
    fn escaped_paths_spaced_profiles_unicode_casefold_and_extra_secret_forms_are_scrubbed() {
        let mut s = Scrubber::new().with_names(["Jan Peeters".to_string(), "Jeroen".to_string()]);
        assert_eq!(
            s.scrub(r#"{"log_dir":"Some(\"C:\\\\Users\\\\Jeroen\\\\AppData\\\\Local\\\\Rustle\")"}"#),
            r#"{"log_dir":"Some(\"C:\\\\Users\\\\[user]\\\\AppData\\\\Local\\\\Rustle\")"}"#
        );
        assert_eq!(
            s.scrub(r"C:\Users\Jan Peeters\AppData\Local\Rustle\rustle.db"),
            r"C:\Users\[user]\AppData\Local\Rustle\rustle.db"
        );
        assert_eq!(s.scrub(r"C:\users\Other Person\AppData\Local\Rustle"), r"C:\users\[user]\AppData\Local\Rustle");
        // Length-changing case folds (`İ` -> 3 bytes, `Ω` -> 2 bytes) must not panic or skip redaction.
        let out = s.scrub("İ Ω signed in as JEROEN");
        assert!(out.contains("[user]") && !out.contains("JEROEN"), "{out}");
        assert_eq!(s.scrub("header bearer abc.def and basic xyz"), "header bearer [removed] and basic [removed]");
        assert_eq!(s.scrub("X-Api-Key: secret123 ok"), "X-Api-Key: [removed] ok");
        assert_eq!(
            s.scrub("https://a.example/?ok=1&amp;code=123\\u0026state=st#access_token=tok"),
            "https://[server 1]/?ok=1&amp;code=[removed]\\u0026state=[removed]#access_token=[removed]"
        );
        assert_eq!(s.scrub("user=jan.peeters%40firma.be"), "user=[address 1]%40[server 2]");
        assert_eq!(s.scrub("host:81.82.83.84:993"), "host:[ip 1]:993");
    }

    #[test]
    fn idn_domains_json_escaped_quotes_multi_space_auth_mixed_slashes_and_ipv6_are_scrubbed() {
        let mut s = Scrubber::new().with_names(["Jeroen".to_string()]);
        let idn = s.scrub("contact hans@münchen.de on münchen.de");
        assert!(!idn.contains("hans") && !idn.contains("münchen"), "{idn}");

        // JSON-escaped value containing \\\" must scrub the entire secret, not stop at the inner quote.
        let json_esc = s.scrub(r#"{"msg":"\"subject\":\"Secret \\\"Project\\\" X\" done"}"#);
        assert!(!json_esc.contains("Project") && !json_esc.contains("Secret"), "{json_esc}");

        // Multi-space Bearer / Basic tokens.
        assert_eq!(s.scrub("header Bearer   tok123 ok"), "header Bearer   [removed] ok");
        assert_eq!(s.scrub("header Basic\tdXNlcjpwYXNz ok"), "header Basic\t[removed] ok");

        // Mixed-slash Windows profile path.
        assert_eq!(s.scrub(r"C:/Users\Jeroen/AppData/Local/Rustle"), r"C:/Users\[user]/AppData/Local/Rustle");

        // Colon-prefixed public IPv6.
        let v6 = s.scrub("peer ::ffff:81.82.83.84 and ::2a02:1810:1 ok");
        assert!(!v6.contains("81.82.83.84") && !v6.contains("2a02"), "{v6}");
    }
}
