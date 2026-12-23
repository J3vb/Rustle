//! No word a browser shows may be missing from the text view, whatever lists, lists of terms,
//! tables and quotes it stands in, and no word the mail hides may show up there.

use rustle_protocol::mime::open_mail;

fn text_of(html: &str) -> String {
    let raw = format!("Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    // Struck-through letters carry U+0336; take it out so words can be found.
    open_mail(raw.as_bytes(), 0).body.text.replace('\u{336}', "")
}

/// Review 23 Dec 2026 (PROTOCOL-R2-1): the text converter read the prepared page a second
/// time, and that reading moved text out of the items of a list, where it was dropped.
#[test]
fn text_in_and_after_a_list_inside_a_list_stays() {
    let cases = [
        "<ol><li>one<ol><li>sub</li><ul><li>dot</li></ul></ol>AMOUNT due</li><li>two</li></ol>",
        "<ol><li>one<ol><li>sub</li><div>note</div></ol><p>AMOUNT due</p></li></ol>",
        "<ol><li>one<ol><li>sub</li><ul><li>AMOUNT</li></ul></ol></li></ol>",
        "<dl><dd>one<dl><dt>two</dt><p>AMOUNT</p></dl></dd></dl>",
        "<dl><dt>one<dl><dd>two</dd><p>note</p></dl>AMOUNT</dt></dl>",
        // No list gets another name here: reading the page again did it by itself.
        "<ol><li>one<table><li>two</li></table>AMOUNT</li></ol>",
        "<dl><dd>one<table><dd>two</dd></table>AMOUNT</dd></dl>",
    ];
    let lost: Vec<_> =
        cases.iter().map(|html| (html, text_of(html))).filter(|(_, text)| !text.contains("AMOUNT")).collect();
    assert!(lost.is_empty(), "{lost:#?}");
}

/// One way to nest: `{}` is where the next one goes, `a`, `b` and `c` are words of its own.
/// Written so that a browser keeps everything inside the outer element.
const SHAPES: &[&str] = &[
    "<ul><li>a {} b</li><li>c</li></ul>",
    "<ol><li>a {} b</li><li>c</li></ol>",
    "<ol><li>a</li> b {} c</ol>",
    "<ol><li>a</li><ul><li>b</li></ul>{}<li>c</li></ol>",
    "<ol><li>a<ol>{}</ol>b</li><li>c</li></ol>",
    "<ol><li>a<ol><li>b</li>{}</ol>c</li></ol>",
    "<ol><div><li>a {}</li></div>b<p>c</p></ol>",
    "<ul>a {} b<li>c</li></ul>",
    "<dl><dt>a</dt><dd>b {} c</dd></dl>",
    "<dl><dt>a {} b</dt><dd>c</dd></dl>",
    "<dl><dt>a</dt> b {} <dd>c</dd></dl>",
    "<dl><div><dt>a</dt><dd>{} b</dd></div>c</dl>",
    "<dl><dd>a<dl>{}</dl>b</dd><dt>c</dt></dl>",
    "<table><tr><td>a {} b</td><td>c</td></tr></table>",
    "<table><tr><td>a</td><td>{}</td><td>b</td></tr><tr><td>c</td></tr></table>",
    "<table><caption>a {}</caption><tr><td>b</td></tr><tfoot><tr><td>c</td></tr></tfoot></table>",
    "<blockquote>a {} b<p>c</p></blockquote>",
    "<div>a {} b<span>c</span></div>",
    "<h2><div>a {} b</div>c</h2>",
];

const SHEET: &str = "<style>.gone{display:none} [data-gone]{max-height:0;overflow:hidden}</style>";

/// Which part of a mail the sheet hides.
#[derive(Clone, Copy)]
enum Hide {
    Nothing,
    /// The outer element of the shape at this level, with all that is in it.
    Level(usize),
    /// An element of its own next to what is nested at this level.
    Beside(usize),
}

/// The shapes put inside each other, with the words a browser shows and those it does not.
fn mail(shapes: &[usize], hide: Hide) -> (String, Vec<String>, Vec<String>) {
    let (mut shown, mut hidden) = (Vec::new(), Vec::new());
    let mut count = 0;
    let mut word = |list: &mut Vec<String>| {
        count += 1;
        let word = format!("w{count}q");
        list.push(word.clone());
        word
    };
    let mut html = word(match hide {
        Hide::Level(_) => &mut hidden,
        _ => &mut shown,
    });
    for (level, &shape) in shapes.iter().enumerate().rev() {
        let gone = matches!(hide, Hide::Level(at) if level >= at);
        let mut next = SHAPES[shape].to_string();
        for letter in ["a", "b", "c"] {
            // A word of the shape stands alone between spaces and tags.
            for (before, after) in [(">", " "), (">", "<"), (" ", " "), (" ", "<")] {
                let found = format!("{before}{letter}{after}");
                if next.contains(&found) {
                    let new = word(if gone { &mut hidden } else { &mut shown });
                    next = next.replacen(&found, &format!("{before}{new}{after}"), 1);
                    break;
                }
            }
        }
        if matches!(hide, Hide::Beside(at) if at == level) {
            html = format!("<div data-gone>{}</div>{html}", word(&mut hidden));
        }
        next = next.replace("{}", &html);
        if matches!(hide, Hide::Level(at) if at == level) {
            let end = next.find('>').unwrap_or_default();
            next.insert_str(end, " class=gone");
        }
        html = next;
    }
    (format!("{SHEET}{html}"), shown, hidden)
}

/// What is wrong with the text view of one mail, if anything.
fn wrong(shapes: &[usize], hide: Hide) -> Option<String> {
    let (html, shown, hidden) = mail(shapes, hide);
    let text = text_of(&html);
    let lost: Vec<_> = shown.iter().filter(|word| !text.contains(word.as_str())).collect();
    let leaked: Vec<_> = hidden.iter().filter(|word| text.contains(word.as_str())).collect();
    (!lost.is_empty() || !leaked.is_empty()).then(|| format!("lost {lost:?}, shown though hidden {leaked:?}: {html}"))
}

fn report(failures: Vec<String>, of: usize) {
    let first: Vec<_> = failures.iter().take(5).collect();
    assert!(failures.is_empty(), "{} of {of} mails are wrong, first: {first:#?}", failures.len());
}

#[test]
fn no_word_is_lost_in_any_three_levels_of_lists_tables_and_quotes() {
    let n = SHAPES.len();
    let (mut failures, mut of) = (Vec::new(), 0);
    for i in 0..n * n * n {
        let shapes = [i / (n * n), i / n % n, i % n];
        // Every nesting as it is, and once with one of its levels hidden.
        let hide = if i % 2 == 0 { Hide::Level(1 + i / 2 % 2) } else { Hide::Beside(i / 2 % 3) };
        for hide in [Hide::Nothing, hide] {
            of += 1;
            failures.extend(wrong(&shapes, hide));
        }
    }
    report(failures, of);
}

/// Past 20 levels of quotes, lists and headings the outer ones keep their shape and the
/// inner ones become plain blocks.
#[test]
fn no_word_is_lost_in_nesting_deeper_than_the_converter_gets() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut below = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let mut failures = Vec::new();
    for case in 0..90 {
        let shapes: Vec<usize> = (0..24 + below(12)).map(|_| below(SHAPES.len())).collect();
        let hide = match case % 3 {
            0 => Hide::Nothing,
            1 => Hide::Level(18 + below(6)),
            _ => Hide::Beside(18 + below(6)),
        };
        failures.extend(wrong(&shapes, hide));
    }
    report(failures, 90);
}

