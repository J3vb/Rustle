//! PDF previews: the first pages of a PDF attachment drawn as pictures, with hayro
//! (pure Rust, no extra files to ship). Rendering is slow-ish, so it runs off the
//! UI thread.

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use tracing::{debug, warn};

/// Pages drawn in the reading pane. The rest are one click away in the PDF app.
pub const MAX_PAGES: usize = 5;
/// PDFs bigger than this are not previewed.
pub const MAX_BYTES: usize = 25 * 1_048_576;

/// One drawn page: PNG bytes plus the size to show it at, in pixels.
#[derive(Clone)]
pub struct PdfPage {
    pub png: Vec<u8>,
    pub width: f32,
    pub height: f32,
    /// The page number in the file, counted from 1. A page that cannot be drawn is
    /// left out, so this is not always the place in the list.
    pub number: usize,
}

#[derive(Clone)]
pub struct PdfPreview {
    pub pages: Vec<PdfPage>,
    pub total_pages: usize,
}

/// Draw the first pages of a PDF, each `width` pixels wide on screen. Pages are
/// rendered at twice that for sharp text on high-DPI screens.
pub fn render_preview(data: Vec<u8>, width: f32) -> Result<PdfPreview, String> {
    let pdf = Pdf::new(data).map_err(|e| format!("not a readable PDF ({e:?})"))?;
    let pages = pdf.pages();
    let total_pages = pages.len();
    let cache = RenderCache::new();
    let interpreter = InterpreterSettings::default();
    let settings = RenderSettings::default();
    let mut out = Vec::new();
    for (ix, page) in pages.iter().enumerate().take(MAX_PAGES) {
        let (w, h) = page.render_dimensions();
        if w <= 0.0 || h <= 0.0 {
            continue;
        }
        let scale = (width * 2.0 / w).min(4.0);
        let pixmap = render(
            page,
            &cache,
            &interpreter,
            &settings,
            &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
        );
        match pixmap.into_png() {
            Ok(png) => out.push(PdfPage { png, width, height: h * width / w, number: ix + 1 }),
            Err(e) => warn!(error = %e, "could not encode a PDF page"),
        }
    }
    if out.is_empty() {
        return Err("no pages could be drawn".into());
    }
    debug!(drawn = out.len(), total_pages, "PDF preview ready");
    Ok(PdfPreview { pages: out, total_pages })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A two-page PDF with a black square on page one, built with a valid xref table.
    pub fn sample_pdf() -> Vec<u8> {
        let content = "0 0 0 rg 100 400 200 200 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 800] /Contents 4 0 R >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 800] >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
        }
        let xref = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for o in offsets {
            pdf.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
        );
        pdf
    }

    #[test]
    fn pages_are_drawn_at_the_asked_width() {
        let p = render_preview(sample_pdf(), 340.0).unwrap();
        assert_eq!(p.total_pages, 2);
        assert_eq!(p.pages.len(), 2);
        assert_eq!((p.pages[0].width, p.pages[0].height), (340.0, 680.0));
        assert_eq!((p.pages[0].number, p.pages[1].number), (1, 2), "pages carry their number in the file");
        let size = imagesize::blob_size(&p.pages[0].png).unwrap();
        assert_eq!((size.width, size.height), (680, 1360), "drawn at 2x for sharp text");
    }

    #[test]
    fn broken_files_give_a_reason_not_a_crash() {
        assert!(render_preview(b"not a pdf at all".to_vec(), 300.0).is_err());
        assert!(render_preview(Vec::new(), 300.0).is_err());
    }
}
