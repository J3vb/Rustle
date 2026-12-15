//! A mail's own HTML, made safe to show in a web view ("original look").
//!
//! The page that comes out can do nothing by itself: no scripts, no frames, no page of
//! its own choosing, and it loads nothing from the internet. Every picture address is
//! turned into an address inside the app (`/pic?src=…`), so the web view asks Rustle for
//! it and Rustle decides, with the same rules as the clean view, whether that picture
//! was downloaded. The web view adds a second lock with [`CONTENT_SECURITY_POLICY`].

use html5ever::serialize::{SerializeOpts, serialize};
use html5ever::tendril::TendrilSink;
use html5ever::tree_builder::TreeBuilderOpts;
use html5ever::{ParseOpts, parse_document};
use markup5ever_rcdom::{NodeData, RcDom, SerializableHandle};

/// Sent with the page. Even if something slipped through the cleaning: no scripts, no
/// frames, no forms that send, and pictures only from the app itself or from inside the page.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; \
     font-src data:; script-src 'none'; frame-src 'none'; object-src 'none'; media-src 'none'; \
     form-action 'none'; base-uri 'none'";

/// Where the web view asks for the pictures of the mail.
pub const PICTURE_PATH: &str = "/pic";

/// Comes first in the page, so the mail's own styles win over it.
const STYLE: &str = "<style>html{background:#fff;color:#1b1d22}\
body{margin:14px;font-family:\"Segoe UI\",Arial,Helvetica,sans-serif;font-size:14px;line-height:1.45;\
overflow-wrap:anywhere}</style>";

/// The first lines of every page: the charset, the policy once more inside the page
/// itself (in case a web view does not read it from the answer), no looking up of the
/// names in links, and our base style.
fn base() -> String {
    format!(
        "<meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"{CONTENT_SECURITY_POLICY}\">\
         <meta http-equiv=\"x-dns-prefetch-control\" content=\"off\">{STYLE}"
    )
}

/// Elements that are taken out with everything in them.
fn is_banned(tag: &str) -> bool {
    matches!(
        tag,
        "script"
            | "iframe"
            | "frame"
            | "frameset"
            | "object"
            | "embed"
            | "applet"
            | "link"
            | "base"
            | "meta"
            | "portal"
    )
}

