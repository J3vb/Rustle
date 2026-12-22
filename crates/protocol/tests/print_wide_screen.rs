//! What a mail shows in a wide window is what gets printed (review finding C8).

use rustle_protocol::mime::open_mail;
use rustle_protocol::original::{print_page, safe_page};

fn printed(html: &str) -> String {
    print_page("Test", &[], Some(&safe_page(html).0), "")
}

#[test]
fn a_wide_screen_rule_shows_its_text_on_paper() {
    for query in ["(min-width:600px)", "(min-width: 37.5em)", "screen and (min-width:1px), print"] {
        let html = format!(
            "<style>.wide{{display:none}}@media {query}{{.wide{{display:block}}}}</style><p class=wide>Total 42</p>"
        );
        assert!(printed(&html).contains("Total 42"), "{query}");
    }
    for query in ["(min-width:1200px)", "(max-width:600px)", "(min-width:600px) and (orientation:portrait)"] {
        let html = format!(
            "<style>.wide{{display:none}}@media {query}{{.wide{{display:block}}}}</style><p class=wide>Phone only</p>"
        );
        assert!(!printed(&html).contains("Phone only"), "{query}");
    }
}

#[test]
fn css_can_show_an_element_with_the_hidden_attribute() {
    for html in [
        "<p hidden style='display:block'>Amount due 900</p>",
        "<style>.due{display:block}</style><p hidden class=due>Amount due 900</p>",
    ] {
        let page = printed(html);
        assert!(page.contains("Amount due 900"), "{page}");
        assert!(!page.contains("hidden"), "the attribute would hide it again: {page}");
    }
    let page = printed("<p hidden>Preview</p><p hidden style='color:red'>Teaser</p>");
    assert!(!page.contains("Preview") && !page.contains("Teaser"), "{page}");
}

#[test]
fn a_text_footer_keeps_the_look_of_the_html_part() {
    let raw = b"Content-Type: multipart/mixed; boundary=X\r\n\r\n\
                --X\r\nContent-Type: text/plain\r\n\r\nBefore <the> mail\r\n\
                --X\r\nContent-Type: text/html\r\n\r\n\
                <html><head><style>.big{color:red}</style></head><body data-x='>'><p class=big>News</p><!-- open\r\n\
                --X\r\nContent-Type: text/plain\r\n\r\nList footer\r\n--X--\r\n";
    let page = open_mail(raw, 0).original.unwrap().html;
    assert!(page.contains(".big{color:red}") && page.contains("class=\"big\""), "{page}");
    let at = |text: &str| page.find(text).unwrap_or_else(|| panic!("{text} is missing: {page}"));
    assert!(at("Before &lt;the&gt; mail") < at("News</p>") && at("News</p>") < at("<pre>List footer"), "{page}");
    let print = print_page("Test", &[], Some(&page), "");
    assert!(print.contains("List footer") && !print.contains(".big{"), "{print}");
}

#[test]
fn the_print_page_has_no_name_that_replaces_part_of_the_document() {
    let page = printed("<img name=readyState src='cid:x'><form name=images></form><p>Body</p>");
    assert!(!page.contains("name=\"readyState\"") && !page.contains("name=\"images\""), "{page}");
}
