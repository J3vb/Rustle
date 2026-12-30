//! The mail's own styles (a `<style>` sheet or a `style` attribute), with everything taken
//! out that loads something from the internet or lays the mail over the rest of the page.
//!
//! The sheet is split into pieces the way a browser does it ([`reader`]), each piece is
//! looked at once, and it is written again in a way that can be read in one way only. So
//! what is checked here is what the browser sees.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use markup5ever_rcdom::{Handle, Node, NodeData};

use super::is_safe_raster_data_image;

pub(super) mod reader;

use reader::{Piece, Reader};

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
    let text = Node::new(NodeData::Text { contents: RefCell::new(clean_style(&css).into()) });
    text.parent.set(Some(Rc::downgrade(style)));
    children.push(text);
}

/// The style text as the browser reads it, for checks that look for words in it: comments
/// out, and escapes turned into the letters they stand for.
pub(super) fn normalize_css_for_scan(css: &str) -> String {
    let mut reader = Reader::new(css);
    let mut out = String::with_capacity(css.len());
    while let Some(piece) = reader.read() {
        if piece == Piece::Comment { out.push(' ') } else { reader.write(piece, &mut out) }
    }
    out
}

/// Adds the name in every `attr(...)` of a cleaned sheet, in lower case: the page can print
/// the attributes with these names.
pub(super) fn add_attributes_named(css: &str, names: &mut HashSet<String>) {
    if !css.to_ascii_lowercase().contains("attr(") {
        return;
    }
    let mut reader = Reader::new(css);
    let mut name_comes = false;
    while let Some(piece) = reader.read() {
        match piece {
            Piece::White | Piece::Comment => {}
            Piece::Function => name_comes = reader.says("attr"),
            // `attr(xlink|href)`
            Piece::Mark(b'|') => name_comes = true,
            Piece::Name if name_comes => {
                name_comes = false;
                let name = reader.said.to_ascii_lowercase();
                if !names.contains(&name) {
                    names.insert(name);
                }
            }
            _ => name_comes = false,
        }
    }
}

/// A declaration whose value has to be looked at as a whole.
#[derive(Clone, Copy, PartialEq)]
enum Watched {
    Position,
    Content,
}

struct Cleaner<'a> {
    reader: Reader<'a>,
    out: String,
    /// The closing bracket of every block we are in.
    open: Vec<u8>,
    /// How many of those are a `]`, and how many a `)`.
    square: usize,
    round: usize,
    /// The declaration we are in, where it starts in `out`, and whether its `:` was read.
    watched: Option<(Watched, usize, bool)>,
    /// What is written for a `position:` with a value that is not known to be harmless.
    other_position: Option<&'static str>,
    /// The strings of `content:` together. A page can print one word in pieces.
    printed: String,
    /// In `@namespace "...";`.
    namespace: bool,
    /// In `@import "...";`, which is written as a rule that does nothing.
    importing: bool,
    /// The last thing written is the `none` for something that was taken out.
    taken_out: bool,
}

pub(super) fn clean_style(css: &str) -> String {
    let mut cleaner = Cleaner {
        reader: Reader::new(css),
        out: String::with_capacity(css.len()),
        open: Vec::new(),
        square: 0,
        round: 0,
        watched: None,
        other_position: None,
        printed: String::new(),
        namespace: false,
        importing: false,
        taken_out: false,
    };
    while let Some(piece) = cleaner.reader.read() {
        cleaner.take(piece);
    }
    cleaner.end_declaration();
    cleaner.out
}

