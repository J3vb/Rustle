//! One HTML part of a mail as lines for the reading pane: paragraphs with bold, italic,
//! links and pictures. The page is read within limits, cleared of what its styles hide, and
//! only then handed to the text converter. When the converter cannot be used, the plain text
//! of the page is shown instead: a mail never ends the program.

use std::panic::AssertUnwindSafe;

use html2text::config::ImageRenderMode;
use html2text::render::{RichAnnotation, TaggedLine};
use markup5ever_rcdom::RcDom;
use rustle_domain::{BodyImage, BodyLine, Span};

use super::text::{MAX_LINES, clean, plain_lines, push_span, strip_prefixes};
use super::{is_shown_image, is_web_link};

mod prepare;

/// Wide enough that html2text never wraps: the reading pane wraps to its own width.
const NO_WRAP: usize = 4000;
/// Stands in for a picture without alt text, so it still reaches us.
const NO_ALT: &str = "\u{FFFC}";
/// A page with more elements and pieces of text than this is shown as plain text: the
/// converter needs far more time and memory per element than reading the text does.
const MAX_CONVERTED: usize = 150_000;

type Lines = Vec<TaggedLine<Vec<RichAnnotation>>>;

pub(super) fn html_lines(html: &str) -> (Vec<BodyLine>, bool) {
    let dom = crate::bounded::dom(html);
    let images = crate::original::image_info(&dom);
    // "1 | Soup | €4.50" in three table cells reads as one line, not three.
    if html.as_bytes().windows(3).any(|w| w.eq_ignore_ascii_case(b"<tr")) {
        let rows = crate::rows::join_short_rows(&dom);
        if rows > 0 {
            tracing::debug!(rows, "short table rows put on one line");
        }
    }
    let prepare::Prepared { size, cut } = prepare::for_text(&dom);
    let lines = if size > MAX_CONVERTED {
        tracing::warn!(size, "HTML too large for the text converter, showing its plain text");
        None
    } else {
        converted(&dom)
    };
    let Some(lines) = lines else {
        let mut out = plain_lines(&prepare::text_of(&dom));
        note_the_cut(&mut out, cut);
        return (out, images.embedded);
    };
    let mut out = Vec::new();
    for line in &lines {
        let mut spans: Vec<Span> = Vec::new();
        let mut quote_of_line = None;
        for ts in line.tagged_strings() {
            let link = ts.tag.iter().find_map(|a| match a {
                RichAnnotation::Link(u) => Some(u.clone()).filter(|u| is_web_link(u)),
                _ => None,
            });
            let image = ts.tag.iter().find_map(|a| match a {
                RichAnnotation::Image(src) => Some(src.trim().to_string()),
                _ => None,
            });
            if let Some(src) = image {
                // A picture ends the text before it and gets a line of its own.
                if !spans.is_empty() {
                    let l = strip_prefixes(std::mem::take(&mut spans));
                    quote_of_line.get_or_insert(l.quote);
                    out.push(l);
                }
                if is_shown_image(&src) && !images.hidden.contains(&src) {
                    let alt = clean(&ts.s).replace(NO_ALT, "").trim().to_string();
                    out.push(BodyLine {
                        quote: quote_of_line.unwrap_or(0),
                        image: Some(BodyImage { src, alt, link }),
                        ..Default::default()
                    });
                }
                continue;
            }
            let text = clean(&ts.s).replace(NO_ALT, "");
            if text.is_empty() {
                continue;
            }
            push_span(
                &mut spans,
                Span {
                    text,
                    bold: ts.tag.iter().any(|a| matches!(a, RichAnnotation::Strong)),
                    italic: ts.tag.iter().any(|a| matches!(a, RichAnnotation::Emphasis)),
                    link,
                },
            );
        }
        if !spans.is_empty() || quote_of_line.is_none() {
            out.push(strip_prefixes(spans));
        }
    }
    note_the_cut(&mut out, cut);
    (out, images.embedded)
}

/// Says that lines were left out, when preparing the page dropped some.
fn note_the_cut(lines: &mut Vec<BodyLine>, cut: bool) {
    if cut {
        lines.truncate(MAX_LINES);
        lines.extend(plain_lines(crate::bounded::CUT_NOTE));
    }
}

/// The prepared page through the text converter. `None` when it failed: an error, or a
/// panic inside it, which is caught here so the mail can still be shown as plain text.
fn converted(dom: &RcDom) -> Option<Lines> {
    let tree = crate::bounded::tree_for_text(dom);
    // The tree is ours alone and goes with the closure, so a panic leaves nothing half done.
    let result = std::panic::catch_unwind(AssertUnwindSafe(move || -> Result<Lines, html2text::Error> {
        let config = html2text::config::rich()
            .empty_img_mode(ImageRenderMode::Replace(NO_ALT))
            .raw_mode(true)
            .no_link_wrapping()
            .link_footnotes(false)
            .add_agent_css(prepare::WHITE_SPACE_CSS)?;
        let render = config.dom_to_render_tree(&tree)?;
        config.render_to_lines(render, NO_WRAP)
    }));
    match result {
        Ok(Ok(lines)) => Some(lines),
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "could not convert HTML, showing its plain text");
            None
        }
        Err(_) => {
            tracing::error!("the text converter gave up on this mail, showing its plain text");
            None
        }
    }
}
