//! Tests for HTML mail sanitization, CSS filtering, link extraction, and print pages.

use super::*;

fn body(page: &str) -> &str {
    let from = page.find("<body").unwrap();
    &page[from..page.find("</body>").unwrap()]
}

#[test]
fn the_look_of_the_mail_is_kept() {
    let html = "<html><head><style>.big { font-size: 30px; color: #f80 }</style></head>\
                <body bgcolor=\"#111111\"><table width=\"600\" style=\"margin:auto\"><tr>\
                <td class=\"big\"><b>Your order</b> is <a href=\"https://example.com/track\">on its way</a></td>\
                </tr></table></body></html>";
    let (page, pictures) = safe_page(html);
    assert!(page.starts_with(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" \
         content=\"default-src 'none'; img-src 'self' data:;"
    ));
    assert!(page.contains("<style>.big { font-size: 30px; color: #f80 }</style>"), "{page}");
    assert_eq!(
        body(&page),
        "<body bgcolor=\"#111111\"><table width=\"600\" style=\"margin:auto\"><tbody><tr>\
         <td class=\"big\"><b>Your order</b> is <a href=\"https://example.com/track\">on its way</a></td>\
         </tr></tbody></table>"
    );
    assert!(pictures.is_empty());
    // Our base style stands before the mail's, so the mail's wins.
    assert!(page.find("html{background:#fff").unwrap() < page.find(".big {").unwrap());
}

#[test]
fn nothing_in_the_page_can_run_or_load_by_itself() {
    let html = "<html><head><meta http-equiv=\"refresh\" content=\"0;url=https://evil.example\">\
        <meta charset=\"iso-8859-1\"><base href=\"https://evil.example/\">\
        <link rel=\"stylesheet\" href=\"https://evil.example/a.css\"><script>alert(1)</script>\
        <style>@import url('https://evil.example/c.css'); body{background:url(https://evil.example/b.png)} p{color:#222}</style></head>\
        <body onload=\"alert(2)\"><!--[if mso]><p>for another program</p><![endif]-->\
        <p onclick=\"alert(3)\" style=\"color:red\">Hello</p>\
        <a href=\" JavaScript:alert(4)\" ping=\"https://evil.example/p\">x</a>\
        <iframe src=\"https://evil.example\" srcdoc=\"<script>alert(7)</script>\"></iframe><object data=\"x\"></object><embed src=\"x\">\
        <svg><script>alert(5)</script><circle r=\"4\" onmouseover=\"alert(6)\"></circle></svg>\
        <form action=\"https://evil.example/f\"><button formaction=\"https://evil.example/g\">Go</button><input type=\"image\" src=\"https://evil.example/i.png\"></form>\
        <video poster=\"https://evil.example/v.png\" src=\"https://evil.example/v.mp4\"></video>\
        </body></html>";
    let (page, pictures) = safe_page(html);
    let lower = page.to_ascii_lowercase();
    for gone in [
        "<script",
        "alert(",
        "refresh",
        "iso-8859",
        "<base",
        "<link",
        "<iframe",
        "<object",
        "<embed",
        "onload",
        "onclick",
        "onmouseover",
        "javascript:",
        "ping=",
        "srcdoc",
        "formaction",
        "@import",
        "for another program",
        "evil.example/f",
        "evil.example/g",
        "evil.example/b.png",
        "evil.example/c.css",
        "evil.example/i.png",
        "evil.example/v.",
        "evil.example/a.css",
    ] {
        assert!(!lower.contains(gone), "{gone} is still in the page: {page}");
    }
    assert!(page.contains("p{color:#222}"), "safe CSS stays: {page}");
    assert!(page.contains("<p style=\"color:red\">Hello</p>"), "the text and its style stay: {page}");
    assert!(page.contains("<circle r=\"4\"></circle>"));
    assert!(pictures.is_empty(), "only <img> pictures are asked for: {pictures:?}");
    assert_eq!(page.matches("charset").count(), 1, "only our own charset line");
}

#[test]
fn the_mail_brings_no_hover_text_of_its_own() {
    let html = "<p><a href=\"https://t.example/r/?id=1\" title=\"Get started\">\
        <img src=\"cid:btn\" TITLE=\"Logo\"></a> <abbr title=\"x\">BE</abbr>\
        <svg><title>Fake hover</title><circle r=\"4\"></circle></svg></p>";
    let (page, _) = safe_page(html);
    assert!(!page.to_ascii_lowercase().contains("title="), "{page}");
    assert!(!page.contains("Fake hover"), "SVG <title> tooltip stripped: {page}");
    assert!(page.contains("href=\"https://t.example/r/?id=1\""), "the link stays: {page}");
}

#[test]
fn pictures_are_asked_from_the_app_and_never_from_the_web() {
    let html = "<p><img src=\" https://img.example/a.png?x=1&y=é \" srcset=\"https://img.example/a2.png 2x\" width=\"40\">\
        <img src=\"cid:logo@shop\"><img src=\"https://img.example/a.png?x=1&y=é\">\
        <img src=\"data:image/png;base64,AAAA\"><img src=\"file:///c:/secret.png\"><img src=\"//img.example/b.png\"></p>";
    let (page, pictures) = safe_page(html);
    assert_eq!(pictures, vec!["https://img.example/a.png?x=1&y=é", "cid:logo@shop"]);
    assert!(!page.contains("//img.example"), "no web address is left on a picture: {page}");
    assert!(!page.contains("srcset") && !page.contains("secret.png"));
    assert!(page.contains("src=\"data:image/png;base64,AAAA\""));
    assert!(page.contains("width=\"40\""));
    // What the web view asks for leads back to the address in the mail.
    let asked = "/pic?src=https%3A%2F%2Fimg.example%2Fa.png%3Fx%3D1%26y%3D%C3%A9";
    assert!(page.contains(&format!("src=\"{asked}\"")), "{page}");
    assert_eq!(picture_asked(asked).as_deref(), Some("https://img.example/a.png?x=1&y=é"));
    for src in ["cid:logo@shop", "https://x.example/a b.png?q=100%&r=/?#", "https://x.example/ü.png"] {
        assert_eq!(picture_asked(&picture_address(src)).as_deref(), Some(src));
    }
    assert_eq!(picture_asked("/pic?v=3&src=cid%3Aone").as_deref(), Some("cid:one"));
    for other in ["/", "/mail?v=2", "/pic", "/pic?src=", "/other?src=cid%3Aone"] {
        assert_eq!(picture_asked(other), None, "{other}");
    }
}