/// The page to show for this HTML, and the pictures it asks for (`http(s)` and `cid:`
/// addresses as they stand in the mail, each once, in the order of the page).
pub fn safe_page(html: &str) -> (String, Vec<String>) {
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
        ..Default::default()
    };
    let parsed = parse_document(RcDom::default(), opts).from_utf8().read_from(&mut html.as_bytes());
    let Ok(dom) = parsed else {
        return (format!("<html><head>{}</head><body></body></html>", base()), Vec::new());
    };
    let mut pictures: Vec<String> = Vec::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        node.children.borrow_mut().retain(|child| match &child.data {
            NodeData::Element { name, .. } => !is_banned(&name.local),
            // Comments can hide markup for other mail programs; a doctype of the mail's
            // own choosing can switch the web view to an old layout mode.
            NodeData::Comment { .. } | NodeData::ProcessingInstruction { .. } | NodeData::Doctype { .. } => false,
            _ => true,
        });
        if let NodeData::Element { name, attrs, .. } = &node.data {
            let tag: &str = &name.local;
            let mut attrs = attrs.borrow_mut();
            attrs.retain(|a| {
                let key: String = a.name.local.to_ascii_lowercase().to_string();
                let script_link = matches!(key.as_str(), "href" | "src" | "action" | "formaction" | "xlink:href")
                    && is_script_address(&a.value);
                !(key.starts_with("on") || key == "srcset" || key == "ping" || script_link)
            });
            if matches!(tag, "img" | "input" | "source" | "video" | "audio" | "track" | "image") {
                let unseen = tag == "img" && is_not_meant_to_be_seen(&attrs);
                for a in attrs.iter_mut().filter(|a| matches!(&*a.name.local, "src" | "poster")) {
                    let src = a.value.trim().to_string();
                    let lower = src.to_ascii_lowercase();
                    if tag == "img"
                        && (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("cid:"))
                    {
                        a.value = picture_address(&src).into();
                        if !unseen && !pictures.contains(&src) {
                            pictures.push(src);
                        }
                    } else if !(tag == "img" && lower.starts_with("data:image/")) {
                        a.value = "".into();
                    }
                }
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    let mut out = Vec::new();
    let document: SerializableHandle = dom.document.clone().into();
    let opts = SerializeOpts { scripting_enabled: false, ..Default::default() };
    if serialize(&mut out, &document, opts).is_err() {
        out.clear();
    }
    let mut page = String::from_utf8(out).unwrap_or_default();
    // The parser always makes a <head>. Our charset and base style go first in it.
    match page.find("<head").and_then(|at| page[at..].find('>').map(|end| at + end + 1)) {
        Some(at) => page.insert_str(at, &base()),
        None => page = format!("<html><head>{}</head><body></body></html>", base()),
    }
    (format!("<!DOCTYPE html>{page}"), pictures)
}

// What `DARK_STYLE` turns back to its own colours.
macro_rules! turned_back {
    () => {
        "img,video,picture,canvas,svg image,[background],[style*=\"background-image\"],\
[style*=\"background:url\"],[style*=\"background: url\"]"
    };
}

/// Turns the whole page around (white becomes near black, dark text light) with the hue kept, and
/// pictures are turned back so photos and logos look as they should. A picture inside something that was
/// already turned back (a cell with a background, a `<picture>`) is left as it is,
/// or it would be turned twice and end up inverted.
const DARK_STYLE: &str = concat!(
    "<style id=\"rustle-dark\">html{filter:invert(1) hue-rotate(180deg)!important;background:#fff!important}",
    turned_back!(),
    "{filter:invert(1) hue-rotate(180deg)!important}:is(",
    turned_back!(),
    ") :is(",
    turned_back!(),
    "){filter:none!important}</style>"
);

/// The same safe page with dark colours, for the "Dark mail" setting. Only adds a style:
/// the page stays as safe as [`safe_page`] made it.
/// It goes right after our base style, the first thing in the page, so no text of the
/// mail can stand before it; `!important` makes it win over the mail's own styles.
pub fn darkened(page: &str) -> String {
    page.replacen(STYLE, &format!("{STYLE}{DARK_STYLE}"), 1)
}

/// A tracking pixel or a hidden picture: at most 3 pixels wide or high, or hidden by its
/// own style. Its place in the page stays, but it is never downloaded (as in the clean view).
fn is_not_meant_to_be_seen(attrs: &[html5ever::Attribute]) -> bool {
    let value = |name: &str| attrs.iter().find(|a| &*a.name.local == name).map(|a| a.value.to_ascii_lowercase());
    let tiny = |name: &str| {
        value(name).and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok()).is_some_and(|n| n <= 3.)
    };
    let style = value("style").unwrap_or_default().replace(' ', "");
    let tiny_in_style = |name: &str| {
        style
            .split(';')
            .filter_map(|rule| rule.strip_prefix(name))
            .any(|v| v.trim_start_matches(':').trim_end_matches("px").parse::<f32>().is_ok_and(|n| n <= 3.))
    };
    tiny("width")
        || tiny("height")
        || tiny_in_style("width")
        || tiny_in_style("height")
        || style.contains("display:none")
        || style.contains("visibility:hidden")
}

fn is_script_address(value: &str) -> bool {
    let v: String =
        value.chars().filter(|c| !c.is_whitespace() && !c.is_control()).collect::<String>().to_ascii_lowercase();
    v.starts_with("javascript:") || v.starts_with("vbscript:") || v.starts_with("data:text/html")
}

