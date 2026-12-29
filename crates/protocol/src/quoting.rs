//! A reply or forward that keeps the original's formatting: the HTML that is sent next
//! to the plain text, with what the user wrote on top and the original under it.

use rustle_domain::{InlinePicture, QuotedOriginal};
use tracing::info;

use crate::mime::{html_parts, inline_image};
use crate::original::{picture_address, quotable};

const QUOTE_STYLE: &str = "margin:0 0 0 .8ex;border-left:2px solid #ccc;padding-left:1ex";
const HEADING_STYLE: &str = "font-family:Calibri,'Segoe UI',Arial,sans-serif;font-size:11pt";
const MAX_PICTURES: usize = 64;

/// The HTML and the pictures it shows from inside itself. `room` is how many bytes of
/// pictures still fit. `None` when the original has no HTML, or none that can be made
/// safe: the message then goes out as it was written.
pub fn with_original(quoted: &QuotedOriginal, raw: &[u8], room: usize) -> Option<(String, Vec<InlinePicture>)> {
    let mut body = String::new();
    let mut pictures: Vec<InlinePicture> = Vec::new();
    let mut left = room;
    for part in html_parts(raw)? {
        let (mut html, sources) = quotable(&part)?;
        for src in sources {
            let address = picture_address(&src);
            // Exactly the attribute the cleaner wrote, so no text of the mail matches.
            let shown = format!("src=\"{}\"", attribute(&address));
            let new = if src.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("cid:")) {
                let found = (pictures.len() < MAX_PICTURES)
                    .then(|| inline_image(raw, &src[4..]))
                    .flatten()
                    .filter(|(mime, data)| data.len() <= left && is_picture(mime, data));
                match found {
                    Some((mime, data)) => {
                        left -= data.len();
                        let cid = format!("rustle{}.{}", pictures.len() + 1, quoted.message.0);
                        let new = format!("src=\"cid:{cid}\"");
                        pictures.push(InlinePicture { cid, mime, data });
                        new
                    }
                    None => {
                        info!("a picture of the quoted mail was left out");
                        "src=\"\"".into()
                    }
                }
            } else {
                format!("src=\"{}\"", attribute(&src))
            };
            html = html.replace(&shown, &new);
        }
        // What is left stands for pictures nobody sees, such as tracking pixels.
        body.push_str(&drop_unlisted(&html));
    }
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

fn drop_unlisted(html: &str) -> String {
    let start = format!("src=\"{}?src=", crate::original::PICTURE_PATH);
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find(&start) {
        let after = &rest[at + start.len()..];
        let Some(end) = after.find('"') else { break };
        out.push_str(&rest[..at]);
        out.push_str("src=\"\"");
        rest = &after[end + 1..];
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
             <b>Bold news</b></p><script>bad()</script><img src=\"cid:logo@x\" width=\"40\">\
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
    fn a_plain_mail_has_nothing_to_keep() {
        assert!(with_original(&quoted(true), b"Subject: x\r\n\r\njust text", 100).is_none());
    }
}
