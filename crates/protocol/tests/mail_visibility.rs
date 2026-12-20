//! What a reader can still see once mail styles and unusable pictures are gone.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustle_protocol::mime::{open_mail, parse_body};
use rustle_protocol::original::{picture_address, print_page, safe_page};

fn printed(html: &str) -> String {
    let (page, _) = safe_page(html);
    print_page("Invoice", &[], Some(&page), "")
}

#[test]
fn print_restores_the_only_price_unless_it_is_old() {
    let print = printed(
        r#"<style>.prijs:only-of-type{display:none}
            .prijs:only-of-type:not(.oud){display:inline}
            .prijs:only-of-type{display:none}</style>
            <div><i>Due</i><span class=prijs>€42</span></div>
            <div><span class="prijs oud">€90</span></div>"#,
    );
    assert!(print.contains("€42") && !print.contains("€90"), "{print}");
}

#[test]
fn print_omits_a_line_shifted_entirely_above_the_clip() {
    let print = printed(
        r#"<div style="height:0;overflow:hidden;padding-bottom:20px">
            <div style="height:24px"></div>
            <div style="height:16px;line-height:16px;position:relative;top:-64px">Old price</div>
            <div style="height:16px;line-height:16px;position:relative;top:-40px">€42</div></div>"#,
    );
    assert!(print.contains("€42") && !print.contains("Old price"), "{print}");
}

#[test]
fn print_keeps_a_flex_price_raised_by_bottom() {
    let print = printed(
        r#"<div style="display:flex;align-items:flex-start;height:0;overflow:hidden;padding-bottom:20px">
            <span style="margin-top:24px;line-height:16px;position:relative;bottom:24px">€42</span>
            <span style="margin-top:24px;line-height:16px;position:relative;top:0;bottom:24px">€90</span></div>"#,
    );
    assert!(print.contains("€42") && !print.contains("€90"), "{print}");
}

fn alternative(plain: &str, html: &str) -> String {
    format!(
        "Content-Type: multipart/alternative; boundary=X\r\n\r\n\
         --X\r\nContent-Type: text/plain\r\n\r\n{plain}\r\n\
         --X\r\nContent-Type: text/html\r\n\r\n{html}\r\n--X--\r\n"
    )
}

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4\
                   nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC";

#[test]
fn ticket_minimum_width_uses_the_font_shorthand() {
    let html = format!("<img style='font:200px Arial;width:1px;min-width:.2em' src='{PNG}'>");
    let opened = open_mail(alternative("Your ticket", &html).as_bytes(), 0);
    let page = opened.original.expect("the ticket is 40px wide");
    let print = print_page("Ticket", &[], Some(&page.html), &opened.body.text);
    assert!(page.html.contains(PNG) && print.contains(PNG), "{print}");
}

#[test]
fn missing_cid_code_is_visible_text_on_screen_and_paper() {
    let raw = alternative("---", "<img src='cid:missing' alt='Code 4832'>");
    let opened = open_mail(raw.as_bytes(), 0);
    assert!(opened.inline.is_empty());
    let page = opened.original.expect("the HTML carries the only readable code");
    let print = print_page("Ticket", &[], Some(&page.html), &opened.body.text);
    for html in [&page.html, &print] {
        assert!(html.contains(">Code 4832<"), "{html}");
    }
}

#[test]
fn truncated_cid_gif_cannot_displace_readable_text() {
    // The 4x4 ticket GIF without the image data terminator and trailer.
    let raw = b"Content-Type: multipart/alternative; boundary=X\r\n\r\n\
                --X\r\nContent-Type: text/plain\r\n\r\nBoard at gate 12\r\n\
                --X\r\nContent-Type: multipart/related; boundary=R\r\n\r\n\
                --R\r\nContent-Type: text/html\r\n\r\n<img src='cid:ticket@example'>\r\n\
                --R\r\nContent-Type: image/gif\r\nContent-ID: <ticket@example>\r\n\
                Content-Transfer-Encoding: base64\r\n\r\n\
                R0lGODlhBAAEAIAAAAAAAP///ywAAAAABAAEAAACDQTDEAxBMAxBMATDEAU=\r\n--R--\r\n--X--\r\n";
    let opened = open_mail(raw, 0);
    assert_eq!(parse_body(raw), opened.body);
    let page = opened.original.as_ref().map(|p| p.html.as_str());
    let print = print_page("Ticket", &[], page, &opened.body.text);
    assert_eq!(opened.body.text, "Board at gate 12");
    assert!(print.contains("Board at gate 12"), "{print}");
}

