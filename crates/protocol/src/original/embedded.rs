//! An image-only alternative must be usable before it displaces readable text.

use markup5ever_rcdom::NodeData;

struct Budget {
    encoded: usize,
    pixels: usize,
}

pub(super) fn has_picture(parts: &[String]) -> bool {
    // All parts share a budget, even if the same data URL occurs repeatedly.
    let mut budget = Budget { encoded: 32 * 1024 * 1024, pixels: 25_000_000 };
    parts
        .iter()
        .filter_map(|html| super::parse_html(html))
        .flat_map(|dom| super::print_rules::prune_screen(&dom).images)
        .filter(|img| {
            let NodeData::Element { attrs, .. } = &img.data else { return false };
            attrs.borrow().iter().any(|a| &*a.name.local == "src" && is_data_url(a.value.trim()))
        })
        .take(64)
        .any(|img| {
            let NodeData::Element { attrs, .. } = &img.data else { return false };
            attrs.borrow().iter().any(|a| &*a.name.local == "src" && embedded_raster(a.value.trim(), &mut budget))
        })
}

pub(super) fn is_data_url(src: &str) -> bool {
    src.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// A declared MIME type alone can't make an image-only alternative readable.
/// Check only local bytes. Stop as soon as one visible image is usable.
fn embedded_raster(src: &str, budget: &mut Budget) -> bool {
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
    use imagesize::ImageType;

    let limit = crate::mime::MAX_INLINE_IMAGE_BYTES;
    let Some((header, data)) = src.split_once(',') else { return false };
    if header.len() > 1024 || data.len() > limit.div_ceil(3) * 4 {
        return false;
    }
    let header = header.to_ascii_lowercase();
    if !super::is_safe_raster_data_image(&format!("{header},")) {
        return false;
    }
    let Some(left) = budget.encoded.checked_sub(data.len()) else { return false };
    budget.encoded = left;
    let mut bytes = crate::mime::percent_decode_bytes(data);
    if header.ends_with(";base64") {
        bytes.retain(|b| !b.is_ascii_whitespace());
        let decoder = if bytes.ends_with(b"=") { STANDARD } else { STANDARD_NO_PAD };
        let Ok(decoded) = decoder.decode(bytes) else { return false };
        bytes = decoded;
    }
    if bytes.len() > limit {
        return false;
    }
    let mime = header.split(';').next().unwrap_or_default();
    let matches_type = match imagesize::image_type(&bytes) {
        Ok(ImageType::Png) => return mime == "data:image/png" && readable_png(&bytes, budget),
        Ok(ImageType::Jpeg) => matches!(mime, "data:image/jpeg" | "data:image/jpg"),
        Ok(ImageType::Gif) => mime == "data:image/gif",
        Ok(ImageType::Webp) => mime == "data:image/webp",
        Ok(ImageType::Bmp) => mime == "data:image/bmp",
        _ => false,
    };
    matches_type && imagesize::blob_size(&bytes).is_ok_and(|s| s.width > 0 && s.height > 0)
}

/// A complete header and trailer can still surround unusable IDAT bytes.
/// Read the first frame one row at a time without allocating an output bitmap.
fn readable_png(bytes: &[u8], budget: &mut Budget) -> bool {
    let Ok(size) = imagesize::blob_size(bytes) else { return false };
    let area = size.width.saturating_mul(size.height);
    if area == 0 || area > budget.pixels || size.width.max(size.height) > 32768 {
        return false;
    }
    budget.pixels -= area;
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
