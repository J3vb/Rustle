//! Previews of Word (.docx) and Excel (.xlsx) attachments: the text of a document, the
//! first rows of a sheet. Read here, in Rust, from the file's own XML: no Office program
//! and no Windows preview handler ever opens a file someone mailed, and nothing is
//! written to disk. Old .doc/.xls files have no preview.

use std::io::{Cursor, Read};

use roxmltree::{Document, Node};
use rustle_protocol::bounded_xml::{self, XmlError};

mod spreadsheet;

/// Bigger attachments get no preview.
pub const MAX_BYTES: usize = 25 * 1024 * 1024;
/// At most this much of one part of the file is unpacked (a small zip can unpack to gigabytes).
const MAX_PART: u64 = 8 * 1024 * 1024;
/// At most this many XML nodes in one part (keeps memory and time small).
const MAX_NODES: u32 = 500_000;
pub const MAX_PARAGRAPHS: usize = 60;
pub const MAX_ROWS: usize = 40;
pub const MAX_COLS: usize = 12;
const MAX_CELL: usize = 200;
const MAX_PARAGRAPH: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Word,
    Excel,
}

/// Which kind of Office file an attachment is, by name or type.
pub fn kind(filename: &str, mime: &str) -> Option<Kind> {
    let name = filename.to_ascii_lowercase();
    if name.ends_with(".docx") || mime == "application/vnd.openxmlformats-officedocument.wordprocessingml.document" {
        Some(Kind::Word)
    } else if name.ends_with(".xlsx") || mime == "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" {
        Some(Kind::Excel)
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Preview {
    /// Paragraphs of text; `more` when the document goes on.
    Document { paragraphs: Vec<String>, more: bool },
    /// The first sheet: its name, the rows from the top (empty cells as ""), and whether there is more.
    Sheet { name: String, rows: Vec<Vec<String>>, more_rows: bool, more_cols: bool },
}

pub fn preview(data: &[u8], kind: Kind) -> Result<Preview, String> {
    if data.len() > MAX_BYTES {
        return Err("too big for a preview".into());
    }
    let mut zip =
        zip::ZipArchive::new(Cursor::new(data)).map_err(|_| "this is not a Word or Excel file".to_string())?;
    match kind {
        Kind::Word => word(&mut zip),
        Kind::Excel => excel(&mut zip),
    }
}

type Zip<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;

fn part(zip: &mut Zip, name: &str) -> Result<Option<String>, String> {
    let file = match zip.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(_) => return Err("the file is damaged".into()),
    };
    let mut text = String::new();
    let mut limited = file.take(MAX_PART + 1);
    limited.read_to_string(&mut text).map_err(|_| "the file is damaged".to_string())?;
    if text.len() as u64 > MAX_PART {
        return Err("too big for a preview".into());
    }
    Ok(Some(text))
}

fn xml(text: &str) -> Result<Document<'_>, String> {
    // The reader refuses DTDs, so no entity tricks (billion laughs, outside files), and
    // XML that would cost it too much memory is refused before it starts.
    bounded_xml::read(text, MAX_NODES).map_err(|e| match e {
        XmlError::TooCostly | XmlError::Unreadable(roxmltree::Error::NodesLimitReached) => {
            "too big for a preview".to_string()
        }
        XmlError::Unreadable(_) => "the file is damaged".to_string(),
    })
}

fn is(node: &Node, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name
}

fn short(mut text: String, max: usize) -> String {
    if text.chars().nth(max).is_some() {
        text = text.chars().take(max - 1).collect::<String>() + "…";
    }
    text
}

/// Is `node` inside `outer` (by place in the file; no walk up, which is slow when deep)?
fn within(node: &Node, outer: Option<std::ops::Range<usize>>) -> bool {
    outer.is_some_and(|o| node.range().start < o.end)
}

