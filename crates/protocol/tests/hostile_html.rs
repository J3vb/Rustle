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

// The mails below come from the second look on 22 Dec 2026: what the first fixes left open.

#[test]
fn a_class_word_said_half_a_million_times_does_not_fill_the_memory() {
    // Every `a` in the class was looked up again and brought its 5,000 rules along: 20 GB.
    let html = format!(
        "<style>{}.a{{display:none}}</style><p class=\"{}\">gone</p><p>shown</p>",
        ".a,".repeat(5_000),
        "a ".repeat(500_000)
    );
    assert_eq!(opened(mail(&html)).body.text.trim(), "shown");
}

#[test]
fn a_style_sheet_of_spaces_and_semicolons_stays_quick() {
    // At every `;` all the white space before it was read again.
    let html = format!("<style>{}{}</style><p>hi</p>", " ".repeat(250_000), ";".repeat(250_000));
    assert_eq!(opened(mail(&html)).body.text.trim(), "hi");
}

#[test]
fn one_very_long_selector_counts_for_its_length() {
    // One check of this rule is 120,000 checks of a class, and it counted as one.
    let html =
        format!("<style>.a{}.x{{display:none}}</style>{}", ".b".repeat(120_000), "<p class='a b'>x".repeat(20_000));
    assert!(opened(mail(&html)).body.text.contains('x'));
    // The same for a mail in parts and on paper, where another reader goes over the rules.
    let paper = opened(two_parts(&html, "<p>second</p>"));
    assert!(page_of(&paper).contains("second"));
    let chain = format!("<style>{}.x{{display:none}}</style>{}", ".b>".repeat(80_000), "<p class='x'>x".repeat(20_000));
    assert!(opened(two_parts(&chain, "<p>second</p>")).body.text.contains("second"));
}

#[test]
fn a_style_that_says_content_a_hundred_thousand_times_stays_quick() {
    let html = format!("<style>a{{{}</style><p>hi</p>", "content:".repeat(100_000));
    assert_eq!(opened(mail(&html)).body.text.trim(), "hi");
    let html = format!("<p style=\"{}\">hi</p>", "content:".repeat(100_000));
    assert_eq!(opened(mail(&html)).body.text.trim(), "hi");
}

#[test]
fn tens_of_thousands_of_different_pictures_stay_quick() {
    let pictures: String = (0..60_000).map(|n| format!("<img src='https://example.org/{n:06}'>")).collect();
    let opened = opened(two_parts(&format!("<p>Hi</p>{pictures}"), &format!("<p>second</p>{pictures}")));
    assert_eq!(opened.original.expect("a page").pictures.len(), 60_000);
}

#[test]
fn pictures_that_are_not_there_do_not_go_over_the_attachments_each_time() {
    let line = "QUJD".repeat(19);
    let data = format!("{line}\r\n").repeat(2_600);
    let files: String = (0..20)
        .map(|n| {
            format!(
                "--b1\r\nContent-Type: image/png; name=\"{n}.png\"\r\nContent-ID: <{n}@x>\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n{data}\r\n"
            )
        })
        .collect();
    // Few enough that reading the HTML stays far inside its time limit on a slow machine:
    // cut by the clock, search and the reader can end at different places (CI, 22 Dec 2026).
    // 10,000 times over 20 attachments still takes many minutes the old way.
    let pictures: String = (0..10_000).map(|n| format!("<img src='cid:no{n}'>")).collect();
    let raw = format!(
        "From: a@example.org\r\nTo: b@example.org\r\nSubject: x\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=\"b1\"\r\n\r\n\
         --b1\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Hi</p><img src='cid:3@x'>{pictures}\r\n{files}--b1--\r\n"
    );
    let opened = opened(raw.into_bytes());
    assert_eq!(opened.inline.len(), 1, "the picture that is there is still found");
}

#[test]
fn a_link_that_names_sites_of_kilobytes_stays_quick() {
    // Sixteen such names were kept as they were, so every next letter made the text of the
    // link too long again.
    let long = |n: usize| format!("https://{}x{n}.be ", "a.".repeat(4_000));
    let sites: String = (0..16).map(long).collect();
    let html = format!("<a href='https://example.org/'>{sites}{}</a>", "<i>x</i>".repeat(30_000));
    assert!(opened(mail(&html)).body.text.contains("xxx"));
}

#[test]
fn a_link_that_names_thousands_of_sites_stays_quick() {
    let sites: String = (0..150_000).map(|n| format!("s{n}.be ")).collect();
    let opened = opened(mail(&format!("<a href='https://example.org/'>{sites}</a>")));
    assert_eq!(opened.original.expect("a page").links["https://example.org/"].len(), 1);
    assert!(!opened.body.scam.is_empty(), "a link that names other sites is still a sign");
}

#[test]
fn links_side_by_side_do_not_each_get_a_copy_of_all_the_text() {
    // Inside 40 other links they share the text around them.
    let around: String = (0..40).map(|n| format!("<a href='https://o{n}.example/'><table><tr><td>")).collect();
    let inside: String = (0..20_000).map(|n| format!("<a href='https://example.org/{n}'>x</a>")).collect();
    let html = format!("{around}www.bank.be {}{inside}", "word ".repeat(12_000));
    let page = opened(mail(&html)).original.expect("a page");
    let bytes: usize = page.links.values().flatten().map(String::len).sum();
    assert!(bytes < 64 * 1024 * 1024, "{bytes} bytes of text for the links");
    assert!(page.links["https://example.org/7"][0].contains("www.bank.be"), "the check still sees the site");
}

