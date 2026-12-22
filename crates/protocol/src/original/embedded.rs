//! An image-only alternative must be usable before it displaces readable text.

use imagesize::ImageType;
use markup5ever_rcdom::NodeData;

struct Budget {
    encoded: usize,
    pixels: usize,
}

impl Budget {
    fn new() -> Self {
        Self { encoded: 32 * 1024 * 1024, pixels: 25_000_000 }
    }
}

/// Return the CIDs whose local bytes pass verification within the message budget.
pub(crate) fn readable_cids<'a>(
    images: impl Iterator<Item = (&'a str, impl AsRef<[u8]>)>,
) -> impl Iterator<Item = &'a str> {
    cid_checks(images).filter_map(|(src, result)| matches!(result, Some(Raster::Readable(_))).then_some(src))
}

/// CID bytes that were checked and found unusable. A candidate skipped for
/// lack of verification budget can still be passed to the image renderer.
pub(crate) fn unusable_cids<'a>(
    images: impl Iterator<Item = (&'a str, impl AsRef<[u8]>)>,
) -> impl Iterator<Item = &'a str> {
    cid_checks(images).filter_map(|(src, result)| result.is_none().then_some(src))
}

fn cid_checks<'a>(
    images: impl Iterator<Item = (&'a str, impl AsRef<[u8]>)>,
) -> impl Iterator<Item = (&'a str, Option<Raster>)> {
    images.take(64).scan(Budget::new(), |budget, (src, bytes)| {
        let bytes = bytes.as_ref();
        budget.encoded = budget.encoded.checked_sub(bytes.len())?;
        Some((src, raster(bytes, budget)))
    })
}

pub(super) enum Picture {
    Verified,
    ScreenOnly,
    Unverified,
}

pub(super) fn picture(parts: &[String]) -> Option<Picture> {
    // All parts share a budget, even if the same data URL occurs repeatedly.
    let mut budget = Budget::new();
    let rules = super::rule_budget::RuleBudget::new();
    let mut candidate = None;
    for img in parts
        .iter()
        .filter_map(|html| super::parse_html(html))
        .flat_map(|dom| super::print_rules::prune_screen(&dom, &rules).images)
        .filter(|img| {
            let NodeData::Element { attrs, .. } = &img.data else { return false };
            attrs.borrow().iter().any(|a| &*a.name.local == "src" && is_data_url(a.value.trim()))
        })
        .take(64)
    {
        let NodeData::Element { attrs, .. } = &img.data else { continue };
        let attrs = attrs.borrow();
        let Some(src) = attrs.iter().find(|a| &*a.name.local == "src") else { continue };
        if let Some(kind) = embedded_raster(src.value.trim(), &mut budget) {
            if matches!(kind, ImageType::Png) {
                // Check the same bytes under print rules, without decoding them twice.
                let visible = on_paper(parts, src.value.trim(), &rules);
                return Some(if visible { Picture::Verified } else { Picture::ScreenOnly });
            }
            candidate = Some(Picture::Unverified);
        }
    }
    candidate
}

fn on_paper(parts: &[String], src: &str, rules: &super::rule_budget::RuleBudget) -> bool {
    parts.iter().filter_map(|html| super::parse_html(html)).any(|dom| {
        super::print_rules::prune(&dom, rules).images.iter().any(|img| {
            let NodeData::Element { attrs, .. } = &img.data else { return false };
            attrs.borrow().iter().any(|a| &*a.name.local == "src" && a.value.trim() == src)
        })
    })
}

pub(super) fn is_data_url(src: &str) -> bool {
    src.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// A declared MIME type alone can't make an image-only alternative readable.
/// Check only local bytes. PNG is the only type we decode here.
fn embedded_raster(src: &str, budget: &mut Budget) -> Option<ImageType> {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};

    let limit = crate::mime::MAX_INLINE_IMAGE_BYTES;
    let (header, data) = src.split_once(',')?;
    if header.len() > 1024 || data.len() > limit.div_ceil(3) * 4 {
        return None;
    }
    let header = header.to_ascii_lowercase();
    if !super::is_safe_raster_data_image(&format!("{header},")) {
        return None;
    }
    budget.encoded = budget.encoded.checked_sub(data.len())?;
    let mut bytes = crate::mime::percent_decode_bytes(data);
    if header.ends_with(";base64") {
        bytes.retain(|b| !b.is_ascii_whitespace());
        let decoder = if bytes.ends_with(b"=") { STANDARD } else { STANDARD_NO_PAD };
        bytes = decoder.decode(bytes).ok()?;
    }
    if bytes.len() > limit {
        return None;
    }
    let mime = header.split(';').next().unwrap_or_default();
    let Raster::Readable(kind) = raster(&bytes, budget)? else { return None };
    let matches_type = match kind {
        ImageType::Png => mime == "data:image/png",
        ImageType::Jpeg => matches!(mime, "data:image/jpeg" | "data:image/jpg"),
        ImageType::Gif => mime == "data:image/gif",
        ImageType::Webp => mime == "data:image/webp",
        ImageType::Bmp => mime == "data:image/bmp",
        _ => false,
    };
    matches_type.then_some(kind)
}

enum Raster {
    Readable(ImageType),
    Unchecked,
}

fn raster(bytes: &[u8], budget: &mut Budget) -> Option<Raster> {
    let (kind, size) = crate::raster::drawable_type(bytes)?;
    if matches!(kind, ImageType::Png) {
        if size.width.max(size.height) > 32768 {
            return None;
        }
        let area = size.width.saturating_mul(size.height);
        let Some(remaining) = budget.pixels.checked_sub(area) else {
            // Validate chunk framing and CRCs without inflating the image data.
            png_reader(bytes)?.finish().ok()?;
            return Some(Raster::Unchecked);
        };
        budget.pixels = remaining;
        if !readable_png(bytes) {
            return None;
        }
    }
    Some(Raster::Readable(kind))
}

fn png_reader(bytes: &[u8]) -> Option<png::Reader<std::io::Cursor<&[u8]>>> {
    let limits = png::Limits { bytes: crate::mime::MAX_INLINE_IMAGE_BYTES };
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.ignore_checksums(false);
    decoder.read_info().ok()
}

/// A complete header and trailer can still surround unusable IDAT bytes.
/// Read the first frame one row at a time without allocating an output bitmap.
fn readable_png(bytes: &[u8]) -> bool {
    let Some(mut reader) = png_reader(bytes) else { return false };
    loop {
        match reader.next_row() {
            Ok(Some(_)) => {}
            Ok(None) => return reader.finish().is_ok(),
            Err(_) => return false,
        }
    }
}