#[test]
fn tracking_pixels_and_hidden_pictures_are_never_asked_for() {
    let html = "<p><img src=\"https://img.example/logo.png\" width=\"120\" height=\"40\">\
        <img src=\"https://track.example/open?id=1&amp;u=2\" width=\"1\" height=\"1\">\
        <img src=\"https://track.example/b.gif\" style=\"display: none\">\
        <img src=\"https://track.example/c.gif\" style=\"width: 1px; height:1px\">\
        <img src=\"https://track.example/d.gif\" style=\"/*x*/display:none\">\
        <img src=\"https://track.example/e.gif\" hidden>\
        <img src=\"https://track.example/f.gif\" style=\"opacity: 0\">\
        <img src=\"https://track.example/g.gif\" style=\"max-width: 1px\">\
        <div style=\"display:none\"><img src=\"https://track.example/h.gif\"></div>\
        <img src=\"https://img.example/wide.png\" style=\"max-width:100%;width:300px;opacity:0.9\"></p>";
    let (page, pictures) = safe_page(html);
    assert_eq!(pictures, vec!["https://img.example/logo.png", "https://img.example/wide.png"]);
    assert!(page.contains("width=\"1\" height=\"1\"") && !page.contains("//track.example"), "{page}");
    let hidden = image_info(&crate::bounded::dom(html)).hidden;
    for url in [
        "https://track.example/open?id=1&u=2",
        "https://track.example/b.gif",
        "https://track.example/c.gif",
        "https://track.example/d.gif",
        "https://track.example/e.gif",
        "https://track.example/f.gif",
        "https://track.example/g.gif",
        "https://track.example/h.gif",
    ] {
        assert!(hidden.contains(url), "{url} should be hidden: {hidden:?}");
    }
    assert!(!hidden.contains("https://img.example/logo.png"));
    assert!(!hidden.contains("https://img.example/wide.png"));
}

#[test]
fn the_second_lock_allows_no_address_on_the_web() {
    assert!(CONTENT_SECURITY_POLICY.starts_with("default-src 'none'"));
    assert!(!CONTENT_SECURITY_POLICY.contains("http") && !CONTENT_SECURITY_POLICY.contains('*'));
    assert!(CONTENT_SECURITY_POLICY.contains("script-src 'none'"));
}

#[test]
fn only_web_and_mail_links_are_handed_on() {
    assert_eq!(link_to_open(" https://example.com/a?b=1 "), Some("https://example.com/a?b=1"));
    assert_eq!(link_to_open("HTTP://example.com"), Some("HTTP://example.com"));
    assert_eq!(link_to_open("mailto:anna@example.com"), Some("mailto:anna@example.com"));
    for no in ["javascript:alert(1)", "file:///c:/windows", "about:blank", "ms-settings:", "data:text/html,x", ""] {
        assert_eq!(link_to_open(no), None, "{no}");
    }
}

#[test]
fn broken_html_still_gives_a_page() {
    let (page, _) = safe_page("<td>loose cell <b>bold <i>never closed");
    assert!(page.contains("loose cell <b>bold <i>never closed</i></b>"), "{page}");
    let (page, _) = safe_page("");
    assert!(page.contains("<body></body>"));
}

#[test]
fn link_texts_are_found_by_the_address_a_click_hands_over() {
    let (page, _) = safe_page(
        "<p><a href=\"HTTPS://Bank.be.evil.net\"> www.bank.be </a> and \
         <a href=\"https://bank.be.evil.net/\"><b>Log</b> in</a> and <a href=\"https://other.example/\">x</a> \
         <a href=\"https://bank.be.evil.net/\"><img src=\"cid:x\"></a></p>",
    );
    assert_eq!(link_texts(&page, "https://bank.be.evil.net/"), vec!["www.bank.be", "Log in"]);
    assert!(link_texts(&page, "https://nowhere.example/").is_empty());
    assert!(link_texts(&page, "not an address").is_empty());
}

#[test]
fn a_darkened_page_gets_one_style_before_anything_of_the_mail() {
    let mail = "<html><head><style>/*</head><style>*/ body{background:#fff;content:\"</head><style>\"}</style></head><body>Hi</body></html>";
    let (page, _) = safe_page(mail);
    let dark = darkened(&page);
    assert_eq!(dark.matches("rustle-dark").count(), 1);
    let ours = dark.find("rustle-dark").unwrap();
    assert!(ours < dark.find("body{background:#fff").unwrap(), "the mail's text cannot come before it");
    assert!(dark.ends_with("<body>Hi</body></html>"), "{dark}");
    assert_eq!(dark.replace(DARK_STYLE, ""), page, "nothing else changes");
    assert!(DARK_STYLE.contains("html:root:root{"), "beats plain html selector specificity");
    assert!(DARK_STYLE.contains(") :is(img,video,picture,") && DARK_STYLE.contains("){filter:none!important}"));
}

#[test]
fn svg_data_uris_inline_styles_css_escapes_and_svg_hrefs_are_stripped() {
    let html = "<html><head><style>\
        @\\69mport url('https://evil.example/a.css');\
        a{background:\\75rl(\"\\68ttps://evil.example/b.png\");\
        background-image:image-set(url('https://evil.example/c.png') 1x);\
        mask:url(data:image/svg+xml;base64,PHN2Zz4=)}\
        </style></head>\
        <body background=\"https://evil.example/bg.png\">\
        <div style=\"background-image:url(https://evil.example/inline.png);color:blue\">Hi</div>\
        <img src=\"data:image/svg+xml;base64,PHN2Zz4=\">\
        <svg><image href=\"https://evil.example/svg.png\" xlink:href=\"https://evil.example/svg2.png\"/></svg>\
        </body></html>";
    let (page, pictures) = safe_page(html);
    let lower = page.to_ascii_lowercase();
    for bad in ["evil.example", "data:image/svg", "background=", "@import", "image-set("] {
        assert!(!lower.contains(bad), "{bad} remained in {page}");
    }
    assert!(lower.contains("color:blue"), "safe inline style stays: {page}");
    assert!(pictures.is_empty());
}

