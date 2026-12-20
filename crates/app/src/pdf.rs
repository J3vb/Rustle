//! PDF previews: the first pages of a PDF attachment drawn as pictures, with hayro
//! (pure Rust, no JavaScript, no extra files to ship). Drawing runs in a helper
//! process with low rights and time and memory limits (see `worker`), after a
//! virus check (see `crate::scan`).

#[cfg(windows)]
mod app_container;
#[cfg(windows)]
mod sandbox;
mod wire;
pub mod worker;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;

use tracing::{debug, warn};

/// Pages drawn in the reading pane. The rest are one click away in the PDF app.
pub const MAX_PAGES: usize = 5;
/// PDFs bigger than this are not previewed.
pub const MAX_BYTES: usize = 25 * 1_048_576;
/// Most pixels one drawn page may have (32 MB in memory). The PDF sets the page
/// size, so a very long page is drawn at a lower resolution instead.
pub const MAX_PAGE_PIXELS: f32 = 8_000_000.0;

/// Tallest a page may be shown, in pixels: about 60 pages high at the usual width.
/// A sliver of a page that would be taller is left out: there is nothing to see on it.
pub const MAX_SHOWN_HEIGHT: f32 = 40_000.0;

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

type Job = Box<dyn FnOnce() + Send>;

/// The preview pool: [`worker::AT_ONCE`] threads take PDF jobs in turn, so a mail
/// with many big PDFs neither starts a thread for each nor loads them all at once.
/// None when no pool thread could start; nothing would ever run the jobs then.
static POOL: LazyLock<Option<async_channel::Sender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = async_channel::unbounded::<Job>();
    let mut running = 0;
    for n in 0..worker::AT_ONCE {
        let rx = rx.clone();
        let started = std::thread::Builder::new().name(format!("pdf-preview-{n}")).spawn(move || {
            while let Ok(job) = rx.recv_blocking() {
                // A job that panics must not take a pool thread with it.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        });
        match started {
            Ok(_) => running += 1,
            Err(e) => warn!(error = %e, "could not start a PDF preview thread"),
        }
    }
    (running > 0).then_some(tx)
});

/// Run `job` in the preview pool, off Rustle's shared background threads; waiting
/// for the helper there holds up nothing else. Tests run it in place.
pub fn in_pool<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> impl Future<Output = Option<T>> {
    let (tx, rx) = async_channel::bounded(1);
    if cfg!(test) {
        let _ = tx.try_send(job());
    } else {
        let span = tracing::Span::current();
        let job: Job = Box::new(move || {
            let _span = span.entered();
            let _ = tx.try_send(job());
        });
        // Without a pool the job is dropped, which ends the wait below with None.
        if let Some(pool) = POOL.as_ref() {
            let _ = pool.try_send(job);
        }
    }
    async move { rx.recv().await.ok() }
}

/// Draw a PDF for the reading pane: in the helper process, or in place in tests,
/// because the test program cannot act as the helper.
pub fn preview(data: Vec<u8>, width: f32, cancel: &AtomicBool) -> Result<PdfPreview, String> {
    if cfg!(test) { render_preview(data, width) } else { worker::preview_isolated(data, width, cancel) }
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
    // Pages that are left out do not count towards the five, but only so many are
    // tried: a file of thousands of empty slivers must not use up the time limit.
    for (ix, page) in pages.iter().enumerate().take(MAX_PAGES * 4) {
        if out.len() == MAX_PAGES {
            break;
        }
        let (w, h) = page.render_dimensions();
        let shown_height = h * width / w;
        // The same checks the reply gets in `wire`: a page that would fail them is
        // left out here, so it cannot sink the pages around it.
        if !(w > 0.0 && h > 0.0 && shown_height > 0.0 && shown_height <= MAX_SHOWN_HEIGHT) {
            debug!(page = ix + 1, "PDF page left out: no size or a sliver");
            continue;
        }
        // The picture's sides are whole numbers below 65536, and the renderer cuts
        // off anything past that, which would squash the page.
        let side = u16::MAX as f32;
        let scale = (width * 2.0 / w).min(4.0).min((MAX_PAGE_PIXELS / (w * h)).sqrt()).min(side / w).min(side / h);
        if w * scale < 1.0 || h * scale < 1.0 {
            debug!(page = ix + 1, "PDF page left out: less than a pixel");
            continue;
        }
        let pixmap = render(
            page,
            &cache,
            &interpreter,
            &settings,
            &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: WHITE },
        );
        let pixels = pixmap.width() as f32 * pixmap.height() as f32;
        if pixels == 0.0 || pixels > MAX_PAGE_PIXELS {
            debug!(page = ix + 1, pixels, "PDF page left out: drawn too small or too big");
            continue;
        }
        match pixmap.into_png() {
            Ok(png) => out.push(PdfPage { png, width, height: shown_height, number: ix + 1 }),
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

    /// Empty pages of the given sizes, in points.
    pub fn pdf_with_sizes(sizes: &[(u32, u32)]) -> Vec<u8> {
        let kids: Vec<String> = (0..sizes.len()).map(|i| format!("{} 0 R", i + 3)).collect();
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), sizes.len()),
        ];
        for (w, h) in sizes {
            objects.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}] >>"));
        }
        with_xref(&objects)
    }

    fn with_xref(objects: &[String]) -> Vec<u8> {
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

    fn pdf_with_pages_of(page_width: u32, page_height: u32) -> Vec<u8> {
        let content = "0 0 0 rg 100 400 200 200 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_width} {page_height}] /Contents 4 0 R >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {page_width} {page_height}] >>"),
        ];
        with_xref(&objects)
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

    /// Review finding: a page over 65535 pixels tall came back squashed.
    #[test]
    fn a_page_is_never_drawn_past_the_largest_picture_side() {
        let p = render_preview(pdf_with_pages_of(800, 30_000), 1000.0).unwrap();
        let size = imagesize::blob_size(&p.pages[0].png).unwrap();
        assert!(size.height <= u16::MAX as usize, "{size:?}");
        let ratio = size.height as f32 / size.width as f32;
        assert!((ratio - 30_000. / 800.).abs() < 0.5, "not squashed: {size:?}");
    }

    /// Review finding: a sliver page counted towards the five, so fewer good
    /// pages were drawn than there were.
    #[test]
    fn sliver_pages_do_not_use_up_the_five() {
        let mut sizes = vec![(1, 14_400)];
        sizes.extend([(400, 800); 6]);
        let p = render_preview(pdf_with_sizes(&sizes), 340.0).unwrap();
        assert_eq!(p.pages.len(), MAX_PAGES);
        assert_eq!(p.pages.iter().map(|pg| pg.number).collect::<Vec<_>>(), [2, 3, 4, 5, 6]);
        assert_eq!(p.total_pages, 7);
    }

    /// Review finding: a page a fraction of a point wide was drawn with a shown
    /// height the reply check refuses, so the whole preview failed.
    #[test]
    fn a_sliver_page_is_left_out_not_the_whole_preview() {
        let p = render_preview(pdf_with_pages_of(1, 14_400), 640.0);
        assert!(p.is_err(), "both pages are slivers, so there is nothing to show");
        let p = render_preview(pdf_with_pages_of(400, 800), 640.0).unwrap();
        assert!(p.pages.iter().all(|pg| pg.height <= MAX_SHOWN_HEIGHT));
    }

    #[test]
    fn broken_files_give_a_reason_not_a_crash() {
        assert!(render_preview(b"not a pdf at all".to_vec(), 300.0).is_err());
        assert!(render_preview(Vec::new(), 300.0).is_err());
    }
}
