//! Bold, italic, underlined and linked parts of a text, as the screens hold them. Kotlin counts
//! UTF-16 units and the store counts bytes; the change between the two is made here.

use rustle_domain::DraftContent;
use rustle_protocol::rich::{Link, Mark, Marks, Spans, is_link_address};

/// A part of the text of a draft that does not look plain. Parts stand in order and do not overlap.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct StyledPart {
    /// In UTF-16 units, as Kotlin counts.
    pub start: u32,
    pub end: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    /// Where it leads to: a whole `https:`, `http:` or `mailto:` address.
    pub link: Option<String>,
}

/// Put the parts of `text`, which the body of `content` starts with, in `content`.
/// A part that does not fit the text is left out, and so is an address that may not be a link.
pub(crate) fn keep(text: &str, parts: &[StyledPart], content: &mut DraftContent) {
    let mut bytes = vec![None; text.encode_utf16().count() + 1];
    let mut unit = 0;
    for (at, c) in text.char_indices() {
        bytes[unit] = Some(at);
        unit += c.len_utf16();
    }
    bytes[unit] = Some(text.len());
    let byte = |unit: u32| bytes.get(unit as usize).copied().flatten();

    let mut spans = Spans::default();
    let mut links: Vec<(usize, usize, String)> = Vec::new();
    let mut last = 0;
    for part in parts {
        let (Some(start), Some(end)) = (byte(part.start), byte(part.end)) else { continue };
        if start < last || start >= end {
            continue;
        }
        last = end;
        for (mark, on) in [(Mark::Bold, part.bold), (Mark::Italic, part.italic), (Mark::Underline, part.underline)] {
            if on {
                spans.set(start..end, mark, true);
            }
        }
        let Some(address) = part.link.as_ref().filter(|a| is_link_address(a)) else { continue };
        match links.last_mut() {
            // One link of which only some words are bold.
            Some((_, until, same)) if *until == start && same == address => *until = end,
            _ => links.push((start, end, address.clone())),
        }
    }
    content.marks = spans.to_saved();
    content.links = links;
}

/// The parts of `old` where they stand in `new`, which differs from it in one stretch.
/// A part that reaches into the stretch is cut short there.
pub(crate) fn moved(parts: &[StyledPart], old: &str, new: &str) -> Vec<StyledPart> {
    let (old, new): (Vec<u16>, Vec<u16>) = (old.encode_utf16().collect(), new.encode_utf16().collect());
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - head;
    let tail = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
    let after = old.len() - tail;
    let shift = |at: usize| at - after + (new.len() - tail);
    let move_one = |part: &StyledPart| {
        let (mut start, mut end) = (part.start as usize, part.end as usize);
        if start >= after {
            (start, end) = (shift(start), shift(end));
        } else {
            end = end.min(head);
        }
        (start < end).then(|| StyledPart { start: start as u32, end: end as u32, ..part.clone() })
    };
    parts.iter().filter_map(move_one).collect()
}

/// The links of a stored body, without those that do not fit it.
pub(crate) fn links(content: &DraftContent) -> Vec<Link> {
    let body = &content.body;
    let mut at = 0;
    let mut out = Vec::new();
    for (start, end, address) in &content.links {
        let fits = *start >= at && start < end && body.is_char_boundary(*start) && body.is_char_boundary(*end);
        if fits && is_link_address(address) {
            out.push((*start..*end, address.clone()));
            at = *end;
        }
    }
    out
}

/// What the screens show of the stored parts, for the first `len` bytes of the body.
pub(crate) fn parts(content: &DraftContent, len: usize) -> Vec<StyledPart> {
    let body = &content.body;
    let spans = Spans::from_saved(&content.marks, body);
    let links = links(content);
    let mut cuts: Vec<usize> = content.marks.iter().flat_map(|(a, b, _)| [*a, *b]).collect();
    cuts.extend(links.iter().flat_map(|(r, _)| [r.start, r.end]));
    cuts.push(len);
    cuts.retain(|at| *at <= len && body.is_char_boundary(*at));
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = Vec::new();
    let (mut unit, mut at) = (0, 0);
    let mut units_to = |to: usize| {
        unit += body[at..to].encode_utf16().count() as u32;
        at = to;
        unit
    };
    for pair in cuts.windows(2) {
        let Marks { bold, italic, underline } = spans.at(pair[0]);
        let link = links.iter().find(|(r, _)| r.contains(&pair[0])).map(|(_, a)| a.clone());
        let (start, end) = (units_to(pair[0]), units_to(pair[1]));
        if bold || italic || underline || link.is_some() {
            out.push(StyledPart { start, end, bold, italic, underline, link });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(start: u32, end: u32, bold: bool, link: Option<&str>) -> StyledPart {
        StyledPart { start, end, bold, italic: false, underline: false, link: link.map(Into::into) }
    }

    fn stored(text: &str, parts: &[StyledPart]) -> DraftContent {
        let mut content = DraftContent { body: format!("{text}\n\nquote"), ..Default::default() };
        keep(text, parts, &mut content);
        content
    }

    #[test]
    fn parts_come_back_as_they_were_also_behind_emoji() {
        let text = "Hé 😀 the route, now";
        let web = Some("https://example.org/r");
        let given = [part(0, 2, true, None), part(6, 9, false, web), part(9, 15, true, web)];
        let content = stored(text, &given);
        let (start, end, address) = &content.links[0];
        assert_eq!((&text[*start..*end], address.as_str()), ("the route", "https://example.org/r"));
        assert_eq!(content.links.len(), 1, "one link, half of it bold");
        assert_eq!(parts(&content, text.len()), given);
    }

    #[test]
    fn parts_that_do_not_fit_and_unsafe_addresses_are_left_out() {
        let given = [
            part(1, 2, true, None), // half of the emoji
            part(2, 3, true, Some("javascript:alert(1)")),
            part(2, 4, true, None), // over the one before it
            part(3, 99, true, None),
        ];
        let content = stored("😀abc", &given);
        assert_eq!(content.marks, vec![(4, 5, 1)]);
        assert!(content.links.is_empty());
        let odd = DraftContent { links: vec![(0, 99, "https://example.org".into())], ..content };
        assert!(links(&odd).is_empty());
    }
}
