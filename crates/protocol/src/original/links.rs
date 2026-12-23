//! The links of a cleaned page and the texts the page shows for each, for the check that a
//! link's text and its address name the same site ([`crate::safelink`]).
//!
//! The page is walked once and every text is read, however much there is and however deep
//! it sits: a check that stops at a limit can be blinded by filling the link up to that
//! limit. A link with more text than fits is not cut off. Its text is made shorter by
//! keeping only the sites it names, which is all the check looks at.

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;

use markup5ever_rcdom::{Handle, NodeData, RcDom};

use crate::safelink;

/// A link's text may grow to this before it is made shorter.
const MAX_TEXT_BYTES: usize = 64 * 1024;
/// Sites kept when a text is made shorter. Two that differ already make a warning.
const MAX_KEPT_SITES: usize = 16;
/// Of a site's name this much is kept, from its end. No real name is longer.
const MAX_SITE_NAME: usize = 253;
/// The texts of all links of a mail together may take this. After that a link gets only the
/// first two sites its text names. A long newsletter shows a few hundred kilobytes.
const MAX_ALL_TEXTS: usize = 8 * 1024 * 1024;
/// What is left of a site's name then. Its end says whose site it is.
const SHORT_SITE_NAME: usize = 64;
/// A text in a link in a link is read once more for each link around it. After this much of
/// that, a link inside a link shares the text of the one around it.
const MAX_READ_AGAIN: usize = 16 * 1024 * 1024;
/// The end of a text that has no white space yet: the next piece may finish its last word.
const MAX_WORD_END: usize = 512;
/// Stands in a link's text where a new line or a cell starts or ends. The page shows the
/// pieces apart, unless its styles put them side by side: so the text is read both ways.
const GAP: char = '\u{1F}';
/// What the texts of the links of one mail may still take. A mail can have many parts.
pub(super) struct Room {
    texts: usize,
    read_again: usize,
}

impl Default for Room {
    fn default() -> Self {
        Self { texts: MAX_ALL_TEXTS, read_again: MAX_READ_AGAIN }
    }
}

/// Links inside links that each get their own text. One more level deep, a link shares
/// the text of the link around it: more text than its own, never less.
const MAX_OPEN_LINKS: usize = 32;

/// Normalized form of a link URL so `"HTTPS://Bank.be"` and `"https://bank.be/"` match.
pub fn normalized_link_key(url: &str) -> Option<String> {
    url::Url::parse(url.trim()).ok().map(|u| u.to_string())
}

/// The texts the page shows for links to `url`, for the safe-links check. The address is
/// compared the way a browser reads it, so "HTTPS://Bank.be" in the page matches the
/// "https://bank.be/" that a click hands over.
pub fn link_texts(page: &str, url: &str) -> Vec<String> {
    let Some(wanted) = normalized_link_key(url) else { return Vec::new() };
    extract_links_from_dom(&crate::bounded::dom(page), &mut Room::default()).remove(&wanted).unwrap_or_default()
}

/// The text gathered for one link so far.
#[derive(Default)]
struct Shown(String);

impl Shown {
    fn add(&mut self, text: &str) {
        self.0.push_str(text);
        if self.0.len() > MAX_TEXT_BYTES {
            self.shorten();
        }
    }

    /// Text that stands on its own (a picture's alt text, a button's label).
    fn add_apart(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        if !self.0.is_empty() && !self.0.ends_with(char::is_whitespace) {
            self.0.push(' ');
        }
        self.add(text);
        self.0.push(' ');
    }

    /// The next piece starts on a new line or in a new cell.
    fn gap(&mut self) {
        if !self.0.is_empty() && !self.0.ends_with(|c: char| c == GAP || c.is_whitespace()) {
            self.0.push(GAP);
        }
    }

