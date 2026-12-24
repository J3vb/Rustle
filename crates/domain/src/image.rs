//! Which pictures a mail view may show, on the desktop and on the phone.

/// Only plain raster picture types are served to a web view: never SVG, HTML or scripts.
/// Returns a fixed MIME text, so nothing a mail wrote reaches a `Content-Type`.
pub fn safe_image_mime(mime: &str) -> Option<&'static str> {
    let essence = mime.split(';').next().unwrap_or("").trim();
    ["image/png", "image/jpeg", "image/gif", "image/webp", "image/bmp", "image/tiff"]
        .into_iter()
        .find(|known| essence.eq_ignore_ascii_case(known))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_raster_pictures_pass() {
        assert_eq!(safe_image_mime("IMAGE/PNG; name=x"), Some("image/png"));
        assert_eq!(safe_image_mime("image/svg+xml"), None);
        assert_eq!(safe_image_mime("text/html"), None);
    }
}
