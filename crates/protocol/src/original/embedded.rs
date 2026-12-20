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

/// A broken CID will be replaced by a transparent pixel in the web view.
/// Check the actual bytes before letting it displace readable text.
pub(crate) fn readable_cid(images: impl Iterator<Item = Vec<u8>>) -> bool {
    let mut budget = Budget::new();
    for bytes in images.take(64) {
        let Some(left) = budget.encoded.checked_sub(bytes.len()) else { break };
        budget.encoded = left;
        if raster(&bytes, &mut budget).is_some() {
            return true;
        }
    }
    false
}

pub(super) enum Picture {
    Verified,
    ScreenOnly,
    Unverified,
}

pub(super) fn picture(parts: &[String]) -> Option<Picture> {
    // All parts share a budget, even if the same data URL occurs repeatedly.
    let mut budget = Budget::new();
    let mut candidate = None;
    for img in parts
        .iter()
        .filter_map(|html| super::parse_html(html))
        .flat_map(|dom| super::print_rules::prune_screen(&dom).images)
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
                let visible = on_paper(parts, src.value.trim());
                return Some(if visible { Picture::Verified } else { Picture::ScreenOnly });
            }
            candidate = Some(Picture::Unverified);
        }
    }
    candidate
}

fn on_paper(parts: &[String], src: &str) -> bool {
    parts.iter().filter_map(|html| super::parse_html(html)).any(|dom| {
        super::print_rules::prune(&dom).images.iter().any(|img| {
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
    let kind = raster(&bytes, budget)?;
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

fn raster(bytes: &[u8], budget: &mut Budget) -> Option<ImageType> {
    let kind = imagesize::image_type(bytes).ok()?;
    let size = imagesize::blob_size(bytes).ok()?;
    let area = size.width.saturating_mul(size.height);
    if area == 0 || area > budget.pixels {
        return None;
    }
    let usable = match kind {
        ImageType::Png if size.width.max(size.height) <= 32768 => {
            budget.pixels -= area;
            readable_png(bytes)
        }
        ImageType::Gif => first_gif_frame(bytes).is_some(),
        ImageType::Jpeg | ImageType::Webp | ImageType::Bmp | ImageType::Tiff => true,
        _ => false,
    };
    usable.then_some(kind)
}

/// The logical screen size exists even in a GIF with no image. Skip palettes
/// and extensions by length so a comma inside them cannot look like a frame.
fn first_gif_frame(data: &[u8]) -> Option<&[u8]> {
    let palette = |flags: u8| if flags & 0x80 == 0 { 0 } else { 6usize << (flags & 7) };
    let mut rest = data.get(13 + palette(*data.get(10)?)..)?;
    while rest.first() == Some(&0x21) {
        rest = rest.get(2..)?;
        loop {
            let len = usize::from(*rest.first()?);
            rest = rest.get(1 + len..)?;
            if len == 0 {
                break;
            }
        }
    }
    let descriptor = rest.get(..10)?;
    if descriptor[0] != 0x2c || descriptor[5..7] == [0, 0] || descriptor[7..9] == [0, 0] {
        return None;
    }
    let image = rest.get(10 + palette(descriptor[9])..)?;
    let len = usize::from(*image.get(1)?);
    if !(2..=8).contains(image.first()?) || len == 0 {
        return None;
    }
    image.get(2..2 + len)
}

/// A complete header and trailer can still surround unusable IDAT bytes.
/// Read the first frame one row at a time without allocating an output bitmap.
fn readable_png(bytes: &[u8]) -> bool {
    let limits = png::Limits { bytes: crate::mime::MAX_INLINE_IMAGE_BYTES };
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.ignore_checksums(false);
    let Ok(mut reader) = decoder.read_info() else { return false };
    loop {
        match reader.next_row() {
            Ok(Some(_)) => {}
            Ok(None) => return reader.finish().is_ok(),
            Err(_) => return false,
        }
    }
}
