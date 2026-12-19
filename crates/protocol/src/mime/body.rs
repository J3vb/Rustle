//! Collect all visible body parts in mail order, choosing one representation of alternatives.

use super::{Message, MessageBody, PartKind, attachment_list, from_lines, html_lines, invite_in, plain_lines};

/// The parser already separates alternatives. Its HTML list can also contain
/// plain paragraphs, for instance after a photo in a multipart/mixed message.
pub(super) fn read(msg: &Message<'_>) -> (MessageBody, Option<Vec<String>>) {
    let mut lines = Vec::new();
    let mut page = Vec::new();
    let mut has_html = false;
    let mut embedded = false;
    if msg.html_body().any(|p| matches!(p.kind(), PartKind::Html)) {
        for part in msg.html_body() {
            match part.kind() {
                PartKind::Html => {
                    let html = part.text().unwrap_or_default();
                    if html.trim().is_empty() {
                        continue;
                    }
                    let (rendered, has_picture) = html_lines(&html);
                    embedded |= has_picture;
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
    // A ticket in a data URL can coexist with a better text alternative for quoting and search.
    (body, (has_html || embedded).then_some(page))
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
    fn mixed_html_applies_styles_only_inside_their_own_part() {
        let raw = b"MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=X\r\n\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n\
                    <p class=x>Amount due 42</p><img src='cid:logo'>\
                    <img style='width:1px' src='https://tracker.example/o.gif'>\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n\
                    <style>.x{display:none}</style><p class=x>Hidden preview</p>\
                    <a href='https://shop.example/'>Contact</a><img src='cid:logo'>\r\n--X--\r\n";
        let opened = open_mail(raw, 0);
        assert!(opened.body.text.contains("Amount due 42"));
        let page = opened.original.unwrap();
        assert_eq!(page.pictures, ["cid:logo"]);
        assert_eq!(page.links["https://shop.example/"], ["Contact"]);
        let print = crate::original::print_page("Invoice", &[], Some(&page.html), &opened.body.text);
        for html in [&page.html, &print] {
            assert!(html.contains("<p>Amount due 42</p>"), "{html}");
            assert!(html.contains("Contact"), "{html}");
            assert!(!html.contains("Hidden preview") && !html.contains(".x{"), "{html}");
        }
    }

    #[test]
    fn mixed_html_keeps_screen_and_print_rules_separate() {
        let raw = b"Content-Type: multipart/mixed; boundary=X\r\n\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n<p class=screen>Always visible</p>\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n\
                    <style>@media print{.screen{display:none}}@media screen{.paper{display:none}}</style>\
                    <p class=screen>Read online</p><p class=paper>Paper copy</p>\r\n--X--\r\n";
        let page = open_mail(raw, 0).original.unwrap();
        let screen = page.html.split_once("<section class=\"rustle-screen\">").unwrap().1;
        let screen = screen.split_once("</section>").unwrap().0;
        assert!(screen.contains("Read online") && !screen.contains("Paper copy"));
        assert!(page.html.contains("@media screen{.rustle-paper{display:none}}"));
        let print = crate::original::print_page("Test", &[], Some(&page.html), "");
        assert!(print.contains("Always visible") && print.contains("Paper copy"), "{print}");
        assert!(!print.contains("Read online"), "{print}");
    }

    #[test]
    fn embedded_ticket_keeps_the_original_and_the_readable_text_alternative() {
        let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4\
                   nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC";
        let raw = format!(
            "MIME-Version: 1.0\r\nContent-Type: multipart/alternative; boundary=X\r\n\r\n\
             --X\r\nContent-Type: text/plain\r\n\r\nSee your ticket below\r\n\
             --X\r\nContent-Type: text/html\r\n\r\n<img src='{png}'>\r\n--X--\r\n"
        );
        let opened = open_mail(raw.as_bytes(), 0);
        assert_eq!(parse_body(raw.as_bytes()), opened.body);
        assert_eq!(opened.body.text, "See your ticket below");
        assert!(!opened.body.from_html);
        let page = opened.original.unwrap();
        assert!(page.pictures.is_empty());
        assert!(page.html.contains(png));
        let print = crate::original::print_page("Ticket", &[], Some(&page.html), &opened.body.text);
        assert!(print.contains(png));

        let restored = raw.replace("<img ", "<img style='display:none;display:block' ");
        let opened = open_mail(restored.as_bytes(), 0);
        let page = opened.original.unwrap();
        let print = crate::original::print_page("Ticket", &[], Some(&page.html), &opened.body.text);
        assert!(print.contains(png));
    }

    #[test]
    fn hidden_or_disallowed_images_do_not_replace_a_readable_alternative() {
        for html in [
            "<img src='data:image/svg+xml;base64,AAAA'>",
            "<img src='data:image/png;base64,'>",
            "<img width=1 src='data:image/png;base64,AAAA'>",
            "<img style='display:none!important;display:block' src='data:image/png;base64,AAAA'>",
            "<div hidden><img src='data:image/png;base64,AAAA'></div>",
            "<style>.x{display:none}</style><img class=x src='data:image/png;base64,AAAA'>",
        ] {
            let raw = format!(
                "Content-Type: multipart/alternative; boundary=X\r\n\r\n\
                 --X\r\nContent-Type: text/plain\r\n\r\nRead this\r\n\
                 --X\r\nContent-Type: text/html\r\n\r\n{html}\r\n--X--\r\n"
            );
            let opened = open_mail(raw.as_bytes(), 0);
            assert!(opened.original.is_none(), "{html}");
            assert_eq!(opened.body.text, "Read this");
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