fn lines_of(html: &str) -> Vec<String> {
    text_of(html).lines().map(str::trim_end).filter(|line| !line.is_empty()).map(str::to_string).collect()
}

/// Joining a row takes the tables in its cells apart, and a part of one can stay behind by
/// itself. The converter must not see it as a table part, or it gives up on the whole mail.
#[test]
fn a_joined_row_with_a_leftover_table_part_is_still_converted() {
    let html = "<p><b>Order</b></p><table><tr><td>soup<table><tr style='visibility:hidden'><td>of the day</td></tr>\
                </table></td><td>AMOUNT</td></tr></table>";
    let raw = format!("Subject: x\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{html}\r\n");
    let lines = open_mail(raw.as_bytes(), 0).body.lines;
    // The plain text the view falls back on has no bold.
    assert!(lines.iter().flat_map(|line| &line.spans).any(|span| span.bold && span.text == "Order"), "{lines:#?}");
    assert_eq!(lines_of(html), ["Order", "soupof the day\u{20}\u{20}\u{20}AMOUNT"]);
}

#[test]
fn a_caption_inside_a_row_stays_where_the_mail_has_it() {
    let html = "<table><tr><td><table><caption>one</caption></table></td><td>two</td><td>three</td></tr></table>";
    assert_eq!(lines_of(html), ["one", "two", "three"]);
}

/// The first line break after `<pre>` counts for nothing, and this view has always left out
/// a second one too.
#[test]
fn a_block_of_typed_text_starts_on_the_line_of_its_bullet() {
    assert_eq!(lines_of("<ul><li><pre>\n\nx</pre></li></ul>"), ["• x"]);
    assert_eq!(lines_of("<ul><li><pre>\n<!--c-->\nx</pre></li></ul>"), ["• x"]);
}