#[test]
fn the_colours_and_shapes_of_a_drawing_load_nothing_from_outside() {
    let html = "<svg><rect fill=\"url(#g)\" stroke=\"rgb(1, 2, 3)\" filter=\"url(https://evil.example/f#x)\" \
        mask=\"u\\72l('https://evil.example/m')\" cursor=\"url(https://evil.example/c),auto\" \
        marker-end=\"url(//evil.example/e)\" clip-path=\"circle(5px)\" d=\"(1)\"/></svg>";
    let (page, _) = safe_page(html);
    assert!(!page.contains("evil.example"), "{page}");
    for kept in ["fill=\"url(#g)\"", "stroke=\"rgb(1, 2, 3)\"", "clip-path=\"circle(5px)\"", "filter=\"none\""] {
        assert!(page.contains(kept), "{kept}: {page}");
    }
}

#[test]
fn style_css_escapes_cannot_break_out_of_style_tag_or_bypass_with_newline_quote() {
    // Critical mXSS check: CSS hex escapes \3c /style\3e must never decode to </style>.
    let mxss = "<style>\\3c /style\\3e \\3c meta http-equiv=\"refresh\" content=\"0;url=https://evil.example\"\\3e \
        \\3c a href=\"https://evil.example\" title=\"bank.be\"\\3e bank.be\\3c /a\\3e</style><p>hi</p>";
    let (page, _) = safe_page(mxss);
    assert_eq!(page.matches("</style>").count(), 2, "only base style and one mail style: {page}");
    assert!(!page.to_ascii_lowercase().contains("<meta http-equiv=\"refresh\""), "{page}");
    assert!(!page.to_ascii_lowercase().contains("<a href="), "{page}");

    // Unclosed CSS quote terminated by newline (<bad-string-token>) must not disable CSS scanning.
    let bad_string = "<style>a{content:\"\n} b{background:\\75rl(data:image/svg+xml;base64,PHN2Zz4=);}\n\
        c{background:url(DATA:image/png;base64,AAAA);position:fixed;top:0}</style>";
    let (page, _) = safe_page(bad_string);
    let lower = page.to_ascii_lowercase();
    assert!(!lower.contains("data:image/svg"), "bad-string bypass blocked: {page}");
    assert!(lower.contains("data:image/png;base64,aaaa"), "uppercase safe raster data URI kept: {page}");
    assert!(!lower.contains("position:fixed"), "position:fixed neutralized: {page}");
    assert!(lower.contains("position: relative"), "rewritten to relative: {page}");
}

#[test]
fn download_attribute_data_href_feimage_and_svg_smil_are_blocked() {
    let html = "<a href=\"data:image/png;base64,AAAA\" download=\"invoice.hta\">Get</a>\
        <a href=\"https://example.com/file\" download=\"x.exe\">OkLink</a>\
        <svg><filter><feImage href=\"data:image/svg+xml;base64,PHN2Zz4=\"/></filter>\
        <a href=\"https://bank.be\"><set attributeName=\"href\" to=\"https://evil.example\" begin=\"0s\"/>\
        <animate attributeName=\"href\" to=\"https://evil.example\"/>\
        <foreignObject><p>hidden</p></foreignObject><text>bank.be</text></a></svg>";
    let (page, _) = safe_page(html);
    let lower = page.to_ascii_lowercase();
    for bad in ["download=", "data:image/png", "data:image/svg", "<set", "<animate", "<foreignobject", "evil.example"] {
        assert!(!lower.contains(bad), "{bad} remained in {page}");
    }
    assert!(lower.contains("href=\"https://example.com/file\""), "safe http href stays: {page}");
}

#[test]
fn deeply_nested_links_and_area_alt_do_not_overflow_and_preserve_text() {
    let page_of = |depth: usize| {
        format!(
            "<a href=\"https://evil.example/\">{}www.bank.be{}</a>\
             <a href=\"https://evil2.example/\"><img src=\"cid:x\" alt=\"bank.be\"></a>\
             <map><area href=\"https://evil3.example/\" alt=\"login.bank.be\"></map>",
            "<span>".repeat(depth),
            "</span>".repeat(depth)
        )
    };
    // Deep, but within what a page may be (see `bounded`): everything is read.
    let (_, _, links) = safe_page_with_links(&page_of(400));
    assert_eq!(links.get("https://evil.example/").map(Vec::as_slice), Some(&["www.bank.be".to_string()][..]));
    assert_eq!(links.get("https://evil2.example/").map(Vec::as_slice), Some(&["bank.be".to_string()][..]));
    assert_eq!(links.get("https://evil3.example/").map(Vec::as_slice), Some(&["login.bank.be".to_string()][..]));
    // Deeper than a page may be: the reading stops there. What comes after is not in the
    // page, so it is not in the list of links either.
    let (page, _, links) = safe_page_with_links(&page_of(5_000));
    assert!(links.contains_key("https://evil.example/"));
    assert!(!links.contains_key("https://evil2.example/") && !page.contains("evil2.example"), "{links:?}");
}

#[test]
fn the_print_page_has_the_header_on_top_and_escapes_what_the_mail_says() {
    let header = [("From", "Eve <eve@example.com>".to_string()), ("Cc", String::new())];
    let (page, _) = safe_page("<html><body bgcolor=\"#fff\"><p>Hi</p><img src=\"cid:logo\"></body></html>");
    let printed = print_page("<script>x</script>", &header, Some(&page), "");
    let head = printed.find("rustle-print-head\"><h1>").expect("header in the body");
    assert!(printed.find("<body").unwrap() < head && head < printed.find("<p>Hi</p>").unwrap());
    assert!(printed.contains("&lt;script&gt;x&lt;/script&gt;") && !printed.contains("<script>"));
    assert!(printed.contains("Eve &lt;eve@example.com&gt;"));
    assert!(!printed.contains("Cc"), "empty lines are left out");
    assert!(printed.contains(CONTENT_SECURITY_POLICY), "the page keeps its lock");
    assert!(printed.contains(&format!("<img src=\"{}\">", picture_address("cid:logo"))), "pictures stay");

    let text = print_page("Plan", &header, None, "a <b> & \"c\"\n> quoted");
    assert!(text.contains("a &lt;b&gt; &amp; &quot;c&quot;\n&gt; quoted"));
    assert!(text.contains(CONTENT_SECURITY_POLICY));
}