    /// Sites that only show when the pieces on both sides of a gap are one word. Only the
    /// words with a gap in them are read again: a long text is read for every link around it.
    fn joined_sites(&self) -> Vec<String> {
        let words = self.0.split_whitespace().filter(|word| word.contains(GAP)).collect::<Vec<_>>().join(" ");
        if words.is_empty() {
            return Vec::new();
        }
        let apart: HashSet<String> = safelink::shown_sites(&words.replace(GAP, " ")).into_iter().collect();
        let joined = safelink::shown_sites(&words.replace(GAP, ""));
        joined.into_iter().filter(|site| !apart.contains(site)).collect()
    }

    /// The texts to keep: the pieces apart, and also in one when that names another site
    /// (a sheet can show two boxes as one word). Spaces are made single.
    fn readings(&self) -> Vec<String> {
        let tidy = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let apart = tidy(self.0.replace(GAP, " "));
        if self.joined_sites().is_empty() { vec![apart] } else { vec![apart, tidy(self.0.replace(GAP, ""))] }
    }

    /// Keeps the sites the text names, and the word it ends in when that is not finished.
    fn shorten(&mut self) {
        let mut short = self.sites(MAX_KEPT_SITES, MAX_SITE_NAME);
        let last_word = self.0.rsplit(char::is_whitespace).next().unwrap_or_default();
        let last_word: String = last_word.chars().filter(|c| !safelink::is_invisible(*c)).collect();
        let mut from = last_word.len().saturating_sub(MAX_WORD_END);
        while !last_word.is_char_boundary(from) {
            from += 1;
        }
        short.push_str(&last_word[from..]);
        self.0 = short;
    }

    /// The first `most` different sites the text names, `longest` bytes of each.
    fn sites(&self, most: usize, longest: usize) -> String {
        let apart = safelink::shown_sites(&self.0.replace(GAP, " "));
        let sites = safelink::distinct_sites(apart.into_iter().chain(self.joined_sites()));
        let end_of = |site: &str| {
            let mut from = site.len().saturating_sub(longest);
            while !site.is_char_boundary(from) {
                from += 1;
            }
            // The cut can fall in front of a `-` or in an `xn--`: with an `a` first it is a name.
            if from == 0 { site.to_string() } else { format!("a{}", &site[from..]) }
        };
        // With `https://` in front a site is read as a site again, whatever its ending.
        sites.iter().take(most).map(|site| format!("https://{} ", end_of(site))).collect()
    }
}

/// A link that is being read: its text goes to every address in `keys`.
struct Open {
    keys: Vec<String>,
    shown: Shown,
}

enum Step {
    Enter(Handle),
    /// The innermost open link ends here.
    Leave,
    /// An element that starts a new line or cell ends here.
    Gap,
}

/// Whether the element stands apart from the text before and after it.
fn stands_apart(tag: &str, attrs: &[html5ever::Attribute]) -> bool {
    const APART: [&str; 38] = [
        "address",
        "article",
        "aside",
        "blockquote",
        "br",
        "caption",
        "center",
        "dd",
        "div",
        "dl",
        "dt",
        "figure",
        "figcaption",
        "footer",
        "form",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "hr",
        "li",
        "main",
        "nav",
        "ol",
        "p",
        "pre",
        "section",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "ul",
    ];
    APART.contains(&tag)
        || attrs.iter().any(|a| {
            &*a.name.local == "style" && {
                let style: String = a.value.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                let style = style.to_ascii_lowercase();
                ["display:block", "display:table", "display:flex", "display:grid", "display:list-item"]
                    .iter()
                    .any(|shown| style.contains(shown))
            }
        })
}

