//! Mails built to crash or stall a mail program (review 22 Dec 2026, A1 and A2). Before
//! the fix each of these ended Rustle with a stack overflow or a panic, used gigabytes
//! of memory, or took from tens of seconds to forever, on opening and again at every start.

use std::time::{Duration, Instant};

use rustle_protocol::mime::{OpenedMail, open_mail, parse_body};
use rustle_protocol::original::{print_page, safe_page};

/// The line a mail gets where Rustle stopped reading it.
const CUT: &str = "Rustle left out the rest of this mail";

/// Half of the stack the program's own window thread has on Windows (1 MB).
const SMALL_STACK: usize = 512 * 1024;

/// Far above what any of these takes now, far below what they took before.
const QUICK: Duration = Duration::from_secs(30);

fn mail(html: &str) -> Vec<u8> {
    format!(
        "From: a@example.org\r\nTo: b@example.org\r\nSubject: x\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n"
    )
    .into_bytes()
}

fn two_parts(first: &str, second: &str) -> Vec<u8> {
    format!(
        "From: a@example.org\r\nTo: b@example.org\r\nSubject: x\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n\
         --b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{first}\r\n\
         --b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{second}\r\n--b1--\r\n"
    )
    .into_bytes()
}

/// Opens the mail the way the reader does, and reads it the way search does, on a small
/// stack and against the clock.
fn opened(raw: Vec<u8>) -> OpenedMail {
    let work = move || {
        let start = Instant::now();
        let opened = open_mail(&raw, 0);
        let for_search = parse_body(&raw);
        assert_eq!(for_search.text, opened.body.text, "search and the reader see the same text");
        assert!(start.elapsed() < QUICK, "took {:?}", start.elapsed());
        opened
    };
    let thread = std::thread::Builder::new().stack_size(SMALL_STACK).spawn(work).expect("thread starts");
    thread.join().expect("reading the mail did not panic")
}

fn page_of(opened: &OpenedMail) -> &str {
    &opened.original.as_ref().expect("the mail has an HTML page").html
}

#[test]
fn a_deep_tree_hidden_in_a_table_cell_does_not_end_the_program() {
    // `<style>` inside `<math>` is an ordinary element, so its 100,000 children are real.
    let html = format!("<table><tr><td>Order</td><td>42<math><style>{}", "<g>".repeat(100_000));
    let opened = opened(mail(&html));
    assert!(opened.body.text.contains("Order") && opened.body.text.contains("42"), "{}", opened.body.text);
}

#[test]
fn deep_nesting_is_cut_with_a_note_and_keeps_the_start() {
    for tag in ["div", "span", "b", "blockquote", "table><tr><td", "ul><li"] {
        let html = format!("<p>Hello Mia</p>{}deep", format!("<{tag}>").repeat(100_000));
        let opened = opened(mail(&html));
        assert!(opened.body.text.contains("Hello Mia"), "<{tag}>: the start is kept");
        assert!(opened.body.text.contains(CUT), "<{tag}>: the text says it was cut");
        assert!(page_of(&opened).contains(CUT), "<{tag}>: the original look says it too");
    }
}

#[test]
fn deep_nesting_inside_a_table_cell_is_cut_too() {
    let html = format!("<table><tr><td>1</td><td>2{}x</td></tr></table>", "<b>".repeat(100_000));
    let opened = opened(mail(&html));
    assert!(opened.body.text.contains('1') && opened.body.text.contains(CUT), "{}", opened.body.text);
}

#[test]
fn a_reply_chain_of_normal_depth_is_not_cut() {
    let html = format!("<p>Top</p>{}<p>The first mail</p>", "<blockquote><div>".repeat(150));
    let opened = opened(mail(&html));
    assert!(opened.body.text.contains("The first mail") && !opened.body.text.contains(CUT));
    assert!(page_of(&opened).contains("The first mail") && !page_of(&opened).contains(CUT));
}

#[test]
fn a_short_style_rule_cannot_stall_the_text_view() {
    // 419 bytes. The style library tried every way to match the twenty `div`s against
    // the sixty around the paragraph, which does not end in a lifetime.
    let html = format!("<style>zz {}p{{color:red}}</style>{}<p>hi</p>", "div ".repeat(20), "<div>".repeat(60));
    assert!(html.len() < 500);
    assert_eq!(opened(mail(&html)).body.text.trim(), "hi");
    let deep = format!("<style>x span{{color:red}}</style>{}hi", "<span>".repeat(100_000));
    assert!(opened(mail(&deep)).body.text.contains(CUT));
}

