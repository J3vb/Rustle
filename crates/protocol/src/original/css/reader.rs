//! Splits a style sheet into the same pieces as a browser does (CSS Syntax Level 3,
//! section 4), and writes a piece so that it can be read in one way only.
//!
//! The mail decides what a sheet looks like, so a sheet can be written to be read in two
//! ways: with a string that seems to end earlier, a comment that is none, a `url(` in
//! escapes. So no text of the mail that needs care is handed on as it was. A name is written
//! with plain letters or as `\` and digits, a string always ends with its quote, and an
//! address with anything odd in it gets quotes.

use std::fmt::Write;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::original) enum Piece {
    /// White space, or the `<!--` and `-->` that old mail puts around a sheet.
    White,
    Comment,
    Name,
    /// A name with its `(`.
    Function,
    /// `@media`
    At,
    /// `#logo`, `#fff`
    Hash,
    /// A number with its unit.
    Number,
    Text,
    /// A string that is cut off by the end of the line. The browser drops what it stands in.
    BrokenText,
    /// `url(...)`, with or without quotes.
    Address,
    /// An address the browser cannot read, up to its `)`.
    BrokenAddress,
    /// One character: a bracket, `:`, `;`, `,`, `>` and so on.
    Mark(u8),
}

pub(in crate::original) struct Reader<'a> {
    css: &'a str,
    from: usize,
    at: usize,
    /// What the last piece says, with its escapes read: the name, the string, the address,
    /// or the unit of a number.
    pub(in crate::original) said: String,
    /// Where the unit of a number starts.
    unit_at: usize,
    /// The sheet ended in the middle of the last piece.
    cut_off: bool,
}

fn is_line_end(b: u8) -> bool {
    matches!(b, b'\n' | b'\r' | 0x0C)
}

fn is_white(b: u8) -> bool {
    matches!(b, b' ' | b'\t') || is_line_end(b)
}

fn starts_a_name(b: u8) -> bool {
    b.is_ascii_alphabetic() || matches!(b, b'_' | 0) || !b.is_ascii()
}

/// Letters that every browser takes as part of a name. Newer rules leave some of the other
/// characters outside ASCII out (a curly quote, a hard space), older ones take them all.
fn is_plain_in_a_name(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '-' | '_' | '\u{B7}' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{37D}'
            | '\u{37F}'..='\u{1FFF}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}'
            | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' | '\u{10000}'..)
}

impl<'a> Reader<'a> {
    pub(in crate::original) fn new(css: &'a str) -> Self {
        Self { css, from: 0, at: 0, said: String::new(), unit_at: 0, cut_off: false }
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.css.as_bytes().get(at).copied()
    }

    /// A `\` stands at `at`: does it start an escape? Not at the end of a line.
    fn is_escape(&self, at: usize) -> bool {
        self.byte(at) == Some(b'\\') && !self.byte(at + 1).is_some_and(is_line_end)
    }

    fn name_starts(&self, at: usize) -> bool {
        match self.byte(at) {
            Some(b'-') => self.byte(at + 1).is_some_and(|b| b == b'-' || starts_a_name(b)) || self.is_escape(at + 1),
            Some(b'\\') => self.is_escape(at),
            Some(b) => starts_a_name(b),
            None => false,
        }
    }

    fn skip_white(&mut self) {
        while self.byte(self.at).is_some_and(is_white) {
            self.at += 1;
        }
    }

    /// One plain character, as the browser takes it.
    fn take_char(&mut self) {
        let Some(c) = self.css[self.at..].chars().next() else { return };
        self.said.push(if c == '\0' { char::REPLACEMENT_CHARACTER } else { c });
        self.at += c.len_utf8();
    }

    /// The escape at the `\` we are at.
    fn take_escape(&mut self) {
        self.at += 1;
        let digits = (0..6).take_while(|n| self.byte(self.at + n).is_some_and(|b| b.is_ascii_hexdigit())).count();
        if digits == 0 {
            if self.at >= self.css.len() {
                self.said.push(char::REPLACEMENT_CHARACTER);
            }
            return self.take_char();
        }
        let code = u32::from_str_radix(&self.css[self.at..self.at + digits], 16).unwrap_or(0);
        self.said.push(char::from_u32(code).filter(|c| *c != '\0').unwrap_or(char::REPLACEMENT_CHARACTER));
        self.at += digits;
        // One white space ends the digits and belongs to them.
        self.at += match (self.byte(self.at), self.byte(self.at + 1)) {
            (Some(b'\r'), Some(b'\n')) => 2,
            (Some(b), _) if is_white(b) => 1,
            _ => 0,
        };
    }