/// The address inside the web view that stands for the picture `src` of the mail.
pub fn picture_address(src: &str) -> String {
    let mut out = format!("{PICTURE_PATH}?src=");
    for b in src.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Which picture of the mail a request of the web view is for, from the request's path
/// and query (`/pic?src=…`). `None` for anything else.
pub fn picture_asked(path_and_query: &str) -> Option<String> {
    let (path, query) = path_and_query.split_once('?')?;
    if path != PICTURE_PATH {
        return None;
    }
    let value = query.split('&').find_map(|pair| pair.strip_prefix("src="))?;
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex =
            (bytes[i] == b'%').then(|| value.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok().filter(|s| !s.is_empty())
}

/// A click on a link in the page: the address to hand to the browser or the mail program.
/// `None` for everything that is not a plain web or mail address.
pub fn link_to_open(url: &str) -> Option<&str> {
    let u = url.trim();
    let lower = u.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://") || lower.starts_with("mailto:")).then_some(u)
}

/// The texts the page shows for links to `url`, for the safe-links check. The address is
/// compared the way a browser reads it, so "HTTPS://Bank.be" in the page matches the
/// "https://bank.be/" that a click hands over.
pub fn link_texts(page: &str, url: &str) -> Vec<String> {
    let Ok(wanted) = url::Url::parse(url.trim()) else { return Vec::new() };
    let opts = ParseOpts {
        tree_builder: TreeBuilderOpts { scripting_enabled: false, ..Default::default() },
        ..Default::default()
    };
    let Ok(dom) = parse_document(RcDom::default(), opts).from_utf8().read_from(&mut page.as_bytes()) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut todo = vec![dom.document.clone()];
    while let Some(node) = todo.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data
            && &*name.local == "a"
        {
            let href = attrs.borrow().iter().find(|a| &*a.name.local == "href").map(|a| a.value.trim().to_string());
            if href.and_then(|h| url::Url::parse(&h).ok()).is_some_and(|h| h == wanted) {
                let mut text = String::new();
                text_of(&node, &mut text);
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !text.is_empty() && !found.contains(&text) {
                    found.push(text);
                }
            }
        }
        todo.extend(node.children.borrow().iter().rev().cloned());
    }
    found
}

fn text_of(node: &markup5ever_rcdom::Handle, out: &mut String) {
    for child in node.children.borrow().iter() {
        match &child.data {
            NodeData::Text { contents } => out.push_str(&contents.borrow()),
            NodeData::Element { .. } => text_of(child, out),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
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
            <link rel=\"stylesheet\" href=\"https://evil.example/a.css\"><script>alert(1)</script></head>\
            <body onload=\"alert(2)\"><!--[if mso]><p>for another program</p><![endif]-->\
            <p onclick=\"alert(3)\" style=\"color:red\">Hello</p>\
            <a href=\" JavaScript:alert(4)\" ping=\"https://evil.example/p\">x</a>\
            <iframe src=\"https://evil.example\"></iframe><object data=\"x\"></object><embed src=\"x\">\
            <svg><script>alert(5)</script><circle r=\"4\" onmouseover=\"alert(6)\"></circle></svg>\
            <form action=\"https://evil.example/f\"><input type=\"image\" src=\"https://evil.example/i.png\"></form>\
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
            "for another program",
            "evil.example/i.png",
            "evil.example/v.",
            "evil.example/a.css",
        ] {
            assert!(!lower.contains(gone), "{gone} is still in the page: {page}");
        }
        assert!(page.contains("<p style=\"color:red\">Hello</p>"), "the text and its style stay: {page}");
        assert!(page.contains("<circle r=\"4\"></circle>"));
        assert!(pictures.is_empty(), "only <img> pictures are asked for: {pictures:?}");
        assert_eq!(page.matches("charset").count(), 1, "only our own charset line");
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
            <img src=\"https://img.example/wide.png\" style=\"max-width:100%;width:300px\"></p>";
        let (page, pictures) = safe_page(html);
        assert_eq!(pictures, vec!["https://img.example/logo.png", "https://img.example/wide.png"]);
        // The pixel keeps its place (and its size) in the page; the app answers it with nothing.
        assert!(page.contains("width=\"1\" height=\"1\"") && !page.contains("//track.example"), "{page}");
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
        let mail = "<html><head><style>/*</head><style>*/ body{background:#fff}</style></head><body>Hi</body></html>";
        let (page, _) = safe_page(mail);
        let dark = darkened(&page);
        assert_eq!(dark.matches("rustle-dark").count(), 1);
        let ours = dark.find("rustle-dark").unwrap();
        assert!(ours < dark.find("/*").unwrap(), "the mail's text cannot come before it");
        assert!(dark.ends_with("<body>Hi</body></html>"), "{dark}");
        assert_eq!(dark.replace(DARK_STYLE, ""), page, "nothing else changes");
        // Review: a picture in a cell with a background was turned back twice.
        assert!(DARK_STYLE.contains(") :is(img,video,picture,") && DARK_STYLE.contains("){filter:none!important}"));
    }
}