fn word(zip: &mut Zip) -> Result<Preview, String> {
    let text = part(zip, "word/document.xml")?.ok_or("this is not a Word file")?;
    let doc = xml(&text)?;
    let mut paragraphs = Vec::new();
    let mut more = false;
    let mut outer = None;
    for p in doc.descendants().filter(|n| is(n, "p")) {
        // A paragraph inside a table cell or text box also counts; nested ones are read once.
        if within(&p, outer.clone()) {
            continue;
        }
        outer = Some(p.range());
        let mut line = String::new();
        let mut equation = None;
        for n in p.descendants() {
            if within(&n, equation.clone()) {
                continue;
            }
            if is(&n, "oMath") || is(&n, "oMathPara") || is(&n, "f") {
                // A fraction must not collapse to the digits of its numerator and denominator.
                equation = Some(n.range());
                line.push_str("[equation]");
                more = true;
            } else if is(&n, "t") {
                line.push_str(n.text().unwrap_or(""));
            } else if is(&n, "tab") {
                line.push('\t');
            } else if is(&n, "br") || is(&n, "cr") {
                line.push('\n');
            }
            if line.len() > MAX_PARAGRAPH * 4 {
                break;
            }
        }
        more |= line.chars().nth(MAX_PARAGRAPH).is_some();
        let line = short(line, MAX_PARAGRAPH);
        if paragraphs.len() == MAX_PARAGRAPHS {
            more = true;
            break;
        }
        paragraphs.push(line);
    }
    // No empty lines at the end.
    while paragraphs.last().is_some_and(|p: &String| p.trim().is_empty()) {
        paragraphs.pop();
    }
    Ok(Preview::Document { paragraphs, more })
}

/// "C7" → column 2 (from 0).
fn column(reference: &str) -> Option<usize> {
    let letters: String = reference.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let n = letters.to_ascii_uppercase().bytes().fold(0usize, |n, b| n * 26 + (b - b'A' + 1) as usize);
    Some(n - 1)
}