    fn take_name(&mut self) {
        while let Some(b) = self.byte(self.at) {
            if starts_a_name(b) || b.is_ascii_digit() || b == b'-' {
                self.take_char();
            } else if self.is_escape(self.at) {
                self.take_escape();
            } else {
                break;
            }
        }
    }

    fn take_text(&mut self) -> Piece {
        let quote = self.byte(self.at);
        self.at += 1;
        while let Some(b) = self.byte(self.at) {
            if Some(b) == quote {
                self.at += 1;
                return Piece::Text;
            }
            if is_line_end(b) {
                return Piece::BrokenText;
            }
            if b != b'\\' {
                self.take_char();
            } else if self.at + 1 == self.css.len() {
                self.at += 1;
            } else if self.is_escape(self.at) {
                self.take_escape();
            } else {
                // The line goes on after a `\` at its end.
                self.at += if self.css[self.at + 1..].starts_with("\r\n") { 3 } else { 2 };
            }
        }
        self.cut_off = true;
        Piece::Text
    }

    fn digits(&self, at: usize) -> usize {
        self.css.as_bytes()[at.min(self.css.len())..].iter().take_while(|b| b.is_ascii_digit()).count()
    }

    /// Where a number that starts at `at` ends, without its unit.
    fn number_end(&self, at: usize) -> Option<usize> {
        let mut end = at + usize::from(matches!(self.byte(at), Some(b'+' | b'-')));
        let whole = self.digits(end);
        end += whole;
        let part = if self.byte(end) == Some(b'.') { self.digits(end + 1) } else { 0 };
        if part > 0 {
            end += 1 + part;
        } else if whole == 0 {
            return None;
        }
        if matches!(self.byte(end), Some(b'e' | b'E')) {
            let from = end + 1 + usize::from(matches!(self.byte(end + 1), Some(b'+' | b'-')));
            let power = self.digits(from);
            if power > 0 {
                end = from + power;
            }
        }
        Some(end)
    }

    /// The address of a `url(`, from just after the `(`.
    fn take_address(&mut self) -> Piece {
        let start = self.at;
        self.said.clear();
        self.skip_white();
        if matches!(self.byte(self.at), Some(b'"' | b'\'')) {
            let text = self.take_text();
            self.skip_white();
            match self.byte(self.at) {
                Some(b')') if text == Piece::Text => {
                    self.at += 1;
                    return Piece::Address;
                }
                None if text == Piece::Text => {
                    self.cut_off = true;
                    return Piece::Address;
                }
                // More than a string: a function like any other.
                _ => {
                    self.at = start;
                    self.cut_off = false;
                    self.said.clear();
                    self.said.push_str("url");
                    return Piece::Function;
                }
            }
        }
        while let Some(b) = self.byte(self.at) {
            match b {
                b')' => {
                    self.at += 1;
                    return Piece::Address;
                }
                b if is_white(b) => {
                    self.skip_white();
                    if !matches!(self.byte(self.at), None | Some(b')')) {
                        return self.skip_broken_address();
                    }
                }
                b'"' | b'\'' | b'(' | 1..=0x08 | 0x0B | 0x0E..=0x1F | 0x7F => return self.skip_broken_address(),
                b'\\' if self.is_escape(self.at) => self.take_escape(),
                b'\\' => return self.skip_broken_address(),
                _ => self.take_char(),
            }
        }
        self.cut_off = true;
        Piece::Address
    }

    fn skip_broken_address(&mut self) -> Piece {
        while let Some(b) = self.byte(self.at) {
            if b == b')' {
                self.at += 1;
                break;
            }
            if self.is_escape(self.at) { self.take_escape() } else { self.at += 1 }
        }
        Piece::BrokenAddress
    }