/// Every link of the page (`<a href>`, `<area href>`) by its normalized address, with the
/// texts the page shows for it: its own text, alt texts of pictures in it, labels of
/// buttons in it, and attributes that the mail's style sheet prints (`content: attr(..)`).
pub(super) fn extract_links_from_dom(dom: &RcDom, room: &mut Room) -> HashMap<String, Vec<String>> {
    let printed = printed_attributes(dom);
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    // Which address has which text already, as one number: the texts themselves are in `found`.
    let mut seen: HashSet<u64> = HashSet::new();
    let hasher = std::hash::RandomState::new();
    let mut open: Vec<Open> = Vec::new();
    let mut todo = vec![Step::Enter(dom.document.clone())];
    while let Some(step) = todo.pop() {
        let node = match step {
            Step::Enter(node) => node,
            Step::Leave => {
                let Some(done) = open.pop() else { continue };
                // A link inside a link: its text is part of the outer link too.
                if let Some(outer) = open.last_mut() {
                    room.read_again = room.read_again.saturating_sub(done.shown.0.len());
                    outer.shown.add(&done.shown.0);
                }
                let mut texts = done.shown.readings();
                let bytes: usize = texts.iter().map(String::len).sum();
                match room.texts.checked_sub(bytes.saturating_mul(done.keys.len())) {
                    Some(left) => room.texts = left,
                    None => {
                        let sites = done.shown.sites(2, SHORT_SITE_NAME).trim_end().replace(GAP, " ");
                        texts = vec![sites];
                    }
                }
                for key in done.keys {
                    for text in &texts {
                        let new = seen.insert(hasher.hash_one((&key, text)));
                        let list = found.entry(key.clone()).or_default();
                        // A link with no text (a picture button) is kept too: the scam check needs it.
                        if !text.is_empty() && new {
                            list.push(text.clone());
                        }
                    }
                }
                continue;
            }
            Step::Gap => {
                if let Some(link) = open.last_mut() {
                    link.shown.gap();
                }
                continue;
            }
        };
        match &node.data {
            NodeData::Text { contents } => {
                if let Some(link) = open.last_mut() {
                    link.shown.add(&contents.borrow());
                }
            }
            NodeData::Element { name, attrs, .. } => {
                let attrs = attrs.borrow();
                let tag = &*name.local;
                let apart = stands_apart(tag, &attrs);
                if apart && let Some(link) = open.last_mut() {
                    link.shown.gap();
                }
                if matches!(tag, "a" | "area")
                    && let Some(key) = link_key(&attrs)
                {
                    let full = open.len() >= MAX_OPEN_LINKS || room.read_again == 0;
                    match open.last_mut() {
                        Some(inner) if full => inner.keys.push(key),
                        _ => {
                            open.push(Open { keys: vec![key], shown: Shown::default() });
                            todo.push(Step::Leave);
                        }
                    }
                }
                if let Some(link) = open.last_mut() {
                    let labels: &[&str] = match tag {
                        "img" | "area" => &["alt"],
                        "input" | "button" => &["value", "alt", "placeholder"],
                        _ => &[],
                    };
                    for a in attrs.iter() {
                        let key = &*a.name.local;
                        if labels.contains(&key) || printed.contains(&key.to_ascii_lowercase()) {
                            link.shown.add_apart(&a.value);
                        }
                    }
                }
                if apart && !open.is_empty() {
                    todo.push(Step::Gap);
                }
                todo.extend(node.children.borrow().iter().rev().cloned().map(Step::Enter));
            }
            _ => todo.extend(node.children.borrow().iter().rev().cloned().map(Step::Enter)),
        }
    }
    found
}

/// The address of a link element, normalized. The plain `href` wins over `xlink:href`, as
/// in the browser.
fn link_key(attrs: &[html5ever::Attribute]) -> Option<String> {
    let href = attrs.iter().filter(|a| &*a.name.local == "href").min_by_key(|a| !a.name.ns.is_empty())?;
    normalized_link_key(href.value.trim())
}

