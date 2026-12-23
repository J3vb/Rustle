//! Reading XML with limits, so no Word or Excel attachment and no calendar server can make
//! Rustle run out of memory. The XML reader copies every namespace prefix in use into each
//! element that declares one of its own, and compares each attribute of an element with all
//! the others: a few megabytes of XML can ask it for gigabytes, which the limit on nodes does
//! not stop. So the XML is looked over first, and refused when reading it would cost too much.

use roxmltree::{Document, ParsingOptions};

/// Namespace prefixes the reader may copy for one document: the prefixes in use, added up
/// over every element that declares one. A Word file with a thousand pictures asks for about
/// 70,000, a calendar listing with ten thousand events for about 100,000.
const MAX_PREFIX_COPIES: u64 = 4_000_000;
/// Attributes on one element, namespace declarations included. Office files stay under 50.
const MAX_ATTRIBUTES: usize = 256;

/// Why XML was not read.
#[derive(Debug)]
pub enum XmlError {
    /// Reading it would take too much memory or time.
    TooCostly,
    /// The reader refused it: damaged, or over the limit on nodes.
    Unreadable(roxmltree::Error),
}

impl std::fmt::Display for XmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooCostly => f.write_str("too many namespaces or attributes to read safely"),
            // The reader's own text quotes names from the XML, which can be words of a
            // calendar or an address book. Where it broke says enough.
            Self::Unreadable(roxmltree::Error::NodesLimitReached) => {
                f.write_str("more XML nodes than can be read safely")
            }
            Self::Unreadable(e) => {
                let at = e.pos();
                write!(f, "damaged XML at line {}, column {}", at.row, at.col)
            }
        }
    }
}

/// Reads XML that someone else wrote. Never a DTD, so no entity tricks either.
pub fn read(text: &str, nodes_limit: u32) -> Result<Document<'_>, XmlError> {
    if !affordable(text.as_bytes()) {
        tracing::warn!(bytes = text.len(), "XML asks for too many namespace copies or attributes: not read");
        return Err(XmlError::TooCostly);
    }
    let options = ParsingOptions { nodes_limit, ..ParsingOptions::default() };
    Document::parse_with_options(text, options).map_err(XmlError::Unreadable)
}

/// One start tag, as far as the cost of reading it goes.
struct StartTag {
    /// Just past its `>`.
    end: usize,
    attributes: usize,
    /// How many of those attributes declare a namespace (`xmlns`, `xmlns:p`).
    declared: u32,
    /// `<a/>`: nothing goes inside.
    empty: bool,
}

/// Looks over the tags the way the reader will, and adds up what they cost it. Where the two
/// could differ the XML is not well formed, and there the reader stops with an error.
fn affordable(xml: &[u8]) -> bool {
    // Prefixes in use inside each open element.
    let mut open: Vec<u32> = Vec::new();
    let mut copies: u64 = 0;
    let mut at = 0;
    while let Some(found) = xml[at..].iter().position(|&b| b == b'<') {
        let tag = at + found;
        let rest = &xml[tag..];
        if rest.starts_with(b"<!--") {
            at = after(xml, tag + 4, b"-->");
        } else if rest.starts_with(b"<![CDATA[") {
            at = after(xml, tag + 9, b"]]>");
        } else if rest.starts_with(b"<?") {
            at = after(xml, tag + 2, b"?>");
        } else if rest.starts_with(b"</") {
            open.pop();
            at = after(xml, tag + 2, b">");
        } else if rest.starts_with(b"<!") {
            // A DTD: the reader refuses the document right here.
            return true;
        } else {
            let Some(start) = start_tag(xml, tag + 1) else { return true };
            if start.attributes > MAX_ATTRIBUTES {
                return false;
            }
            let inherited = open.last().copied().unwrap_or(0);
            if start.declared > 0 {
                copies += u64::from(inherited);
                if copies > MAX_PREFIX_COPIES {
                    return false;
                }
            }
            if !start.empty {
                open.push(inherited.saturating_add(start.declared));
            }
            at = start.end;
        }
    }
    true
}

/// The place just past the next `end`, or the end of the text.
fn after(xml: &[u8], from: usize, end: &[u8]) -> usize {
    let from = from.min(xml.len());
    xml[from..].windows(end.len()).position(|w| w == end).map_or(xml.len(), |found| from + found + end.len())
}