#[test]
fn an_absolute_price_stops_the_strike_on_screen_and_paper() {
    let raw = "Content-Type: multipart/mixed; boundary=X\r\n\r\n\
               --X\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
               <p style='text-decoration:line-through'>€90 <span style='position:absolute;right:0'>€42</span></p>\r\n\
               --X\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
               <p><span style='position:absolute;right:0'>€18</span></p>\r\n--X--\r\n";
    let page = open_mail(raw.as_bytes(), 0).original.unwrap();
    let print = print_page("Prices", &[], Some(&page.html), "");
    for html in [&page.html, &print] {
        assert!(html.contains(r#"<p style="text-decoration:line-through">€90 "#), "{html}");
        assert!(html.contains(r#"<span style="display:inline-block">€42</span>"#), "{html}");
        assert!(html.contains("<span>€18</span>"), "{html}");
    }
}

#[test]
fn print_resolves_compact_and_spaced_negations_together() {
    let print = printed(
        r#"<style>.prijs:not(.oud){display:none}
            .prijs.actueel:not( .oud ){display:inline}</style>
            <div><span class="prijs actueel">€42</span><span class=prijs>€90</span></div>"#,
    );
    assert!(print.contains("€42") && !print.contains("€90"), "{print}");
}

#[test]
fn print_keeps_a_line_whose_top_padding_brings_its_text_inside_the_clip() {
    let print = printed(
        r#"<div style="height:0;overflow:hidden;padding-bottom:20px">
            <div style="height:16px;line-height:16px;padding-top:24px;position:relative;top:-48px">Old price</div></div>
            <div style="height:0;overflow:hidden;padding-bottom:20px">
            <div style="height:16px;line-height:16px;padding-top:24px;position:relative;top:-24px">€42</div></div>"#,
    );
    assert!(print.contains("€42") && !print.contains("Old price"), "{print}");
}

#[test]
fn a_later_inset_shorthand_resets_the_bottom_offset_of_a_flex_price() {
    let print = printed(
        r#"<div style="display:flex;align-items:flex-start;height:0;overflow:hidden;padding-bottom:20px">
            <span style="margin-top:24px;line-height:16px;position:relative;bottom:24px;inset:0">€90</span>
            <span style="margin-top:24px;line-height:16px;position:relative;top:auto;bottom:24px">€42</span></div>"#,
    );
    assert!(print.contains("€42") && !print.contains("€90"), "{print}");
}

#[test]
fn ticket_in_inches_matches_the_same_font_size_in_pixels() {
    for size in ["192px", "2in"] {
        let html = format!("<img style='font-size:192px;font:{size} Arial;width:1px;min-width:.2em' src='{PNG}'>");
        let opened = open_mail(alternative("Your ticket", &html).as_bytes(), 0);
        let page = opened.original.expect("the ticket has a minimum width of 38.4 pixels");
        let print = print_page("Ticket", &[], Some(&page.html), &opened.body.text);
        assert!(page.html.contains(PNG) && print.contains(PNG), "{size}: {print}");
    }
}

#[test]
fn missing_cid_alt_keeps_the_price_from_becoming_an_only_child() {
    let raw = alternative(
        "---",
        r#"<style>.price:only-child{display:none}</style>
            <div><img src="cid:missing" alt="Code 4832"><span class=price>€42</span></div>
            <div><span class=price>€90</span></div>"#,
    );
    let opened = open_mail(raw.as_bytes(), 0);
    let page = opened.original.expect("the HTML carries the code and current price");
    let print = print_page("Ticket", &[], Some(&page.html), &opened.body.text);
    assert!(page.html.contains(">Code 4832<") && page.html.contains(">€42<"), "{}", page.html);
    assert!(print.contains(">Code 4832<") && print.contains(">€42<") && !print.contains("€90"), "{print}");
}

#[test]
fn print_omits_a_shifted_line_when_only_its_bottom_padding_intersects_the_clip() {
    let print = printed(
        r#"<div style="height:0;overflow:hidden;padding-bottom:20px">
            <div style="height:16px;line-height:16px;padding-bottom:24px;position:relative;top:-24px">€90</div>
            </div><p>€42</p>"#,
    );
    assert!(print.contains("€42") && !print.contains("€90"), "{print}");
}

#[test]
fn print_keeps_a_second_line_that_paints_in_bottom_padding() {
    for (css, text) in [("white-space:pre-line", "Old line\n€42"), ("width:7ch;font-family:monospace", "OldLine €42")]
    {
        let print = printed(&format!(
            r#"<div style="height:0;overflow:hidden;padding-bottom:20px">
                <div style="height:16px;line-height:16px;padding-bottom:24px;position:relative;top:-16px;{css}">{text}</div>
                </div>"#,
        ));
        assert!(print.contains("€42"), "{css}: {print}");
    }
}

fn grayscale_png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    let mut writer = encoder.write_header().expect("write fixture PNG header");
    writer.write_image_data(&vec![0; (width.div_ceil(8) * height) as usize]).expect("write fixture PNG pixels");
    writer.finish().expect("finish fixture PNG");
    bytes
}

#[test]
fn cid_pngs_survive_the_shared_verification_limit_on_screen_and_paper() {
    let mut broken = grayscale_png(4, 4);
    broken.truncate(broken.len() - 12);
    check_inline_tickets(broken);
}

#[test]
fn a_broken_large_png_still_shows_its_code_after_the_verification_limit() {
    // The header can still report dimensions, but there are no image pixels to draw.
    let mut broken = grayscale_png(3500, 3500);
    broken.truncate(33);
    check_inline_tickets(broken);
}

fn check_inline_tickets(broken: Vec<u8>) {
    let mut raw = String::from(
        "Content-Type: multipart/related; boundary=R\r\n\r\n\
         --R\r\nContent-Type: text/html\r\n\r\n\
         <p>Tickets</p><p><img src='cid:first' alt='First ticket'></p>\
         <p><img src='cid:second' alt='Second ticket'></p>\
         <p><img src='cid:broken' alt='Code 4832'></p>\r\n",
    );
    let images = [("first", grayscale_png(4000, 4000)), ("second", grayscale_png(3500, 3500)), ("broken", broken)];
    for (cid, png) in images {
        raw.push_str(&format!(
            "--R\r\nContent-Type: image/png\r\nContent-ID: <{cid}>\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            STANDARD.encode(png)
        ));
    }
    raw.push_str("--R--\r\n");

    let opened = open_mail(raw.as_bytes(), 0);
    let page = opened.original.expect("the HTML carries both tickets");
    let print = print_page("Tickets", &[], Some(&page.html), &opened.body.text);
    for html in [&page.html, &print] {
        for cid in ["cid:first", "cid:second"] {
            assert!(html.contains(&format!("src=\"{}\"", picture_address(cid))), "{html}");
        }
        assert!(html.contains(">Code 4832<") && !html.contains(&picture_address("cid:broken")), "{html}");
    }
}