/// Review: the mail's own styles could hide the printed header and draw a false one.
#[test]
fn the_mail_cannot_hide_or_restyle_the_printed_header() {
    let mail = "<html><head><style>.rustle-print-head{display:none} /* <body> */</style></head>\
        <body><div class=\"rustle-print-head\">Hidden fake</div>\
        <div class=\"fake\" style=\"position:fixed;top:0\" id=\"x\">From: bank</div></body></html>";
    let (page, _) = safe_page(mail);
    let printed = print_page("Real", &[("From", "eve@example.com".into())], Some(&page), "");
    assert!(!printed.contains("display:none") && !printed.contains("position:fixed"), "{printed}");
    assert_eq!(printed.matches("rustle-print-head").count(), 4, "only our own uses: {printed}");
    assert!(!printed.contains("Hidden fake"));
    let ours = printed.find("<h1>Real</h1>").unwrap();
    assert!(ours < printed.find("From: bank").unwrap(), "our header comes first");
}

#[test]
fn an_escaped_quote_or_slash_outside_a_string_does_not_switch_off_the_css_checks() {
    for prefix in ["--x:\\\";", "--x:\\';", "--x:\\/;"] {
        let html = format!(
            "<style>a{{{prefix}position:\\66ixed;top:0;background:\\75rl(data:image/svg+xml;base64,PHN2Zz4=)}}</style>\
             <p style=\"--y:\\';position:\\66ixed\">y</p><p style='--z:\\\";position:\\66ixed'>z</p>"
        );
        let (page, _) = safe_page(&html);
        let lower = page.to_ascii_lowercase();
        assert!(!lower.contains("\\66ixed") && !lower.contains("position:fixed"), "{prefix}: {page}");
        assert!(!lower.contains("data:image/svg"), "{prefix}: {page}");
    }
    let html = "<p><img src=\"https://track.example/a.gif\" style=\"--a:\\';\\64isplay:none\">\
        <img src=\"https://track.example/b.gif\" style=\"--a:\\';width:\\31px;height:1px\"></p>";
    let (_, pictures) = safe_page(html);
    assert!(pictures.is_empty(), "{pictures:?}");
}

#[test]
fn mathml_links_are_taken_out_and_an_svg_link_is_checked_where_it_goes() {
    let html =
        "<p><math href=\"https://evil.example/\"><mtext href=\"https://evil.example/\">www.bank.be</mtext></math></p>";
    let (page, _) = safe_page(html);
    assert!(!page.contains("evil.example"), "{page}");

    let svg =
        "<svg><a xlink:href=\"https://www.bank.be/\" href=\"https://evil.example/\"><text>www.bank.be</text></a></svg>";
    let (page, _, links) = safe_page_with_links(svg);
    assert!(!page.contains("https://www.bank.be/"), "only the address the browser follows stays: {page}");
    assert_eq!(links.get("https://evil.example/").map(Vec::as_slice), Some(&["www.bank.be".to_string()][..]));
    assert!(!links.contains_key("https://www.bank.be/"), "{links:?}");
}

#[test]
fn icon_data_pictures_are_dropped_like_the_web_view_does() {
    // The web view refuses icons, so the page must not keep them either (audit L3).
    let (page, _) =
        safe_page("<p><img src=\"data:image/x-icon;base64,AAAB\"><img src=\"data:image/gif;base64,R0lG\"></p>");
    assert!(!page.contains("x-icon"), "{page}");
    assert!(page.contains("src=\"data:image/gif;base64,R0lG\""), "{page}");
}

#[test]
fn the_print_page_omits_hidden_newsletter_subtrees_before_stripping_styles() {
    let html = r#"<div style="DISPLAY: none !important"><strong>preheader</strong></div>
        <span hidden>duplicate</span><p style="visibility: hidden">secret</p><p>visible</p>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    for hidden in ["preheader", "duplicate", "secret"] {
        assert!(!printed.contains(hidden));
    }
    assert!(printed.contains("<p>visible</p>"));
}

