//! PDF previews: the first pages of a PDF attachment drawn as pictures, with hayro
//! (pure Rust, no JavaScript, no extra files to ship). Drawing runs in a helper
//! process with low rights and time and memory limits (see `worker`), after a
//! virus check (see `crate::scan`).

#[cfg(windows)]
mod sandbox;
mod wire;
pub mod worker;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use tracing::{debug, warn};

/// Pages drawn in the reading pane. The rest are one click away in the PDF app.
pub const MAX_PAGES: usize = 5;
/// PDFs bigger than this are not previewed.
pub const MAX_BYTES: usize = 25 * 1_048_576;
/// Most pixels one drawn page may have (32 MB in memory). The PDF sets the page
/// size, so a very long page is drawn at a lower resolution instead.
pub const MAX_PAGE_PIXELS: f32 = 8_000_000.0;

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

/// Draw a PDF for the reading pane. The real app uses the helper process; tests
/// draw in place, because the test program cannot act as the helper.
pub fn preview(data: Vec<u8>, width: f32) -> Result<PdfPreview, String> {
    if cfg!(test) { render_preview(data, width) } else { worker::preview_isolated(data, width) }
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
        let scale = (width * 2.0 / w).min(4.0).min((MAX_PAGE_PIXELS / (w * h)).sqrt());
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
        pdf_with_pages_of(400, 800)
    }

    fn pdf_with_pages_of(page_width: u32, page_height: u32) -> Vec<u8> {
        let content = "0 0 0 rg 100 400 200 200 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_width} {page_height}] /Contents 4 0 R >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_width} {page_height}] >>"),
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

    /// Security review finding 14: a narrow, very long page was drawn at about
    /// 1280 x 65535 pixels (335 MB) as soon as the mail opened.
    #[test]
    fn a_very_long_page_is_drawn_at_a_lower_resolution() {
        let p = render_preview(pdf_with_pages_of(320, 14_000), 640.0).unwrap();
        let size = imagesize::blob_size(&p.pages[0].png).unwrap();
        assert!((size.width * size.height) as f32 <= MAX_PAGE_PIXELS * 1.01, "{size:?}");
        assert_eq!(p.pages[0].width, 640.0, "shown at the same size, only less sharp");
        assert_eq!(p.pages[0].height, 28_000.0);
    }

    #[test]
    fn broken_files_give_a_reason_not_a_crash() {
        assert!(render_preview(b"not a pdf at all".to_vec(), 300.0).is_err());
        assert!(render_preview(Vec::new(), 300.0).is_err());
    }
}
