//! A reply or forward that keeps the original's formatting: the HTML that is sent next
//! to the plain text, with what the user wrote on top and the original under it.

use std::collections::HashMap;

use rustle_domain::{InlinePicture, QuotedOriginal};
use tracing::{debug, info};

use crate::mime::{html_parts, with_inline_images};
use crate::original::{picture_address, quotable};

const QUOTE_STYLE: &str = "margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex";
const HEADING_STYLE: &str = "font-family:Calibri,'Segoe UI',Arial,sans-serif;font-size:11pt";
const MAX_PICTURES: usize = 64;
/// Most different pictures of one original that are looked at.
const MAX_SOURCES: usize = 500;

/// The HTML and the pictures it shows from inside itself. `room` is how many bytes of
/// pictures still fit. `None` when the original has no HTML, or none that can be made
/// safe: the message then goes out as it was written.
pub fn with_original(quoted: &QuotedOriginal, raw: &[u8], room: usize) -> Option<(String, Vec<InlinePicture>)> {
    let parts = html_parts(raw)?;
    let (body, pictures) = with_inline_images(raw, |image| {
        let mut body = String::new();
        let mut pictures: Vec<InlinePicture> = Vec::new();
        let mut left = room;
        let mut sources_left = MAX_SOURCES;
        for part in parts {
            let (html, sources) = quotable(&part)?;
            if sources.len() > sources_left {
                info!("the quoted mail names too many pictures: the rest are left out");
            }
            // By the attribute the cleaner wrote, so no text of the mail matches.
            let mut shown = HashMap::new();
            for src in sources.into_iter().take(sources_left) {
                sources_left -= 1;
                let address = attribute(&picture_address(&src));
                let new = if src.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("cid:")) {
                    let found = (pictures.len() < MAX_PICTURES)
                        .then(|| image(&src))
                        .flatten()
                        .filter(|(mime, data)| data.len() <= left && is_picture(mime, data));
                    match found {
                        Some((mime, data)) => {
                            left -= data.len();
                            let cid = format!("rustle{}.{}", pictures.len() + 1, quoted.message.0);
                            let new = format!("cid:{cid}");
                            pictures.push(InlinePicture { cid, mime, data });
                            new
                        }
                        None => {
                            debug!("a picture of the quoted mail was left out");
                            String::new()
                        }
                    }
                } else {
                    attribute(&src)
                };
                shown.insert(address, new);
            }
            body.push_str(&with_sources(&html, &shown));
        }
        Some((body, pictures))
    })?;
    if body.is_empty() {
        return None;
    }
    let heading = quoted.heading.lines().map(text).collect::<Vec<_>>().join("<br>");
    let original = if quoted.reply { format!("<blockquote style=\"{QUOTE_STYLE}\">{body}</blockquote>") } else { body };
    let quote = format!("<br><div style=\"{HEADING_STYLE}\">{heading}</div><br>{original}");
    let page = match quoted.own_html.rfind("</body>") {
        Some(at) => format!("{}{quote}{}", &quoted.own_html[..at], &quoted.own_html[at..]),
        None => format!("<html><body>{}{quote}</body></html>", quoted.own_html),
    };
    Some((page, pictures))
}

fn is_picture(mime: &str, data: &[u8]) -> bool {
    mime.starts_with("image/") && crate::raster::drawable_type(data).is_some()
}

/// Write every picture's new source, in one pass over the HTML. One that is not listed
/// stands for a picture nobody sees, such as a tracking pixel, and gets none.
fn with_sources(html: &str, shown: &HashMap<String, String>) -> String {
    let start = format!("src=\"{}?src=", crate::original::PICTURE_PATH);
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(&start) {
        let value = &rest[at + "src=\"".len()..];
        let Some(end) = value.find('"') else { break };
        out.push_str(&rest[..at]);
        out.push_str("src=\"");
        out.push_str(shown.get(&value[..end]).map_or("", String::as_str));
        out.push('"');
        rest = &value[end + 1..];
    }
    out.push_str(rest);
    out
}