#[test]
fn print_checks_simple_class_and_id_rules_before_removing_sender_css() {
    let html = r#"<style type="text/css">.preview, #mobile { DISPLAY: none !important; color: red }</style>
        <div class="other preview"><strong>teaser</strong></div>
        <div id="mobile"><img src="cid:duplicate">mobile copy</div>
        <p class="preview-long">desktop copy</p><p class="Preview">different case</p>"#;
    let (page, _) = safe_page(html);
    assert!(page.contains(".preview, #mobile") && page.contains("teaser") && page.contains("mobile copy"));
    let printed = print_page("Test", &[], Some(&page), "");
    for omitted in ["teaser", "mobile copy", "duplicate", "preview", "color: red"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
    assert!(printed.contains("<p>desktop copy</p>") && printed.contains("<p>different case</p>"));
}

#[test]
fn print_preserves_content_when_display_rules_might_be_overridden() {
    for html in [
        r#"<style>.x{display:none}</style><p class="x" style="display:block">keep</p>"#,
        r#"<style>.x{display:none}#y{display:block}</style><p class="x" id="y">keep</p>"#,
        r#"<style>.x{display:none;display:block}</style><p class="x">keep</p>"#,
        r#"<style>.x{display:none}</style><style>p.x{display:block}</style><p class="x">keep</p>"#,
        r#"<style media="screen">.x{display:none}</style><p class="x">keep</p>"#,
        r#"<style>.x{display:none}@media print{.x{display:block}}</style><p class="x">keep</p>"#,
        r#"<style>.x{content:';display:none;'}</style><p class="x">keep</p>"#,
    ] {
        let (page, _) = safe_page(html);
        let printed = print_page("Test", &[], Some(&page), "");
        assert!(printed.contains("<p>keep</p>"), "{html}");
    }
}

#[test]
fn print_resolves_conflicting_inline_visibility_in_order_and_by_importance() {
    for style in [
        "display:none;display:block",
        "visibility:hidden;VISIBILITY:visible",
        "opacity:0;opacity:1",
        "display:block !important; display:none",
        "display:none !important;display:block ! important",
        "display:none;all:initial",
        "--note:';display:none;';color:green",
        "--display:none;color:green",
    ] {
        let html = format!(r#"<p style="{style}">Amount due</p>"#);
        let (page, _) = safe_page(&html);
        let printed = print_page("Test", &[], Some(&page), "");
        assert!(printed.contains("<p>Amount due</p>"), "{style}: {printed}");
    }
    for style in [
        "display:block;display:none",
        "display:none !important;display:block",
        "opacity:1;opacity:0%",
        "display:none;display:block;visibility:hidden",
        "font-family:'Some Font';background:rgb(1,2,3);display:none",
    ] {
        let html = format!(r#"<p style="{style}">preview only</p>"#);
        let (page, _) = safe_page(&html);
        let printed = print_page("Test", &[], Some(&page), "");
        assert!(!printed.contains("preview only"), "{style}: {printed}");
    }
}

#[test]
fn print_applies_newsletter_visibility_without_copying_sender_styles() {
    let html = r#"<style>
        .letter { color:rgb(4,5,6); font-family:"Example" }
        .letter p.preview { display:none !important }
        .phone { display:none }
        @media only screen and (max-width:480px) { .phone { display:block } }
        @media print { .paperless { visibility:hidden } }
        #teaser { opacity:0 }
        .amount { display:none }
    </style>
    <style>.amount { display:table-cell }</style>
    <div class="letter"><p class="preview" style="display:block">Hidden preview</p>
        <p class="phone">Mobile duplicate</p><p id="teaser">Extra teaser</p>
        <p class="paperless">Screen only</p><p class="amount">Amount due</p></div>
    <p class="preview">Other preview</p>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Invoice", &[], Some(&page), "");
    for hidden in ["Hidden preview", "Mobile duplicate", "Extra teaser", "Screen only", "Example", ".letter"] {
        assert!(!printed.contains(hidden), "{printed}");
    }
    assert!(printed.contains("<p>Amount due</p>"));
    assert!(printed.contains("<p>Other preview</p>"));
}

#[test]
fn print_keeps_a_visible_child_inside_a_visibility_hidden_container() {
    let html = r#"<div style="visibility:hidden">teaser
        <span>duplicate</span><strong style="visibility:visible">Total</strong>
        <img src="cid:hidden-preview"></div>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    assert!(printed.contains("<strong>Total</strong>"), "{printed}");
    for omitted in ["teaser", "duplicate", "hidden-preview"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
}

#[test]
fn print_resolves_direct_child_rules_without_hiding_grandchildren() {
    for selector in ["div > .x", "div>.x", "div> .x", "div >.x"] {
        let html = format!(
            r#"<style>{selector} {{ display:none }}</style>
            <div><p class="x">Hidden teaser</p><section><p class="x">Grandchild</p></section>
            <p class="x" style="display:block">Inline</p></div>"#
        );
        let (page, _) = safe_page(&html);
        let printed = print_page("Test", &[], Some(&page), "");
        assert!(!printed.contains("Hidden teaser"), "{selector}");
        assert!(printed.contains("<p>Grandchild</p>") && printed.contains("<p>Inline</p>"), "{selector}");
    }
}

#[test]
fn print_honours_a_more_specific_child_rule_that_restores_the_amount() {
    let html = r#"<style>.x{display:none} div > .x{display:block}
        .letter > section p > .preview {display:none!important}
        div >> .other, > .other, .other > {display:none}
        </style>
        <div class="letter"><p class="x">Amount due</p><p class="other">Visible text</p>
        <section><section><p><span class="preview" style="display:block">Hidden extra</span></p></section></section>
        </div><p class="x">Outside</p>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    assert!(printed.contains("<p>Amount due</p>") && printed.contains("<p>Visible text</p>"));
    for hidden in ["Outside", "Hidden extra", ".letter", "display:block"] {
        assert!(!printed.contains(hidden), "{printed}");
    }
}

#[test]
fn print_counts_the_first_element_before_removing_hidden_siblings() {
    let html = r#"<style>div > .x{display:none} div > .x:first-child{display:block}</style>
        <div>Invoice total: <p class="x">€42</p><p class="x">Duplicate</p></div>
        <div><i hidden>Preview</i><p class="x">Second</p></div>
        <div><i style="display:none">Preview</i><p class="x">Later</p></div>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    assert!(printed.contains("Invoice total: <p>€42</p>"), "{printed}");
    for omitted in ["Duplicate", "Preview", "Second", "Later", ":first-child"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
}

#[test]
fn print_gives_first_child_class_specificity_even_on_ancestors() {
    let html = r#"<style>
        section:FIRST-CHILD > .x{display:block}
        section > p.x{display:none}
        #extra{display:none}
        </style>
        <div><section><p class="x">Total</p><p class="x" id="extra">Extra</p></section>
        <section><p class="x">Duplicate</p></section></div>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    assert!(printed.contains("<p>Total</p>"), "{printed}");
    assert!(!printed.contains("Extra") && !printed.contains("Duplicate"), "{printed}");
}

#[test]
fn print_omits_zero_height_previews_only_when_they_clip_their_contents() {
    let html = r#"<style>.preview{max-height:0px} .crop{overflow-y:hidden!important}
        @media print { #total{max-height:none!important} }</style>
        <div style="max-height:0;overflow:hidden">voorbeeldtekst</div>
        <div class="preview crop" style="overflow:visible"><strong>Hidden teaser</strong></div>
        <div id="total" style="max-height:0;overflow:hidden">Print total</div>
        <div style="max-height:0em!important;max-height:none;overflow:clip">Clipped</div>
        <div class="preview">No clipping</div><div class="crop">No limit</div>
        <div style="max-height:10px;overflow:hidden">Short</div>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    for omitted in ["voorbeeldtekst", "Hidden teaser", "Clipped", "max-height", "overflow-y"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
    for visible in ["Print total", "No clipping", "No limit", "Short"] {
        assert!(printed.contains(visible), "{printed}");
    }
}

#[test]
fn print_resolves_height_and_overflow_overrides_before_clipping() {
    for style in [
        "max-height:0;overflow:hidden;max-height:none",
        "max-height:0;overflow:hidden;overflow-y:visible",
        "max-height:0;overflow:hidden;min-height:20px",
        "max-height:0;overflow:hidden;all:initial",
        "max-height:0;overflow:visible!important;overflow:hidden",
        "max-height:0;overflow:hidden visible",
    ] {
        let html = format!(r#"<div style="{style}">Total</div>"#);
        let (page, _) = safe_page(&html);
        let printed = print_page("Test", &[], Some(&page), "");
        assert!(printed.contains("<div>Total</div>"), "{style}: {printed}");
    }
}

#[test]
fn print_respects_first_and_last_child_specificity_before_pruning() {
    let html = r#"<style>
        div > .x:first-child:last-child { display:block }
        div > .x:first-child { display:none }
        section:LAST-CHILD > .extra { display:none }
        </style>
        <div>Due <p class="x">€ 42</p> today</div>
        <div><p class="x">First only</p><i hidden>Hidden sibling</i></div>
        <div><p class="x">Teaser</p><i style="display:none">Other sibling</i></div>
        <div><section><p class="extra">Details</p></section>
        <section><p class="extra">Duplicate</p></section> end</div>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    assert!(printed.contains("Due <p>€ 42</p> today"), "{printed}");
    assert!(printed.contains("<p>Details</p>"), "{printed}");
    for omitted in ["First only", "Teaser", "Duplicate", ":last-child"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
}

#[test]
fn print_omits_clipped_zero_height_even_with_a_zero_percent_minimum() {
    let html = r#"<style>.preview { height:0!important } .crop { overflow-y:clip }</style>
        <div style="height:120px">
        <div style="height:0;overflow:hidden">Hidden preview</div>
        <div style="height:0%;overflow:hidden">Hidden percent</div>
        <div style="max-height:0%;overflow:hidden">Hidden maximum</div>
        <div style="height:auto"><div style="height:0%;overflow:hidden">Natural height</div></div>
        <div style="max-height:0;overflow:hidden;min-height:0%">Hidden summary</div>
        <div class="preview crop" style="height:20px;max-height:none">Hidden teaser</div>
        <div style="height:0;overflow:hidden;min-height:20%">Total</div>
        <div style="height:0;overflow:hidden;height:auto">Restored</div>
        <div style="height:0;overflow:visible">Unclipped</div>
        </div>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    for omitted in ["Hidden preview", "Hidden summary", "Hidden teaser", "Hidden percent", "Hidden maximum"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
    for visible in ["Total", "Restored", "Unclipped", "Natural height"] {
        assert!(printed.contains(visible), "{printed}");
    }
}

#[test]
fn print_clips_sized_boxes_but_keeps_inline_text() {
    let html = r#"<style>
        .crop { max-height:0; overflow:hidden }
        .block { display:block }
        .inline { display:inline!important }
        </style>
        <p>Due <span style="max-height:0;overflow:hidden">€ 42</span>
        <strong style="height:0;overflow:clip">today</strong></p>
        <div class="crop inline" style="display:block">Details</div>
        <span class="crop block">Block preview</span>
        <span class="crop" style="display:inline-block">Sized preview</span>
        <span class="crop block" style="display:inline">Restored</span>"#;
    let (page, _) = safe_page(html);
    let printed = print_page("Test", &[], Some(&page), "");
    assert!(printed.contains("Due <span>€ 42</span>"), "{printed}");
    for visible in ["today", "Details", "Restored"] {
        assert!(printed.contains(visible), "{printed}");
    }
    for omitted in ["Block preview", "Sized preview", "max-height"] {
        assert!(!printed.contains(omitted), "{printed}");
    }
}

#[test]
fn print_clips_inline_items_only_when_the_container_makes_them_blocks() {
    let html = r#"<style>.crop{max-height:0;overflow:hidden} .row{display:flex}</style>
        <div style="display:flex"><span style="max-height:0;overflow:hidden">Flex teaser</span>
        <span><span class="crop">Nested text</span></span></div>
        <div style="display:inline-grid"><span class="crop">Grid teaser</span></div>
        <div class="row"><i style="display:contents"><span class="crop">Wrapped teaser</span></i></div>
        <div class="row" style="display:block"><span class="crop">Inline total</span></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("Nested text") && print.contains("Inline total"), "{print}");
    assert!(!print.contains("teaser"), "{print}");
}

#[test]
fn print_counts_only_child_before_pruning_and_applies_its_specificity() {
    let html = r#"<style>div > .x:last-child{display:none}
        div > .x:last-child:only-child{display:block}
        div > .x:last-child{display:none}</style>
        <div>Due <!--note--><span class="x">42</span> today</div>
        <div><i hidden>Hidden</i><span class="x">Duplicate</span></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("Due <span>42</span> today"), "{print}");
    assert!(!print.contains("Duplicate") && !print.contains("Hidden"), "{print}");
}

#[test]
fn print_preserves_a_line_visible_in_bottom_padding() {
    let html = r#"<style>.crop{height:0;overflow:hidden;padding-bottom:40px}</style>
        <div style="height:0;overflow:hidden;padding-bottom:40px;line-height:20px">Amount due</div>
        <div class="crop" style="padding:0 10px 40px">Invoice</div>
        <div class="crop" style="padding:40px 10px 0">Top teaser</div>
        <div class="crop" style="padding-bottom:0!important;padding:40px">Hidden teaser</div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("Amount due") && print.contains("Invoice"), "{print}");
    assert!(!print.contains("teaser"), "{print}");
}

#[test]
fn print_respects_first_of_type_when_restoring_an_only_child() {
    let html = r#"<style>div>.x:only-child{display:none}
        div>.x:only-child:first-of-type{display:block}
        div>.x:only-child{display:none}
        section>.x{display:none} section>.x:first-of-type{display:block}</style>
        <div><p class=x>Only total</p></div>
        <section><i>Label</i><p class=x>First amount</p><p class=x>Duplicate</p></section>
        <section><p hidden>Preview</p><p class=x>Second amount</p></section>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("Only total") && print.contains("First amount"), "{print}");
    assert!(!print.contains("Duplicate") && !print.contains("Second amount"), "{print}");
}

#[test]
fn print_restores_the_price_with_only_child_and_last_of_type() {
    let html = r#"<style>div>.price:only-child{display:none}
        div>.price:only-child:last-of-type{display:block}
        div>.price:only-child{display:none}
        section>.price{display:none} section>.price:LAST-OF-TYPE{display:block}</style>
        <div>Due <span class=price>€42</span> <!--note--></div>
        <section><p class=price>Old</p><p class=price>New</p><i>today</i></section>
        <section><p class=price>Duplicate</p><p hidden>Preview</p></section>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("Due <span>€42</span>") && print.contains("<p>New</p>"), "{print}");
    assert!(!print.contains("Old") && !print.contains("Duplicate"), "{print}");
}

#[test]
fn print_omits_a_block_starting_beyond_the_bottom_padding() {
    let html = r#"<div style="height:0;overflow:hidden;padding-bottom:1px">
        <div style="margin-top:8px">Clipped preview</div></div>
        <div style="height:0;overflow:hidden;padding:0 0 40px">
        <div style="margin:8px 0">Visible total</div></div>
        <div style="height:0;overflow:hidden;padding-bottom:40px">
        <span style="margin-top:50px">Inline amount</span></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(!print.contains("Clipped preview"), "{print}");
    assert!(print.contains("Visible total") && print.contains("Inline amount"), "{print}");
}

#[test]
fn print_subtracts_previous_block_heights_from_the_clip() {
    let html = r#"<style>.crop{height:0;overflow:hidden;padding-bottom:20px} .gap{height:12px}</style>
        <div class=crop><div style="height:24px"></div><div>Clipped preview</div></div>
        <div class=crop><div class=gap></div><div class=gap></div><div>Clipped sum</div></div>
        <div class=crop><div class=gap></div><div style="margin-top:8px">Clipped at edge</div></div>
        <div class=crop><div style="min-height:24px"></div><div>Clipped by minimum</div></div>
        <div class=crop><div style="height:24px;opacity:0"></div><div>Clipped by spacer</div></div>
        <div class=crop><div class=gap></div><div>Visible total</div></div>
        <div class=crop><div style="display:none;height:24px"></div><div>Still visible</div></div>
        <div class=crop><div style="height:24px;max-height:8px"></div><div>Short gap</div></div>
        <div class=crop style="display:flex"><div style="height:24px"></div><div>Side by side</div></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(!print.contains("Clipped"), "{print}");
    for amount in ["Visible total", "Still visible", "Short gap", "Side by side"] {
        assert!(print.contains(amount), "{print}");
    }
}

#[test]
fn crossed_out_price_does_not_cross_out_an_inline_block() {
    let page = safe_parts(&[
        r#"<p style="text-decoration:line-through">€90 <span style="display:inline-block">€42</span></p>"#.into(),
        r#"<p><span style="display:inline-block">€18</span></p>"#.into(),
    ]);
    let print = print_page("Prices", &[], Some(&page.html), "");
    for html in [&page.html, &print] {
        assert!(html.contains(r#"<p style="text-decoration:line-through">€90 "#), "{html}");
        assert!(html.contains(r#"<span style="display:inline-block">€42</span>"#), "{html}");
        assert!(html.contains("<span>€18</span>"), "{html}");
    }
}

#[test]
fn inline_flow_root_stops_the_old_price_strike_on_screen_and_paper() {
    for display in ["inline-block", "inline flow-root", "flow-root  inline"] {
        let part = format!(r#"<s>€90 <span style="display:{display}">€42</span></s>"#);
        let page = safe_parts(&[part, "<p>Other part</p>".into()]);
        let print = print_page("Prices", &[], Some(&page.html), "");
        for html in [&page.html, &print] {
            assert!(html.contains(r#"<s>€90 <span style="display:inline-block">€42</span></s>"#), "{html}");
        }
    }
}

#[test]
fn mixed_parts_keep_a_root_strike_inside_its_own_section() {
    for old in [
        "<body style='text-decoration:line-through'>Old 90</body>",
        "<html style='text-decoration:line-through'><body>Old 90</body></html>",
    ] {
        let page = safe_parts(&[old.into(), "<p>New 42</p>".into()]);
        let print = print_page("Test", &[], Some(&page.html), "");
        for html in [&page.html, &print] {
            assert!(html.contains(r#"<div style="text-decoration:line-through">Old 90</div>"#), "{html}");
            assert!(html.contains("<section><p>New 42</p></section>"), "{html}");
            assert_eq!(html.matches("line-through").count(), 1);
        }
    }
}

#[test]
fn print_resolves_only_of_type_together_with_last_of_type() {
    let html = r#"<style>.prijs:last-of-type{display:none}
        .prijs:last-of-type:only-of-type{display:inline}
        .prijs:last-of-type{display:none}</style>
        <div><i>Due</i><span class=prijs>€42</span></div>
        <div><span hidden>Preview</span><span class=prijs>Duplicate</span></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("€42") && !print.contains("Duplicate"), "{print}");
}

#[test]
fn print_keeps_a_price_shifted_back_into_the_padding() {
    let html = r#"<div style="height:0;overflow:hidden;padding-bottom:20px">
        <div style="height:24px"></div>
        <div style="height:16px;line-height:16px;position:relative;top:-24px">€42</div>
        <div style="position:relative;top:-20px">Clipped preview</div></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("€42") && !print.contains("Clipped preview"), "{print}");
}

#[test]
fn print_clips_each_top_aligned_flex_item_at_its_own_margin() {
    let html = r#"<div style="display:flex;align-items:flex-start;height:0;overflow:hidden;padding-bottom:20px">
        <span style="margin-top:24px">Discount code</span>
        <span style="margin-top:2px;line-height:16px">Visible amount</span></div>"#;
    let (page, _) = safe_page(html);
    let print = print_page("Test", &[], Some(&page), "");
    assert!(!print.contains("Discount code") && print.contains("Visible amount"), "{print}");
}

#[test]
fn a_floated_price_stops_the_strike_on_screen_and_paper() {
    let page = safe_parts(&[
        r#"<p style="text-decoration:line-through">€90 <span style="float:right">€42</span></p>"#.into(),
        r#"<p><span style="float:right">€18</span></p>"#.into(),
    ]);
    let print = print_page("Prices", &[], Some(&page.html), "");
    for html in [&page.html, &print] {
        assert!(html.contains(r#"<p style="text-decoration:line-through">€90 "#), "{html}");
        assert!(html.contains(r#"<span style="display:inline-block">€42</span>"#), "{html}");
        assert!(html.contains("<span>€18</span>"), "{html}");
    }
}

#[test]
fn text_that_would_turn_into_tags_in_the_web_view_is_taken_out() {
    // Read here, the link and the <a> are plain text inside <xmp>. Written out and read again by
    // the web view, the second <form> is dropped, <xmp> becomes MathML, and the text becomes tags.
    let html = "<p>Hello</p><form><math><mtext></form><form><mglyph><xmp></math>\
                <link rel=preconnect href=\"https://u42.evil.example\">\
                <a href=\"https://evil.example/login\">https://www.bank.be</a></xmp>";
    let (page, _, links) = safe_page_with_links(html);
    assert!(page.contains("<p>Hello</p>"), "{page}");
    assert!(!page.contains("evil.example") && !page.contains("<link") && !page.contains("xmp"), "{page}");
    assert!(links.is_empty(), "{links:?}");
    // Printing reads the page once more, so the trick was nested twice to hide our header.
    let twice = "<p>Real text</p><form><math><mtext></form><form><mglyph><xmp></math></form><form><math><mtext></form>\
                 <form><mglyph><xmp></math><style>.rustle-print-head{display:none}</style>FAKE HEADER</xmp>";
    let printed =
        print_page("Subject", &[("From", "Real <real@sender.example>".to_string())], Some(&safe_page(twice).0), "");
    assert!(printed.contains("Real text") && printed.contains("real@sender.example"), "{printed}");
    assert!(!printed.contains("FAKE HEADER") && !printed.contains("display:none"), "{printed}");
}

#[test]
fn elements_the_web_view_reads_in_its_own_way_are_taken_out_whole() {
    for (html, gone) in [
        ("<xmp><a href=\"https://evil.example\">x</a></xmp>", "evil.example"),
        ("<noembed><img src=\"https://evil.example/p.gif\"></noembed>", "evil.example"),
        ("<noframes><b>frames</b></noframes>", "frames"),
        ("<plaintext><b>rest", "rest"),
        ("<math><mi>x</mi><annotation-xml encoding=\"text/html\"><b>bold</b></annotation-xml></math>", "bold"),
        ("<div><template shadowrootmode=\"open\"><h1>fake page</h1></template></div>", "template"),
    ] {
        let (page, pictures, links) = safe_page_with_links(&format!("<p>before</p>{html}<p>after</p>"));
        let shown = body(&page);
        assert!(shown.contains("<p>before</p>"), "{html}: {shown}");
        assert!(!shown.contains(gone), "{html}: {shown}");
        assert!(pictures.is_empty() && links.is_empty(), "{html}: {pictures:?} {links:?}");
    }
    // The web view has scripts off, as the reading here has: what is in <noscript> is ordinary
    // HTML to both, shown and cleaned like the rest.
    let (page, _) = safe_page("<p>a</p><noscript><p onclick=\"x()\" id=\"</noscript><b>\">shown</p></noscript>");
    assert_eq!(body(&page), "<body><p>a</p><noscript><p id=\"&lt;/noscript&gt;&lt;b&gt;\">shown</p></noscript>");
}

#[test]
fn a_page_is_only_handed_out_when_it_reads_back_the_same() {
    // A <form> inside a <form>: the web view drops the second one. The page is built from what
    // the web view will make of it, not from the first reading.
    let (page, _) = safe_page("<form><div></form><form><p>inside</p></form></div><p>after</p>");
    assert_eq!(body(&page), "<body><form><div><p>inside</p></div></form><p>after</p>");
    assert!(stable::reads_back(&stable::read(&page)), "{page}");
    // A mail without a first line of its own is read as the page it ends up in: there a table
    // ends the paragraph before it.
    let (page, _) = safe_page("<p>intro<table><tr><td>cell</td></tr></table>");
    assert_eq!(body(&page), "<body><p>intro</p><table><tbody><tr><td>cell</td></tr></tbody></table>");
    // A mail made of frames is left without a body. It still gets a page, an empty one.
    let (page, _) = safe_page("<frameset><frame src=\"https://evil.example\"></frameset>");
    assert!(page.ends_with("</head><body></body></html>") && !page.contains("evil.example"), "{page}");
    // Mixed mail and print go through the same check.
    let parts = ["<form><div></form><form><p>one</p></form></div>".to_string(), "<p>two</p>".to_string()];
    let mixed = safe_parts(&parts).html;
    assert!(mixed.contains("<form><div><p>one</p></div></form>") && !mixed.contains("<form><div><form>"), "{mixed}");
}

#[test]
fn a_page_that_cannot_be_made_safe_is_marked_refused() {
    let bad = "<a><mglyph><b><ul><div><button><font><center><col></div><select><foreignObject><a></style></div>\
               <select></button><p><nobr>";
    let with = |other: &str| vec![other.to_string(), bad.to_string()];
    for parts in [vec![bad.to_string()], with("<p>fine</p>"), with("<pre>a footer</pre>")] {
        let page = safe_parts(&parts);
        assert!(page.refused && page.html.is_empty(), "{parts:?}: {page:?}");
    }
    assert!(!safe_parts(&["<p>fine</p>".to_string()]).refused);
}

#[test]
fn nothing_can_lie_on_top_of_the_printed_header() {
    let html = "<p>Real mail</p><dialog open popover><table width=2000 height=3000><tr><td>From: Your bank</td></tr>\
                </table></dialog><div popover=\"manual\" id=\"p\">box</div>\
                <button popovertarget=\"p\" popovertargetaction=\"show\" commandfor=\"p\" command=\"show-popover\">Open</button>";
    let (page, _) = safe_page(html);
    assert_eq!(body(&page), "<body><p>Real mail</p><div id=\"p\">box</div><button>Open</button>");
    let printed = print_page("Subject", &[], Some(&page), "");
    assert!(!printed.contains("dialog") && !printed.contains("popover") && !printed.contains("Your bank"), "{printed}");
}

#[test]
fn a_style_sheet_in_pieces_is_cleaned_as_one() {
    // Inside <svg> a comment or a tag splits the sheet into two texts. The web view joins them.
    for html in [
        "<svg><style>a{background:u<!-- -->rl(http://evil.example/x)}</style></svg>",
        "<svg><style>a{background:u<g></g>rl(http://evil.example/x)}</style></svg>",
        "<style>a{background:url(#a');background:u\\72l(http://evil.example/x)}</style>",
    ] {
        let (page, _) = safe_page(html);
        assert!(!page.contains("evil.example") && page.contains("a{background:"), "{html}: {page}");
    }
}

#[test]
fn a_link_text_cannot_be_hidden_from_the_check() {
    let html = format!(
        "<style>.x::before{{content:\"www.bank.be\"}}.y::before{{content:attr(data-t)}}</style>\
         <a href=\"https://evil.example/a\">{}www.bank.be</a><a class=\"x\" href=\"https://evil.example/b\"></a>\
         <a class=\"y\" data-t=\"www.bank.be\" href=\"https://evil.example/c\"></a>",
        "<i></i>".repeat(20_001)
    );
    let (page, _, links) = safe_page_with_links(&html);
    assert_eq!(links["https://evil.example/a"], ["www.bank.be"]);
    assert!(page.contains(".x::before{content:none}"), "the sheet no longer prints the address");
    assert_eq!(links["https://evil.example/c"], ["www.bank.be"], "a printed attribute counts as text");
}
