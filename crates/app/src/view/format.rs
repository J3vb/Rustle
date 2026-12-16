//! Small text helpers of the main window: sizes, initials, dates, picture and PDF types.

use super::*;

pub(super) fn is_pdf(att: &AttachmentInfo) -> bool {
    att.mime == "application/pdf" || att.filename.to_ascii_lowercase().ends_with(".pdf")
}

/// A link from a mail as a clean http(s) address, or None. Only what the URL
/// parser wrote goes to the shell (spaces and quotes encoded), never the mail's raw text.
pub(super) fn image_format(mime: &str) -> Option<gpui::ImageFormat> {
    use gpui::ImageFormat::*;
    Some(match mime {
        "image/png" => Png,
        "image/jpeg" | "image/jpg" | "image/pjpeg" => Jpeg,
        "image/gif" => Gif,
        "image/webp" => Webp,
        "image/bmp" => Bmp,
        "image/tiff" => Tiff,
        "image/x-icon" | "image/vnd.microsoft.icon" => Ico,
        _ => return None,
    })
}

pub(crate) fn human_size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

pub(crate) fn initials(name: &str) -> String {
    let letters: String = name
        .split(|c: char| c.is_whitespace() || c == '.' || c == '@')
        .filter_map(|w| w.chars().next())
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect();
    if letters.is_empty() { "?".into() } else { letters.to_uppercase() }
}

pub(super) fn format_date(ts: i64) -> String {
    let Some(d) = chrono::DateTime::from_timestamp(ts, 0) else { return String::new() };
    let local = d.with_timezone(&chrono::Local);
    let now = chrono::Local::now();
    let days = (now.date_naive() - local.date_naive()).num_days();
    match days {
        0 => local.format("%H:%M").to_string(),
        1..=6 => local.format("%a").to_string(),
        _ if local.format("%Y").to_string() == now.format("%Y").to_string() => local.format("%b %-d").to_string(),
        _ => local.format("%Y-%m-%d").to_string(),
    }
}

pub(super) fn format_date_long(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}