fn excel(zip: &mut Zip) -> Result<Preview, String> {
    let book = part(zip, "xl/workbook.xml")?.ok_or("this is not an Excel file")?;
    let book = xml(&book)?;
    let (name, path) = spreadsheet::visible_sheet(zip, &book)?;
    let formats = spreadsheet::Formats::new(zip, &book)?;
    let shared: Vec<String> = match part(zip, "xl/sharedStrings.xml")? {
        Some(text) => {
            let doc = xml(&text)?;
            doc.root_element()
                .children()
                .filter(|n| is(n, "si"))
                .map(|si| {
                    // Rich text has several runs; phonetic hints (rPh) are not part of the text.
                    let mut hint = None;
                    let mut text = String::new();
                    for n in si.descendants() {
                        if is(&n, "rPh") && !within(&n, hint.clone()) {
                            hint = Some(n.range());
                        } else if is(&n, "t") && !within(&n, hint.clone()) {
                            text.push_str(n.text().unwrap_or(""));
                            if text.len() > MAX_CELL * 4 {
                                break;
                            }
                        }
                    }
                    short(text, MAX_CELL)
                })
                .collect()
        }
        None => Vec::new(),
    };
    let sheet = part(zip, &path)?.ok_or("the first sheet is missing")?;
    let sheet = xml(&sheet)?;
    let hidden = spreadsheet::hidden_columns(&sheet)?;
    let mut rows: Vec<Vec<String>> = Vec::new();
    let (mut more_rows, mut more_cols) = (false, false);
    let mut outer_row = None;
    let mut next_row = 1;
    for row in sheet.descendants().filter(|n| is(n, "row")) {
        if within(&row, outer_row.clone()) {
            continue;
        }
        outer_row = Some(row.range());
        let number: usize = row.attribute("r").and_then(|r| r.parse().ok()).unwrap_or(next_row);
        if number == 0 {
            continue;
        }
        if number > MAX_ROWS {
            more_rows = true;
            break;
        }
        next_row = number + 1;
        if spreadsheet::hidden(row) {
            continue;
        }
        while rows.len() < number {
            rows.push(Vec::new());
        }
        let cells = &mut rows[number - 1];
        let mut next_column = 0;
        for c in row.children().filter(|n| is(n, "c")) {
            let col = c.attribute("r").and_then(column).unwrap_or(next_column);
            next_column = col + 1;
            if col >= MAX_COLS {
                more_cols = true;
                continue;
            }
            if hidden[col] {
                continue;
            }
            let value = c.children().find(|n| is(n, "v")).and_then(|v| v.text()).unwrap_or("");
            let text = match c.attribute("t") {
                _ if value.is_empty() && c.children().any(|n| is(&n, "f")) => "[no result]".to_string(),
                None | Some("n") => formats.number(c, value),
                Some("s") => value.parse::<usize>().ok().and_then(|i| shared.get(i)).cloned().unwrap_or_default(),
                Some("inlineStr") => {
                    let mut text = String::new();
                    for t in c.descendants().filter(|n| is(n, "t")).filter_map(|n| n.text()) {
                        text.push_str(t);
                        if text.len() > MAX_CELL * 4 {
                            break;
                        }
                    }
                    text
                }
                Some("b") => if value == "1" { "TRUE" } else { "FALSE" }.into(),
                _ => value.to_string(),
            };
            while cells.len() <= col {
                cells.push(String::new());
            }
            cells[col] = short(text, MAX_CELL);
        }
    }
    while rows.last().is_some_and(|r| r.iter().all(|c| c.is_empty())) {
        rows.pop();
    }
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    for r in &mut rows {
        r.resize(width, String::new());
    }
    Ok(Preview::Sheet { name, rows, more_rows, more_cols })
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use super::*;

    pub fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut out);
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        out.into_inner()
    }

    const W: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;

    pub fn sample_docx() -> Vec<u8> {
        let doc = format!(
            r#"<w:document {W}><w:body>
            <w:p><w:r><w:t>Offer for </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>shelves</w:t></w:r></w:p>
            <w:p><w:r><w:t>Price</w:t><w:tab/><w:t>€ 120</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>In a table</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
            <w:p/>
            </w:body></w:document>"#
        );
        zip_of(&[("word/document.xml", &doc)])
    }

    pub fn sample_xlsx() -> Vec<u8> {
        zip_of(&[
            (
                "xl/workbook.xml",
                r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
                 xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
                 <sheets><sheet name="Budget" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
                 <Relationship Id="rId1" Target="worksheets/data.xml"/></Relationships>"#,
            ),
            (
                "xl/sharedStrings.xml",
                r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
                 <si><t>Item</t></si><si><r><t>Pri</t></r><r><t>ce</t></r></si><si><t>Shelf</t></si></sst>"#,
            ),
            (
                "xl/worksheets/data.xml",
                r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
                 <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
                 <row r="3"><c r="A3" t="s"><v>2</v></c><c r="C3"><v>120.5</v></c><c r="D3" t="b"><v>1</v></c></row>
                 </sheetData></worksheet>"#,
            ),
        ])
    }

    #[test]
    fn a_word_file_shows_its_paragraphs_with_tables_and_tabs() {
        let Preview::Document { paragraphs, more } = preview(&sample_docx(), Kind::Word).unwrap() else { panic!() };
        assert_eq!(paragraphs, vec!["Offer for shelves", "Price\t€ 120", "In a table"]);
        assert!(!more);
    }

    #[test]
    fn an_excel_file_shows_its_first_sheet_as_rows() {
        let Preview::Sheet { name, rows, more_rows, more_cols } = preview(&sample_xlsx(), Kind::Excel).unwrap() else {
            panic!()
        };
        assert_eq!(name, "Budget");
        assert_eq!(
            rows,
            vec![
                vec!["Item".to_string(), "Price".into(), "".into(), "".into()],
                vec!["".into(), "".into(), "".into(), "".into()],
                vec!["Shelf".into(), "".into(), "120.5".into(), "TRUE".into()],
            ]
        );
        assert!(!more_rows && !more_cols);
    }

    #[test]
    fn long_files_are_cut_and_say_so() {
        let paras: String = (0..100).map(|i| format!("<w:p><w:r><w:t>Line {i}</w:t></w:r></w:p>")).collect();
        let doc = zip_of(&[("word/document.xml", &format!("<w:document {W}><w:body>{paras}</w:body></w:document>"))]);
        let Preview::Document { paragraphs, more } = preview(&doc, Kind::Word).unwrap() else { panic!() };
        assert_eq!(paragraphs.len(), MAX_PARAGRAPHS);
        assert!(more);
    }

    /// Mail is from strangers: a file may be anything.
    #[test]
    fn broken_and_hostile_files_give_no_preview_and_no_panic() {
        assert!(preview(b"not a zip", Kind::Word).is_err());
        assert!(preview(&zip_of(&[("other.xml", "<a/>")]), Kind::Word).is_err());
        assert!(preview(&zip_of(&[("word/document.xml", "<w:document")]), Kind::Word).is_err());
        let entities = r#"<!DOCTYPE d [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;">]><d>&b;</d>"#;
        assert!(preview(&zip_of(&[("word/document.xml", entities)]), Kind::Word).is_err(), "no DTDs");
        // A sheet that points outside the workbook folder is not followed.
        let sneaky = zip_of(&[
            (
                "xl/workbook.xml",
                r#"<workbook xmlns:r="urn:relationships"><sheets><sheet name="S" r:id="x"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="x" Target="../../secret.xml"/></Relationships>"#,
            ),
            ("secret.xml", "<worksheet><sheetData><row r=\"1\"><c><v>secret</v></c></row></sheetData></worksheet>"),
        ]);
        assert!(preview(&sneaky, Kind::Excel).is_err());
        // A part that unpacks to more than the limit.
        let huge = format!(
            "<w:document {W}><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>",
            "a".repeat(MAX_PART as usize + 10)
        );
        assert!(preview(&zip_of(&[("word/document.xml", &huge)]), Kind::Word).is_err());
    }

    fn sheet_with(rows: &str, shared: &str) -> Vec<u8> {
        zip_of(&[
            ("xl/workbook.xml", r#"<workbook><sheets><sheet name="S"/></sheets></workbook>"#),
            ("xl/sharedStrings.xml", shared),
            ("xl/worksheets/sheet1.xml", &format!("<worksheet><sheetData>{rows}</sheetData></worksheet>")),
        ])
    }

    /// Review: a row numbered 0 crashed the app.
    #[test]
    fn a_row_numbered_zero_is_skipped() {
        let data = sheet_with(r#"<row r="0"><c><v>x</v></c></row><row r="1"><c><v>1</v></c></row>"#, "<sst/>");
        let Ok(Preview::Sheet { rows, .. }) = preview(&data, Kind::Excel) else { panic!() };
        assert_eq!(rows, vec![vec!["1".to_string()]]);
    }

    /// Review: very deep nesting made the reading take hours, many nodes took lots of memory.
    #[test]
    fn deep_and_huge_files_are_quick() {
        let started = std::time::Instant::now();
        let deep = 200_000;
        let shared = format!("<sst><si>{}x{}</si></sst>", "<t>".repeat(deep), "</t>".repeat(deep));
        let data = sheet_with(r#"<row r="1"><c t="s"><v>0</v></c></row>"#, &shared);
        assert!(preview(&data, Kind::Excel).is_ok());
        let doc = format!(
            "<w:document {W}><w:body>{}<w:t>x</w:t>{}</w:body></w:document>",
            "<w:p>".repeat(deep),
            "</w:p>".repeat(deep)
        );
        let Ok(Preview::Document { paragraphs, .. }) = preview(&zip_of(&[("word/document.xml", &doc)]), Kind::Word)
        else {
            panic!()
        };
        assert_eq!(paragraphs, vec!["x".to_string()]);
        let many = format!("<w:document {W}><w:body>{}</w:body></w:document>", "<a/>".repeat(MAX_NODES as usize + 1));
        assert_eq!(
            preview(&zip_of(&[("word/document.xml", &many)]), Kind::Word).err().as_deref(),
            Some("too big for a preview")
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "{:?}", started.elapsed());
    }

    /// Review finding A7: 1 MB of XML with 4000 namespace prefixes in use and 60,000 small
    /// elements that each add one took half a gigabyte to read; 8 MB ends Rustle.
    #[test]
    fn a_file_that_asks_for_gigabytes_of_namespace_copies_gets_no_preview() {
        let level = |l: usize| (0..200).map(|i| format!(" xmlns:p{l}x{i}=\"u\"")).collect::<String>();
        let open: String = (0..20).map(|l| format!("<l{}>", level(l))).collect();
        let doc = format!(
            "<w:document {W}><w:body>{open}{}{}</w:body></w:document>",
            "<a xmlns:b=\"c\"/>".repeat(2000),
            "</l>".repeat(20)
        );
        assert_eq!(
            preview(&zip_of(&[("word/document.xml", &doc)]), Kind::Word).err().as_deref(),
            Some("too big for a preview")
        );
    }

    #[test]
    fn a_very_long_paragraph_is_cut() {
        let doc = format!(
            "<w:document {W}><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>",
            "a".repeat(100_000)
        );
        let data = zip_of(&[("word/document.xml", &doc)]);
        let Preview::Document { paragraphs, more } = preview(&data, Kind::Word).unwrap() else { panic!() };
        assert_eq!(paragraphs[0].chars().count(), MAX_PARAGRAPH);
        assert!(more);
    }

    #[test]
    fn math_is_marked_instead_of_joining_numerator_and_denominator() {
        let doc = r#"<document><p><oMath><f><num><t>1</t></num><den><t>2</t></den></f></oMath></p></document>"#;
        let data = zip_of(&[("word/document.xml", doc)]);
        let Preview::Document { paragraphs, more } = preview(&data, Kind::Word).unwrap() else { panic!() };
        assert_eq!(paragraphs, ["[equation]"]);
        assert!(more);
    }

    #[test]
    fn column_letters() {
        assert_eq!(column("A1"), Some(0));
        assert_eq!(column("C7"), Some(2));
        assert_eq!(column("AA10"), Some(26));
        assert_eq!(column("12"), None);
    }

    #[test]
    fn office_kinds_by_name_or_type() {
        assert_eq!(kind("Offer.DOCX", ""), Some(Kind::Word));
        assert_eq!(kind("x", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"), Some(Kind::Excel));
        assert_eq!(kind("old.doc", "application/msword"), None);
    }

    #[test]
    fn nested_rows_long_inline_str_and_dirty_sheet_name_are_bounded() {
        // Nested <row> inside <row> must stay O(N) and not clear outer row state prematurely.
        let nested = format!(
            "<row r=\"1\"><c t=\"inlineStr\"><is><t>ok</t></is></c>{}{}</row>",
            "<row>".repeat(5_000),
            "</row>".repeat(5_000)
        );
        let big_inline = format!("<row r=\"2\"><c t=\"inlineStr\"><is><t>{}</t></is></c></row>", "a".repeat(20_000));
        let data = zip_of(&[
            (
                "xl/workbook.xml",
                &format!(r#"<workbook><sheets><sheet name="{}&#x202E;x"/></sheets></workbook>"#, "S".repeat(200)),
            ),
            ("xl/sharedStrings.xml", "<sst/>"),
            (
                "xl/worksheets/sheet1.xml",
                &format!("<worksheet><sheetData>{nested}{big_inline}</sheetData></worksheet>"),
            ),
        ]);
        let Ok(Preview::Sheet { name, rows, .. }) = preview(&data, Kind::Excel) else { panic!() };
        assert!(name.chars().count() <= 101 && !name.contains('\u{202E}'), "{name}");
        assert_eq!(rows[0][0], "ok");
        assert!(rows[1][0].chars().count() <= MAX_CELL + 1);
    }
}