fn text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn attribute(s: &str) -> String {
    text(s).replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use rustle_domain::MessageId;

    use super::*;

    const PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn quoted(reply: bool) -> QuotedOriginal {
        QuotedOriginal {
            message: MessageId(7),
            own_html: "<html><body><div>Thanks</div></body></html>".into(),
            heading: "On Monday, Anna <anna@example.be> wrote:".into(),
            reply,
        }
    }

    fn mail() -> Vec<u8> {
        format!(
            "Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=b\r\n\r\n\
             --b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
             <html><head><style>.big{{font-size:20px}}</style></head><body><p class=\"big\" onclick=\"x()\">\
             <b>Bold news</b></p><script>bad()</script><img src=\"cid:logo%40x\" width=\"40\">\
             <img src=\"https://shop.example/a.png?x=1&amp;y=2\" width=\"40\">\
             <img src=\"https://track.example/p.gif\" width=\"1\" height=\"1\"></body></html>\r\n\
             --b\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\nContent-Transfer-Encoding: base64\r\n\r\n{PNG}\r\n--b--\r\n"
        )
        .into_bytes()
    }

    #[test]
    fn keeps_formatting_and_pictures_and_drops_what_runs_or_tracks() {
        let (html, pictures) = with_original(&quoted(true), &mail(), 1_000_000).unwrap();
        assert!(html.find("Thanks").unwrap() < html.find("Bold news").unwrap(), "{html}");
        assert!(html.contains("<b>Bold news</b>") && html.contains("font-size:20px"), "{html}");
        assert!(html.contains("<blockquote") && html.contains("&lt;anna@example.be&gt; wrote:"), "{html}");
        assert!(html.contains("src=\"cid:rustle1.7\""), "{html}");
        assert!(html.contains("src=\"https://shop.example/a.png?x=1&amp;y=2\""), "{html}");
        for gone in ["script", "onclick", "bad()", "track.example", "/pic?"] {
            assert!(!html.contains(gone), "{gone}: {html}");
        }
        assert_eq!(pictures.len(), 1);
        assert_eq!(pictures[0].mime, "image/png");
        assert!(html.trim_end().ends_with("</body></html>"));
    }

    #[test]
    fn a_forward_is_not_indented_and_a_picture_that_does_not_fit_is_left_out() {
        let (html, pictures) = with_original(&quoted(false), &mail(), 3).unwrap();
        assert!(!html.contains("<blockquote"), "{html}");
        assert!(pictures.is_empty() && !html.contains("cid:"), "{html}");
    }

    #[test]
    fn a_mail_that_names_very_many_pictures_does_not_stall_the_send() {
        let images: String = (0..40_000).map(|n| format!("<img src=\"cid:{n}\" width=\"40\">")).collect();
        let raw = format!("Content-Type: text/html\r\n\r\n<html><body>{images}<p>end</p></body></html>");
        let started = std::time::Instant::now();
        let (html, pictures) = with_original(&quoted(true), raw.as_bytes(), 1_000_000).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
        assert!(pictures.is_empty() && html.contains("end") && !html.contains("/pic?"));
    }

    #[test]
    fn pictures_past_the_limit_are_left_out() {
        let images: String = (0..MAX_SOURCES + 3).map(|n| format!("<img src=\"https://a.example/{n}.png\">")).collect();
        let raw = format!("Content-Type: text/html\r\n\r\n<html><body>{images}</body></html>");
        let (html, _) = with_original(&quoted(true), raw.as_bytes(), 0).unwrap();
        assert_eq!(html.matches("src=\"https://a.example/").count(), MAX_SOURCES);
        assert_eq!(html.matches("src=\"\"").count(), 3);
    }

    #[test]
    fn a_plain_mail_has_nothing_to_keep() {
        assert!(with_original(&quoted(true), b"Subject: x\r\n\r\njust text", 100).is_none());
    }
}
