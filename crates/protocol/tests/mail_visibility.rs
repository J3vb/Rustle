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

/// The words of the reading view (and of search, replies and reading aloud).
fn words(html: &str) -> String {
    let raw = format!("Content-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    open_mail(raw.as_bytes(), 0).body.text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn text_view_does_not_hide_what_a_browser_shows() {
    let cases = [
        // An inline style beats the sheet.
        "<style>.x{display:none}</style><p>Hi</p><div class=x style='display:block'>Amount due</div>",
        // A stronger or a later rule beats the hiding one.
        "<style>p{display:none} p.total{display:block}</style><div>Hi</div><p class=total>Amount due</p>",
        "<style>.x{display:none} .x{display:block}</style><p>Hi</p><div class=x>Amount due</div>",
        "<style>div{display:none!important} .x{display:block!important}</style><p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{max-height:0;overflow:hidden} .x{max-height:none}</style><p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{height:0;overflow:hidden}</style><p>Hi</p><div class=x style='overflow:visible'>Amount due</div>",
        "<style>.x{height:0;overflow:hidden;min-height:40px}</style><p>Hi</p><div class=x>Amount due</div>",
        // Mobile-first mails show their text to a wide window in a media rule.
        "<style>.x{display:none}@media (min-width:600px){.x{display:block!important}}</style>\
         <p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none}@media only screen and (min-width:1024px){.x{display:table!important}}</style>\
         <p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none}@media screen and (-webkit-min-device-pixel-ratio:0){.x{display:block}}</style>\
         <p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none}@supports (display:flex){@media screen{.x{display:flex}}}</style>\
         <p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none}</style><style media='(min-width:1024px)'>.x{display:block}</style>\
         <p>Hi</p><div class=x>Amount due</div>",
        // A rule with a selector this view does not follow may still show the element.
        "<style>.x{display:none} .x:not(.gone){display:block}</style><p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none} body [class~=x]{display:block}</style><p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none} p + div.x:first-of-type, a:bogus(1){display:block}</style>\
         <p>Hi</p><div class=x>Amount due</div>",
        "<style>.x{display:none} .sm\\:block{display:block}</style><p>Hi</p><div class='x sm:block'>Amount due</div>",
        // A browser closes what the end of a sheet leaves open.
        "<style>.x{display:none}@media screen{.x{display:block}</style><p>Hi</p><div class=x>Amount due</div>",
        // Two ids on one element cannot both be true.
        "<style>#no#x{display:none}</style><p>Hi</p><div id=x>Amount due</div>",
        // A browser does not read a sheet that is not CSS.
        "<style type='text/plain'>p.t{display:none}</style><p>Hi</p><p class=t>Amount due</p>",
    ];
    for html in cases {
        assert_eq!(words(html), "Hi Amount due", "{html}");
    }
}

#[test]
fn text_view_still_hides_what_a_browser_hides() {
    let cases = [
        "<style>.x{display:block} .x{display:none}</style>",
        "<style>div.x{display:none} .x{display:block}</style>",
        "<style>.x{display:none!important}</style><style>.x{display:block}</style>",
        "<style type='TEXT/CSS'>.x{display:none}</style>",
        "<style type=''>.x{display:none}</style>",
        "<style>.x{max-height:0;overflow:hidden}</style>",
        // Rules that show only on a phone, on paper, in the dark or on a pointer over them.
        "<style>.x{display:none}@media (max-width:600px){.x{display:block!important}}</style>",
        "<style>.x{display:none}@media only screen and (max-device-width:480px){.x{display:block!important}}</style>",
        "<style>.x{display:none}@media print{.x{display:block}}</style>",
        "<style>.x{display:none}@media (prefers-color-scheme:dark){.x{display:block!important}}</style>",
        "<style>.x{display:none} .x:hover{display:block} div:active.x{display:block} .x::before{display:block}</style>",
        "<style>.x{display:none} .y{display:block} #z .x{display:block}</style>",
    ];
    for style in cases {
        let html = format!("{style}<p>Hi</p><div class=x>Preview text</div>");
        assert_eq!(words(&html), "Hi", "{html}");
    }
    let inline = "<style>.x{display:block!important}</style><p>Hi</p><p style='display:none!important'>Gone</p>";
    assert_eq!(words(inline), "Hi");
}

#[test]
fn text_view_keeps_table_footers_captions_and_loose_list_text() {
    // The text converter drops all of these without a word.
    for (html, expected) in [
        ("<table><tr><td>Hi</td></tr><tfoot><tr><td>Total 900</td></tr></tfoot></table>", "Hi Total 900"),
        ("<table><caption>Invoice 7</caption><tr><td>Hi</td></tr></table>", "Invoice 7 Hi"),
        ("<table><caption>Invoice 7</caption></table>", "Invoice 7"),
        ("<dl><div><dt>Total</dt><dd>900</dd></div></dl>", "Total 900"),
        ("<ol><ol><li>Total 900</li></ol></ol>", "1. Total 900"),
        ("<ol><div>Total 900</div></ol>", "Total 900"),
        ("<ol>Total 900<li>Hi</li></ol>", "Total 900 Hi"),
    ] {
        assert_eq!(words(html).replace('*', ""), expected, "{html}");
    }
    let hidden = "<style>caption,tfoot{display:none}</style>\
                  <table><caption>Cap</caption><tr><td>Hi</td></tr><tfoot><tr><td>Foot</td></tr></tfoot></table>";
    assert_eq!(words(hidden), "Hi");
    assert_eq!(words("<ol> <li>a</li> <!-- b --> <p></p> <li>c</li> </ol>"), "1. a 2. c", "numbers stay");
}

/// Review 23 Dec 2026 (PROTOCOL-R2-3): short table rows were joined before the hidden parts
/// were taken out, so text could move into a cell the mail hides, or out of a hidden block.
#[test]
fn joining_a_row_neither_hides_shown_text_nor_shows_hidden_text() {
    for html in [
        "<style>#h{display:none}</style><p>Hi</p><table><tr><td id=h>x</td><td>AMOUNT</td></tr></table>",
        "<style>td[class=\"hide\"]{display:none}</style><p>Hi</p><table><tr><td class=hide>x</td><td>AMOUNT</td></tr></table>",
        "<style>th{display:none}</style><p>Hi</p><table><tr><th>x</th><td>AMOUNT</td></tr></table>",
        "<style>#h{display:none}</style><p>Hi</p><table><tr><td><div id=h>x</div></td><td>AMOUNT</td></tr></table>",
        "<style>#h{display:none}</style><p>Hi</p><table><tr><td><div id=h>x</div>AMOUNT</td><td> </td></tr></table>",
        "<style>td div{display:none}</style><table><tr><td>Hi</td><td>AMOUNT<div>x</div></td></tr></table>",
    ] {
        assert_eq!(words(html), "Hi AMOUNT", "{html}");
    }
    // A class the sheet hides may be for one screen size only: such a row is not joined.
    let html = "<style>.x{display:none}</style><table><tr><td class=x>no</td><td>Hi</td><td>AMOUNT</td></tr></table>\
                <table><tr><td><div class=x>no</div>Soup</td><td>Bread</td></tr></table>";
    let raw = format!("Subject: x\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    let lines: Vec<_> = open_mail(raw.as_bytes(), 0).body.text.lines().map(|l| l.trim().to_string()).collect();
    let lines: Vec<_> = lines.iter().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines, ["Hi", "AMOUNT", "Soup", "Bread"]);
}

/// Review 23 Dec 2026 (PROTOCOL-R2-2): no height with the overflow cut off takes nothing
/// away where a browser ignores the height, or where padding keeps the box open.
#[test]
fn zero_height_that_a_browser_ignores_hides_nothing() {
    for html in [
        "<p>Hi</p><span style='max-height:0;overflow:hidden'>AMOUNT</span>",
        "<p>Hi</p><a style='height:0;overflow:hidden'>AMOUNT</a>",
        "<p>Hi</p><b style='height:0;overflow:hidden'>AMOUNT</b>",
        "<p>Hi</p><o:p style='height:0;overflow:hidden'>AMOUNT</o:p>",
        "<p>Hi</p><table style='height:0;overflow:hidden'><tr><td>AMOUNT</td></tr></table>",
        "<p>Hi</p><table><tr style='max-height:0;overflow:hidden'><td>AMOUNT</td></tr></table>",
        "<p>Hi</p><table><tr><td style='height:0;overflow:hidden'>AMOUNT</td></tr></table>",
        "<p>Hi</p><div style='display:inline;height:0;overflow:hidden'>AMOUNT</div>",
        "<p>Hi</p><div style='display:contents;height:0;overflow:hidden'>AMOUNT</div>",
        "<p>Hi</p><div style='display:table;height:0;overflow:hidden'>AMOUNT</div>",
        "<p>Hi</p><div style='height:0;padding-bottom:60px;overflow:hidden'>AMOUNT</div>",
        "<p>Hi</p><div style='height:0;padding-top:56.25%;overflow:hidden'>AMOUNT</div>",
        "<p>Hi</p><div style='max-height:0;padding:10px 0;overflow:hidden'>AMOUNT</div>",
        "<p>Hi</p><div style='max-height:0;padding:0 0 1em;overflow:hidden'>AMOUNT</div>",
        "<style>.x{height:0;overflow:hidden} .x{display:inline}</style><p>Hi</p><div class=x>AMOUNT</div>",
        "<style>.x{height:0;overflow:hidden;padding:20px}</style><p>Hi</p><div class=x>AMOUNT</div>",
    ] {
        assert_eq!(words(html).replace('*', ""), "Hi AMOUNT", "{html}");
    }
    for html in [
        "<p>Hi</p><div style='max-height:0;overflow:hidden'>Gone</div>",
        "<p>Hi</p><div style='height:0;padding:0;overflow:hidden'>Gone</div>",
        "<p>Hi</p><div style='height:0;padding:0 24px;overflow:hidden'>Gone</div>",
        "<p>Hi</p><div style='height:0;padding:0px 5px 0 5px;padding-left:9px;overflow:hidden'>Gone</div>",
        "<p>Hi</p><div style='padding:9px;padding:0;height:0;overflow:hidden'>Gone</div>",
        "<p>Hi</p><span style='display:block;max-height:0;overflow:hidden'>Gone</span>",
        "<p>Hi</p><span style='display:inline-block;height:0;overflow:hidden'>Gone</span>",
        "<p>Hi</p><table style='display:block;height:0;overflow:hidden'><tr><td>Gone</td></tr></table>",
        "<style>a{display:block} .x{max-height:0;overflow:hidden}</style><p>Hi</p><a class=x>Gone</a>",
    ] {
        assert_eq!(words(html), "Hi", "{html}");
    }
}