    /// The next piece, `None` at the end of the sheet.
    pub(in crate::original) fn read(&mut self) -> Option<Piece> {
        self.from = self.at;
        self.cut_off = false;
        self.said.clear();
        let first = self.byte(self.at)?;
        let rest = &self.css.as_bytes()[self.at..];
        if is_white(first) {
            self.skip_white();
            return Some(Piece::White);
        }
        if rest.starts_with(b"/*") {
            self.at = self.css[self.at + 2..].find("*/").map_or(self.css.len(), |n| self.at + 2 + n + 2);
            return Some(Piece::Comment);
        }
        if rest.starts_with(b"<!--") || rest.starts_with(b"-->") {
            self.at += if first == b'<' { 4 } else { 3 };
            return Some(Piece::White);
        }
        if matches!(first, b'"' | b'\'') {
            return Some(self.take_text());
        }
        if let Some(end) = self.number_end(self.at) {
            self.at = end;
            self.unit_at = end;
            if self.name_starts(end) {
                self.take_name();
            }
            return Some(Piece::Number);
        }
        if self.name_starts(self.at) {
            self.take_name();
            if self.byte(self.at) != Some(b'(') {
                return Some(Piece::Name);
            }
            self.at += 1;
            return Some(if self.says("url") { self.take_address() } else { Piece::Function });
        }
        self.at += 1;
        if first == b'#' || (first == b'@' && self.name_starts(self.at)) {
            self.take_name();
        }
        Some(match first {
            b'#' if self.at > self.from + 1 => Piece::Hash,
            b'@' if self.at > self.from + 1 => Piece::At,
            _ => Piece::Mark(first),
        })
    }

    /// One of these characters comes next.
    pub(in crate::original) fn next_is(&self, any_of: &[u8]) -> bool {
        self.byte(self.at).is_some_and(|b| any_of.contains(&b))
    }

    pub(in crate::original) fn says(&self, word: &str) -> bool {
        self.said.eq_ignore_ascii_case(word)
    }

    /// Write the last piece. It is copied when it can be read in one way only.
    pub(in crate::original) fn write(&self, piece: Piece, out: &mut String) {
        let raw = &self.css[self.from..self.at];
        let odd = |c: char| matches!(c, '\\' | '<' | '\0'..='\x1F' | '\x7F');
        match piece {
            Piece::White if raw.bytes().all(is_white) => out.push_str(raw),
            Piece::White => out.push(' '),
            // Not white space: `p/**/.a` is `p.a`.
            Piece::Comment => out.push_str("/**/"),
            Piece::Text | Piece::Address if !self.cut_off && !raw.contains(odd) => out.push_str(raw),
            Piece::Text => write_text(&self.said, out),
            Piece::Address => {
                out.push_str("url(");
                write_text(&self.said, out);
                out.push(')');
            }
            Piece::BrokenText => out.push_str("\"\""),
            Piece::BrokenAddress => out.push_str("none"),
            Piece::Mark(mark) => out.push(char::from(mark)),
            _ if raw.chars().all(|c| is_plain_in_a_name(c) || matches!(c, '#' | '@' | '(' | '+' | '.')) => {
                out.push_str(raw);
            }
            Piece::Name => write_name(&self.said, false, out),
            Piece::Function => {
                write_name(&self.said, false, out);
                out.push('(');
            }
            Piece::At => {
                out.push('@');
                write_name(&self.said, false, out);
            }
            Piece::Hash => {
                // `#\31 a` is the name of an element, `#1a` only a colour.
                out.push('#');
                write_name(&self.said, !self.name_starts(self.from + 1), out);
            }
            Piece::Number => {
                out.push_str(&self.css[self.from..self.unit_at]);
                let mut unit = self.said.as_str();
                // `5\65 3` is a 5 with a unit, and not the number `5e3`.
                if unit.starts_with(['e', 'E']) {
                    write_escape('e', out);
                    unit = &unit[1..];
                }
                write_name(unit, true, out);
            }
        }
    }
}

fn write_escape(c: char, out: &mut String) {
    let _ = write!(out, "\\{:x} ", u32::from(c));
}

fn write_text(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\' | '<') || c.is_ascii_control() { write_escape(c, out) } else { out.push(c) }
    }
    out.push('"');
}

/// `inside`: these letters do not start the name, so a digit or `-` needs no care.
fn write_name(name: &str, inside: bool, out: &mut String) {
    // `1a`, `-1` and `-` are names only when their first character is an escape. So is `--`
    // in front of a `>`.
    let after_dash = name.strip_prefix('-').unwrap_or(name);
    let escape_first =
        !inside && (matches!(after_dash, "" | "-") || after_dash.starts_with(|c: char| c.is_ascii_digit()));
    for (n, c) in name.chars().enumerate() {
        if is_plain_in_a_name(c) && !(n == 0 && escape_first) { out.push(c) } else { write_escape(c, out) }
    }
}