impl Cleaner<'_> {
    /// Where declarations and rules stand: not inside `(...)` or `[...]`, however deep.
    fn at_statement(&self) -> bool {
        self.square + self.round == 0
    }

    fn write(&mut self, piece: Piece) {
        self.reader.write(piece, &mut self.out);
    }

    fn take(&mut self, piece: Piece) {
        // Never `none` and the next word as one word.
        if std::mem::take(&mut self.taken_out)
            && !matches!(piece, Piece::White | Piece::Comment | Piece::Text | Piece::BrokenText | Piece::Mark(_))
        {
            self.out.push(' ');
        }
        self.watch(piece);
        match piece {
            Piece::BrokenAddress => self.take_out(),
            Piece::Address => {
                let target = self.reader.said.trim();
                let start: String = target.chars().take(32).collect::<String>().to_ascii_lowercase();
                if target.starts_with('#') || is_safe_raster_data_image(&start) {
                    self.write(piece);
                } else {
                    self.take_out();
                }
            }
            // An address can also be a plain string in these.
            Piece::Function
                if ["url", "src", "image"].iter().any(|name| self.reader.says(name)) || self.is_image_set() =>
            {
                self.open(b')');
                self.skip();
                self.take_out();
            }
            // An unknown rule ends where the browser ends an `@import`, and does nothing.
            Piece::At if self.reader.says("import") => {
                self.importing = true;
                self.out.push_str("@blocked");
            }
            Piece::At => {
                self.namespace = self.reader.says("namespace");
                self.write(piece);
            }
            Piece::Text => {
                // A string in `[href="..."]` or `@namespace "..."` is not shown on the page.
                let shown = self.square == 0 && !self.namespace;
                if self.importing || (shown && names_a_site(&self.reader.said)) {
                    self.out.push_str("\"\"");
                } else {
                    self.write(piece);
                }
            }
            // Not right in front of what follows it: `</style` would end the sheet.
            Piece::Mark(b'<') => self.out.push_str(if self.reader.next_is(b"= \t\r\n\x0C") { "<" } else { "< " }),
            _ => {
                self.write(piece);
                self.brackets(piece);
            }
        }
    }

    fn take_out(&mut self) {
        self.out.push_str("none");
        self.taken_out = true;
    }

    fn is_image_set(&self) -> bool {
        self.reader.said.to_ascii_lowercase().ends_with("image-set")
    }

    fn open(&mut self, closing: u8) {
        self.open.push(closing);
        self.square += usize::from(closing == b']');
        self.round += usize::from(closing == b')');
    }

    /// Keep count of the blocks. A closing bracket that fits none is an ordinary character.
    fn brackets(&mut self, piece: Piece) {
        match piece {
            Piece::Function | Piece::Mark(b'(') => self.open(b')'),
            Piece::Mark(b'[') => self.open(b']'),
            Piece::Mark(b'{') => self.open(b'}'),
            Piece::Mark(b) if self.open.last() == Some(&b) => {
                self.open.pop();
                self.square -= usize::from(b == b']');
                self.round -= usize::from(b == b')');
            }
            _ => {}
        }
    }

    /// Leave out the rest of the `(...)` that was just opened.
    fn skip(&mut self) {
        let around = self.open.len() - 1;
        while self.open.len() > around {
            let Some(piece) = self.reader.read() else { return };
            self.brackets(piece);
        }
    }

    /// Follow the declarations `position: ...` and `content: ...`.
    fn watch(&mut self, piece: Piece) {
        if self.at_statement() {
            match piece {
                Piece::Mark(b';') => {
                    (self.namespace, self.importing) = (false, false);
                    return self.end_declaration();
                }
                Piece::Mark(b'}') if !self.open.is_empty() => {
                    (self.namespace, self.importing) = (false, false);
                    return self.end_declaration();
                }
                // It was a selector: `content:hover {`.
                Piece::Mark(b'{') => {
                    (self.namespace, self.importing) = (false, false);
                    self.watched = None;
                    return;
                }
                _ => {}
            }
        }
        match (self.watched, piece) {
            (_, Piece::White | Piece::Comment) => {}
            (Some((what, from, false)), Piece::Mark(b':')) => {
                self.watched = Some((what, from, true));
                self.other_position = None;
                self.printed.clear();
            }
            (Some((Watched::Content, _, true)), Piece::Text) => self.printed.push_str(&self.reader.said),
            (Some((Watched::Position, _, true)), _) => self.check_position(piece),
            (Some((Watched::Content, _, true)), _) => {}
            _ => {
                let what = match piece {
                    Piece::Name if self.reader.says("position") => Some(Watched::Position),
                    Piece::Name if self.reader.says("content") => Some(Watched::Content),
                    _ => None,
                };
                self.watched = what.filter(|_| self.at_statement()).map(|what| (what, self.out.len(), false));
            }
        }
    }

    /// Only values of `position` that keep the element in the mail stay. One that lifts it out,
    /// or comes from elsewhere (`var(--x)`), becomes `relative`. Any other word (`center`) means
    /// nothing to a browser and has to stay without meaning: `relative` would move the element.
    fn check_position(&mut self, piece: Piece) {
        const KNOWN: [&str; 9] =
            ["static", "relative", "absolute", "inherit", "initial", "unset", "revert", "revert-layer", "important"];
        let says_one_of = |words: &[&str]| piece == Piece::Name && words.iter().any(|word| self.reader.says(word));
        if piece == Piece::Function || says_one_of(&["fixed", "sticky", "-webkit-sticky"]) {
            self.other_position = Some("position: relative");
        } else if piece != Piece::Mark(b'!') && !says_one_of(&KNOWN) {
            self.other_position.get_or_insert("position:none");
        }
    }

    fn end_declaration(&mut self) {
        let instead = match self.watched.take() {
            Some((Watched::Position, from, true)) => self.other_position.map(|text| (from, text)),
            Some((Watched::Content, from, true)) if names_a_site(&self.printed) => Some((from, "content:none")),
            _ => None,
        };
        let Some(instead) = instead else { return };
        self.out.truncate(instead.0);
        self.out.push_str(instead.1);
    }
}

