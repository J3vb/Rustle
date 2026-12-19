//! Collect all visible body parts in mail order, choosing one representation of alternatives.

use super::{Message, MessageBody, PartKind, attachment_list, from_lines, html_lines, invite_in, plain_lines};

/// The parser already separates alternatives. Its HTML list can also contain
/// plain paragraphs, for instance after a photo in a multipart/mixed message.
pub(super) fn read(msg: &Message<'_>) -> (MessageBody, Option<String>) {
    let mut lines = Vec::new();
    let mut page = Vec::new();
    let mut has_html = false;
    if msg.html_body().any(|p| matches!(p.kind(), PartKind::Html)) {
        for part in msg.html_body() {
            match part.kind() {
                PartKind::Html => {
                    let html = part.text().unwrap_or_default();
                    if html.trim().is_empty() {
                        continue;
                    }
                    let rendered = html_lines(&html);
                    has_html |= rendered.iter().any(|l| !l.is_blank());
                    lines.extend(rendered);
                    page.push(html.into_owned());
                }
                PartKind::Text => {
                    let text = part.text().unwrap_or_default();
                    lines.extend(plain_lines(&text));
                    let safe = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
                    page.push(format!("<pre>{safe}</pre>"));
                }
                _ => {}
            }
        }
    }
    if !has_html {
        // An empty HTML alternative must not suppress a readable plain version.
        let mut plain = Vec::new();
        for part in msg.text_body().filter(|p| matches!(p.kind(), PartKind::Text)) {
            plain.extend(plain_lines(&part.text().unwrap_or_default()));
        }
        if !plain.is_empty() {
            lines = plain;
        } else if !page.is_empty() {
            // Some pages have only images visible under the sender's own styles.
            has_html = true;
        }
    }
    let mut body = from_lines(lines, has_html, attachment_list(msg));
    body.invite = invite_in(msg);
    (body, has_html.then(|| page.join("\n<br>\n")))
}

#[cfg(test)]
mod tests {
    use super::super::{all_attachments, attachment_bytes, open_mail, parse_body};

    #[test]
    fn mixed_paragraphs_and_photo_survive_reading_and_forwarding() {
        for kind in ["plain", "html"] {
            let raw = format!(
                "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=X\r\n\r\n\
                 --X\r\nContent-Type: text/{kind}\r\n\r\nFirst\r\n\
                 --X\r\nContent-Type: image/jpeg\r\nContent-Disposition: inline\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\nYWJj\r\n\
                 --X\r\nContent-Type: text/{kind}\r\n\r\nLast\r\n--X--\r\n"
            );
            let raw = raw.as_bytes();
            let mail = open_mail(raw, 1024);
            assert_eq!(parse_body(raw), mail.body);
            assert_eq!(mail.body.text, "First\nLast");
            if kind == "html" {
                let page = mail.original.unwrap().html;
                assert!(page.contains("First") && page.contains("Last"));
            }
            assert_eq!(mail.attached.len(), 1);
            let photo = &mail.body.attachments[0];
            assert_eq!(attachment_bytes(raw, photo.index).unwrap(), b"abc");
            let files = all_attachments(raw);
            assert_eq!(files.len(), 1);
            assert_eq!(files[0].filename, photo.filename);
            assert_eq!(files[0].data, b"abc");
        }
    }

    #[test]
    fn cc_only_is_available_to_the_reader() {
        let mail = open_mail(b"Cc: Example <alias@example.org>\r\n\r\nHi", 0);
        assert_eq!(mail.body.cc[0].email, "alias@example.org");
    }

    #[test]
    fn whitespace_html_cannot_hide_a_text_alternative() {
        let raw = b"Content-Type: multipart/alternative; boundary=X\r\n\r\n\
                    --X\r\nContent-Type: text/plain\r\n\r\nRead this\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n   \t \r\n--X--\r\n";
        let opened = open_mail(raw, 0);
        assert!(opened.original.is_none());
        assert_eq!(opened.body.text, "Read this");
        assert!(!opened.body.from_html);
    }

    #[test]
    fn an_explicit_attachment_with_a_cid_needs_no_filename() {
        let raw = b"Content-Type: multipart/related; boundary=X\r\n\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\nHi\r\n\
                    --X\r\nContent-Type: image/jpeg\r\nContent-ID: <photo>\r\n\
                    Content-Disposition: attachment\r\n\r\nabc\r\n--X--\r\n";
        let mail = open_mail(raw, 1024);
        assert_eq!(mail.body.attachments.len(), 1);
        assert!(mail.body.attachments[0].filename.ends_with(".jpg"));
        assert_eq!(all_attachments(raw)[0].data, b"abc");
    }
}
