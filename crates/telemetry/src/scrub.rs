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
const SECRET_WORDS: &[&str] =
    &["password", "passwd", "secret", "token", "authorization", "bearer", "cookie", "credential", "apikey", "api_key"];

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
        let text = self.values(text);
        let text = self.addresses(&text);
        let text = self.user_paths(&text);
        let text = self.names(&text);
        let text = self.ips(&text);
        self.servers(&text)
    }

    /// `password="x"`, `"token":"x"`, `subject: "x"`: the value goes.
    fn values(&mut self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(sep) = rest.find([':', '=']) {
            let (before, after) = rest.split_at(sep);
            let key = key_before(before);
            let lower = key.to_ascii_lowercase();
            let secret = !key.is_empty() && SECRET_WORDS.iter().any(|w| lower.contains(w));
            let content = !secret && CONTENT_KEYS.contains(&lower.as_str());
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
        let out = blank_after_word(&out, "Bearer ", &mut self.blanked.secrets);
        let out = blank_after_word(&out, "Basic ", &mut self.blanked.secrets);
        blank_query_secrets(&out, &mut self.blanked.secrets)
    }

    fn addresses(&mut self, text: &str) -> String {
        if !text.contains('@') {
            return text.to_string();
        }
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('@') {
            let (before, after) = (&rest[..at], &rest[at + 1..]);
            let local_len: usize = before.chars().rev().take_while(|c| local_char(*c)).map(char::len_utf8).sum();
            let domain_len: usize = after.chars().take_while(|c| host_char(*c)).map(char::len_utf8).sum();
            let domain = after[..domain_len].trim_end_matches(['.', '-']);
            let local = &before[before.len() - local_len..];
            if local.is_empty() || !domain.contains('.') || domain.starts_with('.') {
                out.push_str(before);
                out.push('@');
                rest = after;
                continue;
            }
            out.push_str(&before[..before.len() - local_len]);
            let whole = format!("{local}@{domain}").to_lowercase();
            let next = self.addresses.len() + 1;
            let n = *self.addresses.entry(whole).or_insert(next);
            self.blanked.addresses += 1;
            out.push_str(&format!("[address {n}]@"));
            let shown = self.server(domain);
            out.push_str(&shown);
            rest = &after[domain.len()..];
        }
        out.push_str(rest);
        out
    }

    /// `C:\Users\jeroen\...`, also with the doubled `\\` of a JSON log line, and `/home/jeroen/`.
    fn user_paths(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        for marker in ["\\\\Users\\\\", "\\Users\\", "/Users/", "/home/"] {
            let mut done = String::with_capacity(out.len());
            let mut rest = out.as_str();
            while let Some(at) = rest.find(marker) {
                let start = at + marker.len();
                done.push_str(&rest[..start]);
                let name_len = rest[start..].find(['\\', '/', '"', '\'', ' ', '\n']).unwrap_or(rest.len() - start);
                if name_len > 0 {
                    done.push_str("[user]");
                    self.blanked.user_names += 1;
                }
                rest = &rest[start + name_len..];
            }
            done.push_str(rest);
            out = done;
        }
        out
    }

    fn names(&mut self, text: &str) -> String {
        let mut out = text.to_string();
        for name in &self.names {
            let lower = out.to_lowercase();
            let wanted = name.to_lowercase();
            // Lower case can change the length of some letters: then leave this text alone.
            if lower.len() != out.len() {
                continue;
            }
            let mut done = String::with_capacity(out.len());
            let mut from = 0;
            let mut search = 0;
            while let Some(found) = lower[search..].find(&wanted) {
                let at = search + found;
                let end = at + wanted.len();
                let whole_word = !lower[..at].chars().next_back().is_some_and(word_char)
                    && !lower[end..].chars().next().is_some_and(word_char);
                if whole_word {
                    done.push_str(&out[from..at]);
                    done.push_str("[user]");
                    self.blanked.user_names += 1;
                    from = end;
                }
                search = end;
            }
            done.push_str(&out[from..]);
            out = done;
        }
        out
    }

    fn ips(&mut self, text: &str) -> String {
        replace_runs(
            text,
            |c| c.is_ascii_hexdigit() || c == ':' || c == '.',
            |run| {
                let ip = ip_in(run.trim_end_matches(['.', ':']))?;
                if ip.starts_with("127.") || ip == "::1" || ip == "::" {
                    return None;
                }
                let next = self.ips.len() + 1;
                let n = *self.ips.entry(ip.to_string()).or_insert(next);
                self.blanked.ip_addresses += 1;
                Some(format!("[ip {n}]{}", &run[ip.len()..]))
            },
        )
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
        let lower = host.to_ascii_lowercase();
        if lower.starts_with("[server ") || is_provider(&lower) {
            return host.to_string();
        }
        let next = self.servers.len() + 1;
        let n = *self.servers.entry(lower).or_insert(next);
        self.blanked.servers += 1;
        format!("[server {n}]")
    }
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn local_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-' | '*')
}

fn host_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '-')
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
        && (2..=24).contains(&last.len())
        && last.chars().all(|c| c.is_ascii_alphabetic())
        && !FILE_ENDINGS.contains(&last.to_ascii_lowercase().as_str())
}

/// The field name right before a `:` or `=`: `"subject"`, `subject`, `\"subject\"`.
fn key_before(before: &str) -> &str {
    let trimmed = before.trim_end_matches(['"', '\\']);
    let len: usize = trimmed.chars().rev().take_while(|c| word_char(*c)).map(char::len_utf8).sum();
    &trimmed[trimmed.len() - len..]
}

/// A value right after `:` or `=`: a quoted text (also `\"..\"` inside a JSON string) or one word.
fn split_value(rest: &str) -> (&str, &str) {
    for quote in ["\\\"", "\""] {
        if let Some(inner) = rest.strip_prefix(quote) {
            let mut end = None;
            let mut escaped = false;
            for (i, c) in inner.char_indices() {
                if quote == "\"" {
                    if escaped {
                        escaped = false;
                    } else if c == '\\' {
                        escaped = true;
                    } else if c == '"' {
                        end = Some(i);
                        break;
                    }
                } else if inner[i..].starts_with("\\\"") {
                    end = Some(i);
                    break;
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
    let gap = tail.len() - tail.trim_start_matches(' ').len();
    let word = tail[gap..].find([' ', ',', '}', ')', ']', '\n', '"', '\\']).unwrap_or(tail.len() - gap);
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

/// `Bearer abc.def` becomes `Bearer [removed]`.
fn blank_after_word(text: &str, word: &str, count: &mut usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(word) {
        out.push_str(&rest[..at + word.len()]);
        rest = &rest[at + word.len()..];
        let end = rest.find([' ', '"', '\\', ',', '\n']).unwrap_or(rest.len());
        if end > 0 && !rest.starts_with("[removed]") {
            out.push_str("[removed]");
            *count += 1;
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

/// Blank values of secret URL query parameters (`?code=...&state=...`).
fn blank_query_secrets(text: &str, count: &mut usize) -> String {
    const PARAMS: &[&str] = &[
        "access_token=",
        "refresh_token=",
        "client_secret=",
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
    while let Some(at) = rest.find(['?', '&']) {
        out.push_str(&rest[..=at]);
        rest = &rest[at + 1..];
        let lower = rest.get(..20).map(str::to_ascii_lowercase).unwrap_or_else(|| rest.to_ascii_lowercase());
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
}