#[test]
fn styles_for_paper_or_a_phone_hide_nothing_in_the_text() {
    let html = "<style media=print>.a{display:none}</style><style media='only screen and (max-width:600px)'>.b{display:none}</style>\
                <style media=''>.c{display:none}</style><style media='screen'>.d{display:none}</style>\
                <p class=a>on screen</p><p class=b>on a PC</p><p class=c>three</p><p class=d>four</p>";
    let text = opened(mail(html)).body.text;
    assert_eq!(text.split_whitespace().collect::<Vec<_>>().join(" "), "on screen on a PC");
}

// The mails below come from the review of 23 Dec 2026.

#[test]
fn brackets_in_a_style_sheet_stay_quick() {
    // Every `(` read ahead to the `)` at the end, and each `]` started that over: 89 s for
    // 976 KB. `:not` read ahead the same way.
    for unit in ["(]", ":not(]"] {
        let html = format!("<style>{}){{}}</style><p>hi</p>", unit.repeat(1_000_000 / unit.len()));
        // Not `opened`: a slow machine may cut so much text by the clock in one reading only.
        let start = Instant::now();
        let opened = open_mail(&two_parts(&html, "<p>second</p>"), 0);
        assert!(start.elapsed() < QUICK, "{unit}: took {:?}", start.elapsed());
        assert!(page_of(&opened).contains("second"), "{unit}");
        let (page, _) = safe_page(&html);
        let start = Instant::now();
        print_page("x", &[], Some(&page), "");
        assert!(start.elapsed() < QUICK, "{unit}: print took {:?}", start.elapsed());
    }
}

#[test]
fn many_references_stay_quick_and_are_bounded() {
    // Each id was looked up in the list of all earlier ones, on every open and in every sync.
    let refs: String = (0..40_000).map(|i| format!("<{i:07}@x.example>\r\n ")).collect();
    let raw = format!("Message-ID: <m@x>\r\nReferences: {refs}<0000000@x.example> <last@x>\r\n\r\nhi");
    let start = Instant::now();
    let headers = rustle_protocol::headers::parse(raw.as_bytes());
    assert!(start.elapsed() < Duration::from_secs(3), "{:?}", start.elapsed());
    assert_eq!(headers.references.len(), 1_000, "a thread needs no more");
    assert_eq!(headers.references[0], "<0000000@x.example>", "where the thread started");
    assert_eq!(headers.references[999], "<last@x>", "what is answered");
}

#[test]
fn deep_quotes_and_lists_do_not_multiply_the_text() {
    // Every level put its marks in front of every line: 982 KB of mail made 129 MB of text.
    for (open, close) in [
        ("<blockquote>", "</blockquote>"),
        ("<ul><li>", "</li></ul>"),
        ("<ol start=999999999999><li>", "</li></ol>"),
        ("<dl><dd>", "</dd></dl>"),
        ("<blockquote><h6>", "</h6></blockquote>"),
    ] {
        let html = format!("{}<pre>{}</pre>{}", open.repeat(120), "a\n".repeat(20_000), close.repeat(120));
        let text = opened(mail(&html)).body.text;
        assert!(text.len() < 2 * 1024 * 1024, "{open}: {} KB of text", text.len() / 1024);
        assert_eq!(text.matches('a').count(), 20_000, "{open}: every line is still there");
    }
}

#[test]
fn a_quote_a_few_levels_deep_keeps_all_its_marks() {
    let html = format!("{}<p>deep</p>", "<blockquote>".repeat(12));
    assert_eq!(opened(mail(&html)).body.text, format!("{} deep", ">".repeat(12)));
}

#[test]
fn a_mail_of_millions_of_lines_is_cut_with_a_note() {
    // 8.8 MB of short lines took 1.4 GB: nothing limited the lines of plain text.
    let lines = "a\r\n".repeat(300_000);
    let plain = format!("From: a@example.org\r\nSubject: x\r\n\r\n{lines}").into_bytes();
    let parts = format!(
        "Content-Type: multipart/mixed; boundary=b1\r\n\r\n\
         --b1\r\nContent-Type: text/plain\r\n\r\n{half}\r\n--b1\r\nContent-Type: text/plain\r\n\r\n{half}\r\n--b1--\r\n",
        half = "a\r\n".repeat(150_000)
    )
    .into_bytes();
    let cut_with_a_note = |kind: &str, lines: &[rustle_domain::BodyLine]| {
        assert!(lines.len() <= 200_001, "{kind}: {} lines", lines.len());
        assert!(lines.last().expect("lines").text().contains(CUT), "{kind}: the mail says it was cut");
    };
    for (kind, raw) in [("plain", plain), ("two parts", parts)] {
        let body = opened(raw).body;
        cut_with_a_note(kind, &body.lines);
        assert!(body.lines.len() > 199_000, "{kind}: {} lines", body.lines.len());
    }
    // Reading this much HTML is also limited by the clock, so a slow machine cuts earlier.
    let preformatted = mail(&format!("<pre>{lines}</pre><p>after</p>"));
    let styled = mail(&format!("<div style='white-space:pre'>{lines}</div>"));
    for (kind, raw) in [("pre", preformatted), ("styled", styled)] {
        cut_with_a_note(kind, &open_mail(&raw, 0).body.lines);
    }
}