/// The attributes whose value the mail's styles can print on the page
/// (`content: attr(data-x)`), in lower case. The page then shows text that is in no text
/// node, so these values count as text of the link they stand in.
fn printed_attributes(dom: &RcDom) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data {
            // A `style` attribute can hand the text to a sheet (`--x: attr(data-x)`).
            for style in attrs.borrow().iter().filter(|a| &*a.name.local == "style") {
                super::css::add_attributes_named(&style.value, &mut names);
            }
            if &*name.local == "style" {
                for child in node.children.borrow().iter() {
                    let NodeData::Text { contents } = &child.data else { continue };
                    super::css::add_attributes_named(&contents.borrow(), &mut names);
                }
            }
        }
        todo.extend(node.children.borrow().iter().cloned());
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(html: &str) -> HashMap<String, Vec<String>> {
        extract_links_from_dom(&crate::bounded::dom(html), &mut Room::default())
    }

    fn warns(html: &str, url: &str) -> bool {
        let texts = links(html).remove(url).unwrap_or_else(|| panic!("no link to {url}"));
        !safelink::check(url, &texts).is_fine()
    }

    #[test]
    fn text_behind_thousands_of_empty_tags_is_still_read() {
        let html = format!("<a href=\"https://evil.example/\">{}www.bank.be</a>", "<i></i>".repeat(20_001));
        assert_eq!(links(&html)["https://evil.example/"], ["www.bank.be"]);
        assert!(warns(&html, "https://evil.example/"));
    }

    #[test]
    fn a_site_on_its_own_line_of_a_link_is_still_seen() {
        for text in [
            "paypal.com<br>Log in",
            "<div>paypal.com</div><div>Log in</div>",
            "<p>paypal.com<p>Log in",
            "<table><tr><td>paypal.com</td><td>Log in</td></tr></table>",
            "Log in<div>paypal.com</div>now",
            "paypal.com<span style='DISPLAY : block'>Log in</span>",
        ] {
            let html = format!("<a href=\"https://evil.example\">{text}</a>");
            assert!(warns(&html, "https://evil.example/"), "{text}: {:?}", links(&html));
        }
        // A sheet can put such blocks side by side: the name read in one piece still counts.
        let glued = "<a href=\"https://evil.example/\"><div>paypal.</div><div>com</div></a>";
        assert!(warns(glued, "https://evil.example/"), "{:?}", links(glued));
        // The link's own site on a line of its own is fine, and a long text keeps the check.
        let own = "<a href=\"https://paypal.com/\">paypal.com<br>Log in</a>";
        assert!(!warns(own, "https://paypal.com/"), "{:?}", links(own));
        let long = format!("<a href=\"https://evil.example/\">{}paypal.com<br>Log in</a>", "word ".repeat(30_000));
        assert!(warns(&long, "https://evil.example/"));
    }

    #[test]
    fn a_site_named_behind_a_lot_of_text_still_counts() {
        let filler = "word ".repeat(30_000);
        let html = format!("<a href=\"https://evil.example/\">{filler}www.bank.be {filler}</a>");
        assert!(warns(&html, "https://evil.example/"));
        // The same with invisible characters as the filling, in one long word.
        let html = format!("<a href=\"https://evil.example/\">www.bank.be{}</a>", "\u{200B}".repeat(40_000));
        assert!(warns(&html, "https://evil.example/"));
        // A word that is cut where the text is made shorter is put together again.
        let filler = "x ".repeat(MAX_TEXT_BYTES / 2 - 2);
        let html = format!("<a href=\"https://evil.example/\">{filler}www.ba<b>nk.be</b></a>");
        let texts = &links(&html)["https://evil.example/"];
        assert!(texts[0].ends_with("www.bank.be"), "{}", &texts[0][texts[0].len().saturating_sub(40)..]);
    }

    #[test]
    fn a_very_long_site_name_is_cut_and_still_counts() {
        let filler = "word ".repeat(30_000);
        for cut in ["", "-", "n--", "xn--", "a-xn--", "."] {
            // The cut falls right before `cut`, for each length of what stands behind it.
            let end = format!("{}.bank.be", "a".repeat(MAX_SITE_NAME - ".bank.be".len() - cut.len()));
            let html =
                format!("<a href=\"https://evil.example/\">https://{}b{cut}{end} {filler}</a>", "a.".repeat(4_000));
            assert!(warns(&html, "https://evil.example/"), "cut before {cut:?}");
            let html = html.replace("evil.example", "www.bank.be");
            assert!(!warns(&html, "https://www.bank.be/"), "cut before {cut:?}: the same site");
        }
    }

    #[test]
    fn a_long_text_that_names_only_the_links_own_site_is_fine() {
        let filler = "word ".repeat(30_000);
        let html = format!("<a href=\"https://shop.example/\">{filler}www.shop.example {filler}</a>");
        assert!(!warns(&html, "https://shop.example/"));
    }

    #[test]
    fn a_link_in_a_link_gives_its_text_to_both() {
        let html = "<a href=\"https://outer.example/\">see <table><tr><td>\
                    <a href=\"https://inner.example/\">www.bank.be</a></td></tr></table> now</a>";
        let found = links(html);
        assert_eq!(found["https://inner.example/"], ["www.bank.be"]);
        assert_eq!(found["https://outer.example/"], ["see www.bank.be now"]);
    }

    #[test]
    fn links_nested_deeper_than_the_limit_get_the_text_around_them() {
        let mut html = String::new();
        for n in 0..40 {
            html.push_str(&format!("<a href=\"https://site{n}.example/\"><table><tr><td>"));
        }
        html.push_str("www.bank.be");
        let found = links(&html);
        for n in 0..40 {
            assert_eq!(found[&format!("https://site{n}.example/")], ["www.bank.be"], "link {n}");
        }
    }

    #[test]
    fn labels_and_printed_attributes_count_as_text() {
        let html = "<style>.y::before{content:attr( DATA-T )}</style>\
                    <a href=\"https://evil.example/a\"><span class=\"y\" data-t=\"www.bank.be\"></span></a>\
                    <a href=\"https://evil.example/b\"><input type=\"button\" value=\"www.bank.be\"></a>\
                    <a href=\"https://evil.example/c\" data-other=\"www.bank.be\">Open</a>";
        assert!(warns(html, "https://evil.example/a"));
        assert!(warns(html, "https://evil.example/b"));
        assert_eq!(links(html)["https://evil.example/c"], ["Open"], "an attribute no style prints is not text");
    }

    #[test]
    fn the_same_text_is_kept_once_per_link() {
        let html = "<a href=\"https://shop.example/\">Shop</a><a href=\"https://shop.example/\">Shop</a>\
                    <a href=\"https://shop.example/\"><img src=\"cid:x\" alt=\"Logo\"></a><a href=\"https://shop.example/\"></a>";
        assert_eq!(links(html)["https://shop.example/"], ["Shop", "Logo"]);
    }

    #[test]
    fn links_in_links_do_not_copy_a_text_without_end() {
        // Each group is one link with 6 KB of text and 180 links in it, which all show that text.
        // 3 MB of such a mail took 600 MB.
        let mut html = String::new();
        for n in 0..MAX_OPEN_LINKS - 1 {
            html.push_str(&format!("<a href=\"https://around{n}.example/\"><table><tr><td>"));
        }
        for group in 0..60 {
            html.push_str(&format!("<a href=\"https://a{group}.example/\"><table><tr><td>www.bank.be"));
            html.push_str(&" word".repeat(1_200));
            for n in 0..180 {
                html.push_str(&format!("<a href=\"https://a{group}.example/{n}\"><table><tr><td></table></a>"));
            }
            html.push_str("</table></a>");
        }
        let found = links(&html);
        let bytes: usize = found.values().flatten().map(String::len).sum();
        assert!(bytes < 2 * MAX_ALL_TEXTS, "{bytes} bytes of text for {} of mail", html.len());
        for url in
            ["https://around0.example/", "https://a0.example/7", "https://a59.example/", "https://a59.example/179"]
        {
            assert!(!safelink::check(url, &found[url]).is_fine(), "{url}");
        }
    }

    #[test]
    fn a_long_text_in_links_in_links_is_not_read_without_end() {
        let started = std::time::Instant::now();
        let around: String =
            (0..MAX_OPEN_LINKS).map(|n| format!("<a href=\"https://around{n}.example/\"><table><tr><td>")).collect();
        let group = format!("{around}www.bank.be{}{}", " word".repeat(12_000), "</table></a>".repeat(MAX_OPEN_LINKS));
        let found = links(&group.repeat(60));
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
        assert!(!safelink::check("https://around9.example/", &found["https://around9.example/"]).is_fine());
    }
}