/// Reads a start tag from just after its `<`. `None` when it never ends.
fn start_tag(xml: &[u8], from: usize) -> Option<StartTag> {
    let mut tag = StartTag { end: from, attributes: 0, declared: 0, empty: false };
    let mut quote: Option<u8> = None;
    // The word being read outside quotes: an attribute's name once a `=` follows.
    let mut word: Option<(usize, usize)> = None;
    let mut last = 0u8;
    for (i, &b) in xml.iter().enumerate().skip(from) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
                word = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'>' => {
                tag.end = i + 1;
                tag.empty = last == b'/';
                return Some(tag);
            }
            b'=' => {
                tag.attributes += 1;
                let name = word.map_or(&xml[..0], |(start, end)| &xml[start..end]);
                if name == b"xmlns" || name.starts_with(b"xmlns:") {
                    tag.declared += 1;
                }
                word = None;
            }
            _ if b.is_ascii_whitespace() => {}
            _ => {
                word = match word {
                    Some((start, end)) if end == i => Some((start, i + 1)),
                    _ => Some((i, i + 1)),
                };
            }
        }
        if !b.is_ascii_whitespace() {
            last = b;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 20 elements inside each other that declare 200 prefixes each: 4000 prefixes in use.
    fn many_prefixes() -> (String, String) {
        let level = |l: usize| (0..200).map(|i| format!(" xmlns:p{l}x{i}=\"u\"")).collect::<String>();
        ((0..20).map(|l| format!("<l{}>", level(l))).collect(), "</l>".repeat(20))
    }

    /// Review finding A7: thousands of prefixes in use and many children that each declare
    /// one more made the reader copy all prefixes into every child (gigabytes).
    #[test]
    fn xml_that_asks_for_too_many_namespace_copies_is_refused_unread() {
        let (open, close) = many_prefixes();
        let children = "<a xmlns:b=\"c\"/>".repeat(2000);
        let hostile = format!("<r>{open}{children}{close}</r>");
        assert!(matches!(read(&hostile, 1_000_000), Err(XmlError::TooCostly)), "4000 x 2000 copies");
        // The same children under a root with a normal number of prefixes are read.
        let prefixes: String = (0..40).map(|i| format!(" xmlns:p{i}=\"u\"")).collect();
        let fine = format!("<r{prefixes}>{children}</r>");
        assert_eq!(read(&fine, 1_000_000).unwrap().root_element().children().count(), 2000);
    }

    #[test]
    fn an_element_with_far_too_many_attributes_is_refused_unread() {
        let attributes: String = (0..300).map(|i| format!(" a{i}=\"\"")).collect();
        assert!(matches!(read(&format!("<r{attributes}/>"), 1000), Err(XmlError::TooCostly)));
        let attributes: String = (0..200).map(|i| format!(" a{i}=\"\"")).collect();
        assert!(read(&format!("<r{attributes}/>"), 1000).is_ok());
    }

    /// Tags inside comments, text blocks and quoted values are not tags, and a closed
    /// element gives its prefixes back.
    #[test]
    fn the_cost_is_counted_the_way_the_reader_reads() {
        let tag = |xml: &str| start_tag(xml.as_bytes(), 1).map(|t| (t.attributes, t.declared, t.empty, t.end));
        let odd = "<a xmlns = 'u' xmlns:b=\"x>y\" c='xmlns:d=1'/>z";
        assert_eq!(tag(odd), Some((3, 2, true, odd.len() - 1)));
        assert_eq!(tag("<a b='1'"), None, "never closed");

        let (open, close) = many_prefixes();
        let child = "<a xmlns:b=\"c\"/>".repeat(2000);
        assert!(!affordable(format!("<r>{open}{child}{close}</r>").as_bytes()));
        // The children are text here, not elements.
        assert!(affordable(format!("<r>{open}<!--{child}--><![CDATA[{child}]]>{close}</r>").as_bytes()));
        // The elements with the many prefixes are closed before the children come.
        assert!(affordable(format!("<r>{open}{close}{child}</r>").as_bytes()));
        let empty: String = (0..200).map(|i| format!(" xmlns:p{i}=\"u\"")).collect();
        assert!(affordable(format!("<r><e{empty}/>{child}</r>").as_bytes()));
        // A calendar server that repeats its namespace on every element is fine.
        let row = "<response xmlns=\"DAV:\"><href xmlns=\"DAV:\">/a</href></response>".repeat(20_000);
        assert!(affordable(format!("<multistatus xmlns=\"DAV:\">{row}</multistatus>").as_bytes()));
    }
}
