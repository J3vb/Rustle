//! Visibility and number formats for the bounded Excel preview.

use chrono::NaiveDate;

use super::{Document, MAX_COLS, Node, Zip, is, part, short, xml};

pub(super) fn hidden(node: Node<'_, '_>) -> bool {
    matches!(node.attribute("hidden"), Some("1" | "true" | "on"))
}

/// Resolve the visible sheet's own relationship. A broken relationship must
/// never silently fall back to a potentially hidden first worksheet.
pub(super) fn visible_sheet(zip: &mut Zip, book: &Document<'_>) -> Result<(String, String), String> {
    let (index, first) = book
        .descendants()
        .filter(|n| is(n, "sheet"))
        .enumerate()
        .find(|(_, n)| matches!(n.attribute("state"), None | Some("visible")))
        .ok_or("the workbook has no visible sheets")?;
    let name = short(crate::attachments::display_name(first.attribute("name").unwrap_or("Sheet")), 100);
    let rel = first
        .attributes()
        .find(|a| a.name() == "id" && a.namespace().is_some_and(|ns| ns.contains("relationships")))
        .map(|a| a.value());
    let Some(rel) = rel else {
        return if index == 0 {
            Ok((name, "xl/worksheets/sheet1.xml".into()))
        } else {
            Err("the visible sheet has no relationship".into())
        };
    };
    let rels = part(zip, "xl/_rels/workbook.xml.rels")?.ok_or("missing sheet relationships")?;
    let rels = xml(&rels)?;
    let target = rels
        .descendants()
        .find(|n| is(n, "Relationship") && n.attribute("Id") == Some(rel))
        .filter(|n| !matches!(n.attribute("TargetMode"), Some("External")))
        .and_then(|n| n.attribute("Target"))
        .ok_or("missing visible sheet")?;
    let target = target.trim_start_matches('/').trim_start_matches("xl/");
    if !target.starts_with("worksheets/") || target.contains("..") {
        return Err("unsupported sheet location".into());
    }
    Ok((name, format!("xl/{target}")))
}

pub(super) fn hidden_columns(sheet: &Document<'_>) -> Result<[bool; MAX_COLS], String> {
    let mut columns = [false; MAX_COLS];
    for col in sheet.descendants().filter(|n| is(n, "col") && hidden(*n)) {
        let bound = |attr| col.attribute(attr).and_then(|s| s.parse::<usize>().ok()).ok_or("bad hidden column");
        let (min, max) = (bound("min")?, bound("max")?);
        if min == 0 || max < min {
            return Err("invalid hidden column range".into());
        }
        if min <= MAX_COLS {
            columns[min - 1..max.min(MAX_COLS)].fill(true);
        }
    }
    Ok(columns)
}

pub(super) struct Formats {
    ids: Vec<u32>,
    mac_epoch: bool,
}

impl Formats {
    pub(super) fn new(zip: &mut Zip, book: &Document<'_>) -> Result<Self, String> {
        let mac_epoch = book
            .descendants()
            .find(|n| is(n, "workbookPr"))
            .is_some_and(|n| matches!(n.attribute("date1904"), Some("1" | "true")));
        let mut ids = Vec::new();
        if let Some(styles) = part(zip, "xl/styles.xml")? {
            let styles = xml(&styles)?;
            if let Some(xfs) = styles.descendants().find(|n| is(n, "cellXfs")) {
                for xf in xfs.children().filter(|n| is(n, "xf")) {
                    ids.push(xf.attribute("numFmtId").and_then(|s| s.parse().ok()).unwrap_or(0));
                }
            }
        }
        Ok(Self { ids, mac_epoch })
    }

    pub(super) fn number(&self, cell: Node<'_, '_>, value: &str) -> String {
        if value.is_empty() {
            return String::new();
        }
        let style = cell.attribute("s").unwrap_or("0").parse::<usize>().unwrap_or(usize::MAX);
        let id = self.ids.get(style).copied().unwrap_or(if style == 0 { 0 } else { u32::MAX });
        let Some(n) = value.parse::<f64>().ok().filter(|n| n.is_finite()) else { return value.into() };
        match id {
            0 => value.into(),
            9 if (n * 100.).is_finite() => format!("{:.0}%", n * 100.),
            10 if (n * 100.).is_finite() => format!("{:.2}%", n * 100.),
            14..=22 if (0.0..3_000_000.0).contains(&n) => {
                self.date_time(id, n).unwrap_or_else(|| format!("raw {value}"))
            }
            _ => format!("raw {value}"),
        }
    }

    fn date_time(&self, id: u32, n: f64) -> Option<String> {
        let days = n.floor() as i64;
        let time = chrono::NaiveTime::from_num_seconds_from_midnight_opt((n.fract() * 86400.).round() as u32, 0)?;
        if (18..=21).contains(&id) {
            return Some(time.to_string());
        }
        // Excel's 1900 calendar includes a fictitious leap day at serial 60.
        let start = if self.mac_epoch {
            NaiveDate::from_ymd_opt(1904, 1, 1)?
        } else if days == 60 {
            return None;
        } else if days < 60 {
            NaiveDate::from_ymd_opt(1899, 12, 31)?
        } else {
            NaiveDate::from_ymd_opt(1899, 12, 30)?
        };
        let date = start.checked_add_signed(chrono::Duration::days(days))?;
        Some(if id == 22 { format!("{date} {time}") } else { date.to_string() })
    }
}

#[cfg(test)]
mod tests {
    use crate::office::tests::zip_of;
    use crate::office::{Kind, Preview, preview};

    #[test]
    fn skips_hidden_content_and_marks_unsupported_formats_and_missing_results() {
        let book = r#"<workbook xmlns:r="urn:relationships"><sheets>
            <sheet name="Secret" state="veryHidden" r:id="a"/>
            <sheet name="Offer" r:id="b"/></sheets></workbook>"#;
        let rels = r#"<Relationships><Relationship Id="b" Target="worksheets/offer.xml"/></Relationships>"#;
        let styles = r#"<styleSheet><cellXfs><xf/><xf numFmtId="9"/><xf numFmtId="14"/>
            <xf numFmtId="200"/></cellXfs></styleSheet>"#;
        let sheet = r#"<worksheet><cols><col min="2" max="2" hidden="1"/></cols><sheetData>
            <row r="1"><c s="1"><v>0.25</v></c><c><v>secret</v></c><c s="2"><v>61</v></c>
            <c><f>A1+1</f></c><c s="3"><v>12</v></c></row>
            <row hidden="true"><c><v>secret</v></c></row></sheetData></worksheet>"#;
        let data = zip_of(&[
            ("xl/workbook.xml", book),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/worksheets/offer.xml", sheet),
            ("xl/styles.xml", styles),
        ]);
        let Preview::Sheet { name, rows, .. } = preview(&data, Kind::Excel).unwrap() else { panic!() };
        assert_eq!(name, "Offer");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0], ["25%", "", "1900-03-01", "[no result]", "raw 12"]);
    }
}