#[test]
fn a_rule_that_hides_still_hides_and_one_rustle_cannot_read_is_skipped() {
    let html = "<style>p:nth-child(99999999999){color:red} .gone, div > .also{display:none}</style>\
                <p class=gone>secret</p><div><p class=also>hidden</p><p>shown</p></div>";
    assert_eq!(opened(mail(html)).body.text.trim(), "shown");
}

#[test]
fn table_spans_cannot_end_the_program() {
    for html in [
        "<table><tr><td>a</td><td colspan=\"2\" rowspan=\"2\">b</td></tr></table>",
        "<table><tr><td colspan=18446744073709551615>a</td><td colspan=2>b</td></tr></table>",
        "<table><tr><td rowspan=4294967295>a</td><td>b</td></tr><tr><td>c</td></tr></table>",
    ] {
        let text = opened(mail(html)).body.text;
        assert!(text.contains('a') && text.contains('b'), "{html}: {text}");
    }
}

#[test]
fn unclosed_bold_tags_do_not_eat_the_memory() {
    // Every later `x` sat inside all earlier `<b>`s: 10,000 of them took 2.2 GB.
    let opened = opened(mail(&"<b>x".repeat(10_000)));
    assert!(opened.body.text.contains("xxxx"), "the text is still there");
}

#[test]
fn thousands_of_rules_against_thousands_of_elements_stay_quick() {
    let html = format!("<style>{}p{{top:0}}</style>{}", "p,".repeat(20_000), "<p>x</p>".repeat(20_000));
    let opened = opened(two_parts(&html, "<p>second</p>"));
    assert!(opened.body.text.contains("second"));
    let many = format!("<style>{}a{{top:0}}</style><p>hi</p>", "a,".repeat(100_000));
    assert!(self::opened(two_parts(&many, "<p>second</p>")).body.text.contains("hi"));
}

#[test]
fn printing_a_mail_with_a_hundred_thousand_rules_stays_quick() {
    let html = format!("<style>{}a{{top:0}}</style>{}", "a,".repeat(100_000), "<p><a>hi</a></p>".repeat(2_000));
    let start = Instant::now();
    let (page, _) = safe_page(&html);
    let printed = print_page("Subject", &[], Some(&page), "");
    assert!(printed.contains("hi"));
    assert!(start.elapsed() < QUICK, "took {:?}", start.elapsed());
}

#[test]
fn a_tag_with_a_hundred_thousand_attributes_stays_quick() {
    let attributes: String = (0..100_000).map(|n| format!(" a{n}=1")).collect();
    let text = opened(mail(&format!("<p>Hi</p><p{attributes}>hello</p>"))).body.text;
    // The reader compares every attribute of a tag with all its earlier ones. A slow
    // machine runs out of time in that tag, and the mail is then cut in front of it.
    assert!(text.contains("hello") || text.contains(CUT), "{text}");
}

#[test]
fn links_in_links_are_not_deep_and_all_stay() {
    // A link cannot sit in a link: each one ends the one before, so this is flat.
    let html = "<a href=\"https://example.org\">x".repeat(20_000);
    let text = opened(mail(&html)).body.text;
    assert!(text.contains("xxxx") && !text.contains(CUT));
}

#[test]
fn a_link_around_a_hundred_thousand_paragraphs_is_not_copied_for_each() {
    let html = format!("<p><a href=\"https://example.org/{}\">{}", "a".repeat(50_000), "<p>x".repeat(100_000));
    let opened = opened(mail(&html));
    assert!(opened.body.text.contains('x'));
}

#[test]
fn spaces_and_line_ends_a_style_asks_to_keep_are_kept() {
    // The mail's style rules no longer go to the library that makes the text (its rule
    // matching is what could be stalled), so Rustle passes this on itself.
    let html = "<style>.code{white-space:pre}</style><div class=code>if x:\n    go()</div>\
                <div style=\"white-space:pre-wrap\">a   b</div><div>c   d</div>";
    let text = opened(mail(html)).body.text;
    assert!(text.contains("if x:\n    go()"), "{text:?}");
    assert!(text.contains("a   b") && text.contains("c d"), "{text:?}");
}
