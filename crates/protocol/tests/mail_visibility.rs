//! What a reader can still see once mail styles and unusable pictures are gone.

use rustle_protocol::mime::{open_mail, parse_body};
use rustle_protocol::original::{print_page, safe_page};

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

#[test]
fn ticket_minimum_width_uses_the_font_shorthand() {
    const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAMElEQVR4\
                       nO3OsQ0AAAjDsJ7O5+UKFIYM3p1O+lnogEGDdMCgQTpg0CAdMGiQDhi8toT2yioiEGpUAAAAAElFTkSuQmCC";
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