/// Text printed by a style sheet (`content: "www.bank.be"`) is in no text node, so the check
/// that a link's text and its address name the same site would never see it. This is a help
/// and no wall: a mail can always show an address as a picture.
fn names_a_site(printed: &str) -> bool {
    !crate::safelink::shown_sites(printed).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quote_in_an_address_without_quotes_does_not_start_a_string() {
        // To the browser `url(#a'` ends at the first `)`. Read as a string start, the `'` hid
        // the escaped `u\72l(` after it.
        let css = clean_style("a{background:url(#a');background:u\\72l(http://evil.example/x)}");
        assert!(!css.contains("evil.example"), "{css}");
        let css = clean_style("a{background:url(#a\"/*);background:U\\52 L( http://evil.example/x )}");
        assert!(!css.contains("evil.example"), "{css}");
        // A comment inside such an address is not a comment either.
        let css = clean_style("a{background:url(#a/*);background:url(http://evil.example/x);x:url(*/#b)}");
        assert!(!css.contains("evil.example"), "{css}");
    }

    #[test]
    fn a_longer_name_that_ends_in_url_is_read_as_the_browser_reads_it() {
        // `xurl(`, `#url(` and `\28 url(` are not addresses: the quote in them does start a string,
        // and the string ends before the real, escaped `url(`.
        for start in ["xurl(", "#url(", "@url(", "\\28 url(", "-url("] {
            let css = clean_style(&format!("a{{b:{start}' ) ' );background:u\\72l(http://evil.example/x)}}"));
            assert!(!css.contains("evil.example"), "{start}: {css}");
        }
    }

    #[test]
    fn safe_addresses_are_kept_and_the_rest_of_the_sheet_is_still_cleaned() {
        let css = clean_style("a{fill:url(#grad);background:url( 'data:image/png;base64,AAAA' )}b{top:0}");
        assert_eq!(css, "a{fill:url(#grad);background:url( 'data:image/png;base64,AAAA' )}b{top:0}");
        let css = clean_style("a{fill:url(#a<b);background:url(https://evil.example/x)}");
        assert_eq!(css, "a{fill:url(\"#a\\3c b\");background:none}");
        // Never closed: the browser reads the rest of the sheet as part of the address.
        assert_eq!(clean_style("a{fill:url(#grad;color:red}"), "a{fill:url(\"#grad;color:red}\")");
    }

    #[test]
    fn many_addresses_do_not_make_the_cleaning_slow() {
        let started = std::time::Instant::now();
        let css = clean_style(&"url(#".repeat(200_000));
        assert_eq!(css, "none");
        let css = clean_style(&format!("{})", "a:url(#x);".repeat(200_000)));
        assert!(css.starts_with("a:url(#x);a:url(#x);"));
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
    }

    #[test]
    fn a_style_sheet_cannot_print_a_web_address_on_the_page() {
        let css = clean_style(".x::before{content:\"www.bank.be\"} .y{color:red}");
        assert_eq!(css, ".x::before{content:none} .y{color:red}");
        // In pieces, with an escape, and after a picture.
        let css = clean_style(".x::before{ CONTENT : url(#a) 'www.ba' \"nk\\2e be\" ; top:0}");
        assert_eq!(css, ".x::before{ content:none; top:0}");
        // Ordinary printed text stays, and so do other properties with `content` in their name.
        let plain =
            ".a::after{content:\" (\" attr(href) \")\"} .b{content:\"•\";align-content:center;content-visibility:auto}";
        assert_eq!(clean_style(plain), plain);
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
            let clean = clean_style(css);
            assert!(!clean.contains("bank"), "{css}: {clean}");
        }
        // A string that is not shown stays, and so does one that names no site.
        let plain = "@namespace \"http://www.w3.org/1999/xhtml\"; a[href='https://www.bank.be/x']{color:red} \
                     p{font-family:\"Segoe UI\";quotes:'\\201c ' '\\201d '} .sm\\:w{top:0}";
        let written = plain.replace("'\\201c '", "\"“\"").replace("'\\201d '", "\"”\"").replace("\\:", "\\3a ");
        assert_eq!(clean_style(plain), written);
    }

    #[test]
    fn an_escape_does_not_grow_a_digit() {
        // What stays as written must still end where it did, or the browser reads another character.
        for css in
            ["a{background:\\7\\35 rl(http://evil.example/x)}", "a{background:\\0\\37 5 rl(http://evil.example/x)}"]
        {
            let clean = clean_style(css);
            let read = clean.replace(' ', "");
            assert!(!clean.contains("\\75") && !clean.contains("\\075"), "{css}: {clean} {read}");
        }
        assert_eq!(clean_style("a\\22\\35 b{top:0}"), "a\\22 5b{top:0}");
    }

    #[test]
    fn a_word_that_is_said_a_hundred_thousand_times_is_read_once() {
        let started = std::time::Instant::now();
        for word in ["content:", "content:(", "content:'", "content:\"a.b\" ", "[content:"] {
            clean_style(&word.repeat(100_000));
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
    }

    #[test]
    fn a_sheet_that_can_be_read_in_two_ways_is_read_as_the_browser_does() {
        // Each of these hid the end from the check: the browser reads it, this did not.
        // (Second review round, 22 December 2026; each was tried in Chromium.)
        let hidden = [
            // A `url(` inside a string.
            "a{x:'url(#';END}",
            "a{x:'url(#';END;y:')'}",
            // The line break after an escape belongs to the escape, and `\\` joins two lines.
            "a{x:'\\41\n';END;y:'z'}",
            "a{x:'\\\r\n';END;y:'z'}",
            // A comment that is none, and one that only looks like one.
            "a{x:/\\*;END;y:*/}",
            "a{x:\\/*;END;y:*/}",
            // A `\\` at the end of a line is no escape.
            "a{x:\\\u{c}url(#a');END;y:'z'}",
            // The `<!--` of old mail is no part of the name after it.
            "x:<!--url(#');END;y:')'",
            "a{x:-->url(#');END;y:')'}",
            // An address that is no address after a unit, and one that is after a point.
            "a{x:5url(')');END}",
            "a{x:5.url(#');END;y:')'}",
            // `content:` that ends where a quote in an address or an escape seems to go on.
            "a{content:url(#a')}b{END}",
            "a{content:\\'}b{END}",
            "a{--y:'content:(';}b{END}",
        ];
        let ends = [
            "background:url(http://evil.example/x)",
            "background:u\\72l(http://evil.example/x)",
            "position:fixed",
            "p\\6fsition:fixed",
            "position:/**/FIXED",
            "position:var(--x);--x:fixed",
            "content:'www.evil.example'",
            "content:'www\\2e\nevil.example'",
            "content:'www.evil.\\\nexample'",
            "content:'www.evil.ex' 'ample'",
        ];
        for css in hidden.iter().flat_map(|css| ends.map(|end| css.replace("END", end))) {
            let clean = clean_style(&css);
            assert!(!clean.contains("evil"), "{css}\n{clean}");
            for fixed in ["position:fixed", "FIXED", "var("] {
                assert!(!clean.contains(fixed), "{css}\n{clean}");
            }
            assert_eq!(clean_style(&clean), clean, "clean the second time too");
        }
    }

    #[test]
    fn what_a_style_sheet_says_stays_the_same() {
        for (css, clean) in [
            // Old mail: the sheet stands in an HTML comment.
            ("<!-- p{top:0} -->", "  p{top:0}  "),
            ("p{max-width:9px\\9}", "p{max-width:9px\\9 }"),
            ("p{width:5\\65 3}", "p{width:5\\65 3}"),
            (".\\31 a,.\\-1,#\\31 {top:0}", ".\\31 a,.\\2d 1,#\\31 {top:0}"),
            ("#1\\32 3{color:#\\31 23}", "#123{color:#\\31 23}"),
            ("p{position : absolute!important;color:#FFF}", "p{position : absolute!important;color:#FFF}"),
            ("p{position:sticky}position:hover{top:-.5em}", "p{position: relative}position:hover{top:-.5em}"),
            // A mistake in a mail does nothing in a browser, and must keep doing nothing.
            ("p{position:center;top:9px}", "p{position:none;top:9px}"),
            ("p{position:absolute;position:relative\\9}", "p{position:absolute;position:none}"),
            ("@import 'x' screen;p{top:0}", "@blocked \"\" screen;p{top:0}"),
            ("a{@import 'x'}p{top:0}", "a{@blocked \"\"}p{top:0}"),
            ("a{@import 'x'}p{font:'x'}", "a{@blocked \"\"}p{font:'x'}"),
            ("p/* x */.a /* y */{top:0}", "p/**/.a /**/{top:0}"),
            ("@media (width<=9px){p{top:0}}", "@media (width<=9px){p{top:0}}"),
            ("a</style>{top:0}", "a< /style>{top:0}"),
            ("@media (width<9px){p{top:0}}", "@media (width< 9px){p{top:0}}"),
            ("p{background:image-set('http://x/a' 1x,(b)) red}", "p{background:none red}"),
            ("p{background:url('http://x/a' b) red}", "p{background:none red}"),
            ("p{x:url(//x)url(#a'b)url(#a)5}", "p{x:none none url(#a)5}"),
            ("p{font:\"a\nb\";top:0}", "p{font:\"\"\nb\";top:0}\""),
            ("p{top:calc(1px + (2px", "p{top:calc(1px + (2px"),
            // An escaped `*` or `<` starts nothing: what follows is a string.
            ("a{x:/\\*'*/;top:0;y:'z}", "a{x:/\\2a '*/;top:0;y:'z}"),
            ("a{x:\\<url(#a');top:0;y:'z}", "a{x:\\3c url(#a');top:0;y:'z}"),
            ("a’b{top:0}", "a\\2019 b{top:0}"),
            ("", ""),
        ] {
            assert_eq!(clean_style(css), clean, "{css}");
        }
        let mut names = HashSet::new();
        add_attributes_named("a{content:ATTR(data-é string,'x') attr( Data-B ) attr(ns|c d) attr(a.b)}", &mut names);
        let mut names: Vec<String> = names.into_iter().collect();
        names.sort_unstable();
        assert_eq!(names, ["a", "c", "data-b", "data-é", "ns"]);
    }

    #[test]
    fn what_is_written_reads_the_same_the_second_time() {
        // Random sheets, the same ones on every run. When the second reading finds something
        // else, the first one was not what the browser gets to see.
        let pieces: Vec<&str> =
            "a{ } ; : x: ' \" ( ) [ ] url( u\\72l( URL( #a \\ \n \\\n /* */ / * \\* \\' \\( \\< < <!-- --> \
             \\-- - 5 . e3 % + @ # \\41 \\2e\n position:fixed p\\6fsition position fixed content: 'www.evil.example' \
             www.evil. example var(--x) --x: image-set( @import @media !important , background: \\0 ’ é \u{c}"
                .split(' ')
                .chain([" ", "\\41 ", "url(http://evil.example/x)"])
                .collect();
        let mut seed = 0x2545_f491u32;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % n
        };
        for _ in 0..50_000 {
            let css: String = (0..3 + next(14)).map(|_| pieces[next(pieces.len())]).collect();
            let clean = clean_style(&css);
            assert_eq!(clean_style(&clean), clean, "{css:?}");
        }
    }
}
