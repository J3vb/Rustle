//! Collect all visible body parts in mail order, choosing one representation of alternatives.

use std::time::{Duration, Instant};

use super::{
    MAX_LINES, Message, MessageBody, PartKind, Pictures, attachment_list, from_lines, html_lines, invite_in,
    plain_lines, text_of,
};

/// A mail can hold any number of HTML parts, each read within its own limits. When reading
/// them has taken this long, the parts that are left are not read.
const PARTS_TIME: Duration = Duration::from_secs(6);

/// The parser already separates alternatives. Its HTML list can also contain
/// plain paragraphs, for instance after a photo in a multipart/mixed message.
pub(super) fn read(msg: &Message<'_>) -> (MessageBody, Option<Vec<String>>) {
    let mut lines = Vec::new();
    let mut page = Vec::new();
    let mut has_html = false;
    let mut embedded = false;
    let mut cids = Vec::new();
    let started = Instant::now();
    if msg.html_body().any(|p| matches!(p.kind(), PartKind::Html)) {
        for part in msg.html_body() {
            match part.kind() {
                PartKind::Html => {
                    let html = text_of(&part).unwrap_or_default();
                    if html.trim().is_empty() {
                        continue;
                    }
                    if started.elapsed() > PARTS_TIME {
                        tracing::warn!("reading the HTML parts of a mail took too long, the rest is left out");
                        lines.extend(plain_lines(crate::bounded::CUT_NOTE));
                        page.push(format!("<p>{}</p>", crate::bounded::CUT_NOTE));
                        break;
                    }
                    // From here on every step gets HTML within the limits.
                    let html = crate::bounded::tame(&html);
                    let (rendered, has_picture) = html_lines(&html);
                    embedded |= has_picture;
                    // A CID alone is only a reference. Check the actual MIME bytes
                    // below if this is all that would displace a plain alternative.
                    has_html |= rendered.iter().any(|line| {
                        if let Some(image) = &line.image
                            && image.src.get(..4).is_some_and(|s| s.eq_ignore_ascii_case("cid:"))
                        {
                            cids.extend(super::canonical_cid(&image.src));
                            false
                        } else {
                            !line.is_blank()
                        }
                    });
                    lines.extend(rendered);
                    // One line more than the limit is enough for the note that the rest is gone.
                    lines.truncate(MAX_LINES + 1);
                    page.push(html.into_owned());
                }
                PartKind::Text => {
                    let text = text_of(&part).unwrap_or_default();
                    if lines.len() <= MAX_LINES {
                        lines.extend(plain_lines(&text));
                    }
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
            plain.extend(plain_lines(&text_of(&part).unwrap_or_default()));
            if plain.len() > MAX_LINES {
                break;
            }
        }
        // A line of dashes will disappear in tidy(). Keep the HTML's alt text
        // unless some actual text survives that cleanup.
        if plain.iter().any(|line| !line.is_blank() && !super::text::is_decoration(&line.text())) {
            // Check each CID once in document order, just as the reader loads it.
            let mut seen = std::collections::HashSet::new();
            let pictures = Pictures::of(msg);
            let images = cids
                .iter()
                .filter(|cid| seen.insert(*cid))
                .filter_map(|cid| pictures.get(cid).map(|(_, bytes)| (cid.as_str(), bytes)));
            has_html = crate::original::readable_cids(images).next().is_some();
            if !has_html {
                lines = plain;
            }
        } else if !page.is_empty() {
            // Some pages have only images visible under the sender's own styles.
            has_html = true;
        }
    }
    let mut body = from_lines(lines, has_html, attachment_list(msg));
    body.invite = invite_in(msg);
    // A ticket in a data URL can coexist with a better text alternative for quoting and search.
    let keep_page = has_html || embedded && crate::original::keep_embedded_picture(&mut page, &body.text);
    (body, keep_page.then_some(page))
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
    fn mixed_html_keeps_crossed_out_prices_local_to_each_part() {
        let raw = b"Content-Type: multipart/mixed; boundary=X\r\n\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n\
                    <style>.price{text-decoration:line-through;color:red}</style>\
                    <span class=price>Old 50</span>\
                    <span style='text-decoration-line:line-through;position:fixed'>Old 45</span>\
                    <span class=price style='text-decoration:none'>Now 40</span>\r\n\
                    --X\r\nContent-Type: text/html\r\n\r\n<span class=price>Other 30</span>\r\n--X--\r\n";
        let page = open_mail(raw, 0).original.unwrap();
        let print = crate::original::print_page("Prices", &[], Some(&page.html), "");
        for html in [&page.html, &print] {
            for price in ["Old 50", "Old 45"] {
                assert!(html.contains(&format!(r#"<span style="text-decoration:line-through">{price}</span>"#)));
            }
            assert!(html.contains("<span>Now 40</span>") && html.contains("<span>Other 30</span>"), "{html}");
            assert!(!html.contains(".price") && !html.contains("color:red") && !html.contains("position:fixed"));
        }
    }

    const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4\
                       nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC";

    fn alternative(html: &str) -> String {
        format!(
            "Content-Type: multipart/alternative; boundary=X\r\n\r\n\
             --X\r\nContent-Type: text/plain\r\n\r\nRead this\r\n\
             --X\r\nContent-Type: text/html\r\n\r\n{html}\r\n--X--\r\n"
        )
    }

    #[test]
    fn broken_embedded_image_leaves_the_readable_alternative_for_print() {
        for src in [
            "data:image/png;base64,AAAA",
            "data:image/png;base64,not+base64!",
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAU",
            "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4",
        ] {
            let raw = alternative(&format!("<img src='{src}'>"));
            let opened = open_mail(raw.as_bytes(), 0);
            let page = opened.original.as_ref().map(|p| p.html.as_str());
            let print = crate::original::print_page("Test", &[], page, &opened.body.text);
            assert!(page.is_none() && !opened.body.from_html, "{src}");
            assert!(print.contains("Read this") && !print.contains(src), "{print}");
        }
    }

    fn cid_alternative(png: &str) -> String {
        format!(
            "Content-Type: multipart/alternative; boundary=X\r\n\r\n\
             --X\r\nContent-Type: text/plain\r\n\r\nRead this\r\n\
             --X\r\nContent-Type: multipart/related; boundary=R\r\n\r\n\
             --R\r\nContent-Type: text/html\r\n\r\n<img src='cid:ticket%40example'>\r\n\
             --R\r\nContent-Type: image/png\r\nContent-ID: <ticket@example>\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{png}\r\n--R--\r\n--X--\r\n"
        )
    }

    #[test]
    fn a_decorative_plain_alternative_preserves_alt_text_for_a_missing_cid() {
        let raw = alternative("<img src='cid:missing' alt='Code 4832'>").replace("Read this", "---");
        let opened = open_mail(raw.as_bytes(), 0);
        assert_eq!(parse_body(raw.as_bytes()), opened.body);
        assert!(opened.inline.is_empty());
        assert!(opened.body.lines.iter().filter_map(|line| line.image.as_ref()).any(|img| img.alt == "Code 4832"));
    }

    #[test]
    fn a_ticket_tiny_at_the_default_body_font_size_prints_the_plain_alternative() {
        let html = format!("<img width=1 style='min-width:.2em' src='{PNG}'>");
        let opened = open_mail(alternative(&html).as_bytes(), 0);
        let page = opened.original.as_ref().map(|p| p.html.as_str());
        let print = crate::original::print_page("Test", &[], page, &opened.body.text);
        assert!(print.contains("Read this"), "{print}");
    }

    #[test]
    fn an_unreadable_cid_png_does_not_replace_the_plain_alternative() {
        let raw = cid_alternative("YWJj");
        let opened = open_mail(raw.as_bytes(), 0);
        assert_eq!(parse_body(raw.as_bytes()), opened.body);
        assert_eq!(opened.body.text, "Read this");
        assert!(opened.original.is_none() && opened.inline.is_empty() && !opened.body.from_html);
        let print = crate::original::print_page("Test", &[], None, &opened.body.text);
        assert!(print.contains("Read this"), "{print}");
    }

    #[test]
    fn only_a_resolved_cid_can_replace_the_plain_alternative() {
        let missing = alternative("<img src='cid:missing'>");
        let opened = open_mail(missing.as_bytes(), 0);
        assert_eq!(parse_body(missing.as_bytes()), opened.body);
        assert!(opened.original.is_none() && opened.inline.is_empty() && !opened.body.from_html);
        let print = crate::original::print_page("Test", &[], None, &opened.body.text);
        assert!(print.contains("Read this"), "{print}");

        let raw = cid_alternative(PNG.split_once(',').unwrap().1);
        let opened = open_mail(raw.as_bytes(), 0);
        assert_eq!(parse_body(raw.as_bytes()), opened.body);
        let page = opened.original.unwrap();
        assert_eq!(page.pictures, ["cid:ticket%40example"]);
        assert_eq!(opened.inline.len(), 1);
        assert!(opened.inline[0].2.starts_with(b"\x89PNG"));
        let print = crate::original::print_page("Test", &[], Some(&page.html), &opened.body.text);
        assert!(print.contains(&crate::original::picture_address(&page.pictures[0])), "{print}");
    }

    #[test]
    fn png_with_invalid_compressed_data_keeps_the_text_alternative() {
        // A 40x20 PNG with valid chunk checksums but a broken zlib stream in IDAT.
        let broken = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVQA\
                      nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yirOaUp6AAAAAElFTkSuQmCC";
        let raw = alternative(&format!("<img src='{broken}'>"));
        let opened = open_mail(raw.as_bytes(), 0);
        assert!(opened.original.is_none());
        assert_eq!(opened.body.text, "Read this");
        let raw = alternative(&format!("<img src='{broken}'><img src='{PNG}'>"));
        assert!(open_mail(raw.as_bytes(), 0).original.is_some());
    }

    #[test]
    fn gif_without_an_image_frame_leaves_the_readable_text_for_print() {
        for src in [
            "data:image/gif;base64,R0lGODlhKAAUAIAAAAAAAP///zs=",
            // A comment containing a comma is not an image descriptor.
            "data:image/gif;base64,R0lGODlhBAAEAIAAAAAAAP///yH+ASwAOw==",
        ] {
            let raw = alternative(&format!("<img src='{src}'>"));
            let opened = open_mail(raw.as_bytes(), 0);
            let page = opened.original.as_ref().map(|p| p.html.as_str());
            let print = crate::original::print_page("Test", &[], page, &opened.body.text);
            assert!(page.is_none() && print.contains("Read this"), "{src}");
        }
    }

    #[test]
    fn gif_ticket_keeps_the_escaped_text_alternative_alongside_it() {
        let gif = "data:image/gif;base64,R0lGODlhBAAEAIAAAAAAAP///ywAAAAABAAEAAACDQTDEAxBMAxBMATDEAUAOw==";
        let raw = alternative(&format!("<img src='{gif}'>")).replace("Read this", "Read <b>this</b>");
        let opened = open_mail(raw.as_bytes(), 0);
        let page = opened.original.unwrap();
        assert!(page.pictures.is_empty());
        let print = crate::original::print_page("Test", &[], Some(&page.html), &opened.body.text);
        for html in [&page.html, &print] {
            assert!(html.contains(gif) && html.contains("Read &lt;b&gt;this&lt;/b&gt;"), "{html}");
            assert!(!html.contains("<b>this</b>"), "{html}");
        }
    }

    #[test]
    fn printing_a_ticket_does_not_restore_overridden_tiny_dimensions() {
        for size in [
            r#"width=1 style="width:200px""#,
            r#"height=1 style="min-height:20px""#,
            r#"width=1 height=2 class=ticket"#,
        ] {
            let html = format!("<style>.ticket{{width:200px;height:20px}}</style><img {size} src='{PNG}'>");
            let opened = open_mail(alternative(&html).as_bytes(), 0);
            let page = opened.original.unwrap();
            let print = crate::original::print_page("Test", &[], Some(&page.html), &opened.body.text);
            assert!(print.contains(PNG) && !print.contains("width=") && !print.contains("height="), "{print}");
        }
        let tracker = "<img width=1 style='width:200px' src='https://tracker.example/o.gif'>";
        let (page, pictures) = crate::original::safe_page(tracker);
        let print = crate::original::print_page("Test", &[], Some(&page), "");
        assert!(pictures.is_empty() && print.contains(r#"width="1""#), "{print}");
    }

    #[test]
    fn a_screen_ticket_hidden_on_paper_prints_the_escaped_plain_alternative() {
        let html = format!(
            "<style>img{{width:200px}}@media print{{img{{display:none}} pre{{display:none}}}}</style>\
             <div><img width=1 src='{PNG}'></div>"
        );
        let raw = alternative(&html).replace("Read this", "Read <b>this</b>");
        let opened = open_mail(raw.as_bytes(), 0);
        let page = opened.original.unwrap();
        assert!(page.html.contains(PNG));
        assert!(page.html.contains(r#"<section class="rustle-paper"><pre>Read &lt;b&gt;this&lt;/b&gt;</pre>"#));
        let print = crate::original::print_page("Test", &[], Some(&page.html), &opened.body.text);
        assert!(print.contains("Read &lt;b&gt;this&lt;/b&gt;"), "{print}");
        assert!(!print.contains(PNG) && !print.contains("<b>this</b>"), "{print}");
    }

    #[test]
    fn embedded_ticket_respects_minimum_dimensions() {
        for size in ["width:1px;min-width:200px", "max-width:1px;min-width:200px", "height:1px;min-height:20px"] {
            let html = format!("<style>.ticket{{{size}}}</style><img class=ticket src='{PNG}'>");
            let opened = open_mail(alternative(&html).as_bytes(), 0);
            let page = opened.original.unwrap();
            assert!(page.html.contains(PNG) && page.pictures.is_empty(), "{size}");
        }
        let hidden = format!("<img style='width:1px;min-width:200px;min-width:0' src='{PNG}'>");
        assert!(open_mail(alternative(&hidden).as_bytes(), 0).original.is_none());
    }

    #[test]
    fn ticket_minimums_follow_the_element_and_root_font_sizes() {
        for size in [
            "width:1px;min-width:12em",
            "width:1px;min-width:12rem",
            "height:1px;min-height:.25em",
            "width:1px;font-size:200%;min-width:.125em",
            "max-width:1px;font-size:1px;min-width:.25rem",
        ] {
            let html = format!("<div style='font-size:16px'><img style='{size}' src='{PNG}'></div>");
            let opened = open_mail(alternative(&html).as_bytes(), 0);
            let page = opened.original.unwrap();
            let print = crate::original::print_page("Test", &[], Some(&page.html), &opened.body.text);
            assert!(page.html.contains(PNG) && print.contains(PNG), "{size}");
        }
        for size in ["font-size:12px;min-width:.25em", "min-width:12em;min-width:.1rem"] {
            let html = format!("<img style='width:1px;{size}' src='{PNG}'>");
            assert!(open_mail(alternative(&html).as_bytes(), 0).original.is_none(), "{size}");
        }
    }

    #[test]
    fn embedded_image_uses_the_winning_width_without_unblocking_tracking_pixels() {
        for style in ["width:1px;width:200px", "width:200px!important;width:1px"] {
            let raw = alternative(&format!("<img style='{style}' src='{PNG}'>"));
            let opened = open_mail(raw.as_bytes(), 0);
            let page = opened.original.unwrap();
            assert!(page.html.contains(PNG) && page.pictures.is_empty(), "{style}");
            assert_eq!(opened.body.text, "Read this");
            let print = crate::original::print_page("Test", &[], Some(&page.html), &opened.body.text);
            assert!(print.contains(PNG), "{print}");
        }
        let tracker = "<img style='width:1px;width:200px' src='https://tracker.example/o.gif'>";
        let (_, pictures) = crate::original::safe_page(tracker);
        assert!(pictures.is_empty());
    }

    #[test]
    fn embedded_ticket_keeps_the_original_and_the_readable_text_alternative() {
        let png = PNG;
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
            "<img width=1 src='PNG'>",
            "<img style='width:1px!important;width:200px' src='PNG'>",
            "<img style='width:200px;width:1px' src='PNG'>",
            "<img style='width:200px;max-width:1px' src='PNG'>",
            "<img style='display:none!important;display:block' src='PNG'>",
            "<div hidden><img src='PNG'></div>",
            "<style>.x{display:none}</style><img class=x src='PNG'>",
            "<style>.x{width:1px!important}</style><img class=x style='width:200px' src='PNG'>",
        ] {
            let raw = alternative(&html.replace("PNG", PNG));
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
