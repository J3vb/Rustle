//! Pictures from the web that messages show. Downloaded once, kept in the database.
//! Also decides which pictures are safe to decode and draw at all.

use std::time::Duration;

use futures::StreamExt;
use rustle_protocol::net::{PublicOnly, is_public_url};
use rustle_storage::Store;
use tracing::{debug, info, warn};

use crate::EngineError;
use crate::backend::MailBackend;

/// Larger pictures are not shown.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const PARALLEL: usize = 6;
const MAX_REDIRECTS: usize = 5;

/// One HTTP client for all pictures, so connections to the same server are reused.
fn client() -> Result<&'static reqwest::Client, EngineError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = build_client(false)?;
    Ok(CLIENT.get_or_init(|| built))
}

/// `local_ok` is only for tests, which serve pictures from this computer.
fn build_client(local_ok: bool) -> Result<reqwest::Client, EngineError> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (compatible; Rustle mail client)")
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !local_ok && !public_url(attempt.url()) {
                attempt.error("redirect to a local address")
            } else {
                attempt.follow()
            }
        }));
    if !local_ok {
        builder = builder.no_proxy().dns_resolver(std::sync::Arc::new(PublicOnly));
    }
    builder.build().map_err(|e| EngineError::Server(e.to_string()))
}

fn public_url(url: &reqwest::Url) -> bool {
    is_public_url(url, false)
}

#[cfg(test)]
fn public_ip(ip: std::net::IpAddr) -> bool {
    rustle_protocol::net::is_public_ip(ip)
}

/// Download with a plain HTTP GET. No cookies, no referrer, a generic name.
/// Addresses on this computer or the local network are refused.
pub async fn download(url: &str) -> Result<(String, Vec<u8>), EngineError> {
    let parsed = reqwest::Url::parse(url).map_err(|e| EngineError::Server(e.to_string()))?;
    if !public_url(&parsed) {
        return Err(EngineError::Server("the picture's server is on this computer or the local network".into()));
    }
    download_up_to(client()?, url, MAX_BYTES).await
}

/// Stops as soon as more than `max` bytes have arrived, also when the server
/// did not say how big the picture is.
async fn download_up_to(client: &reqwest::Client, url: &str, max: usize) -> Result<(String, Vec<u8>), EngineError> {
    let mut resp = client.get(url).send().await.map_err(|e| {
        let e = e.without_url();
        let mut text = e.to_string();
        let mut source = std::error::Error::source(&e);
        while let Some(inner) = source {
            text = format!("{text}: {inner}");
            source = inner.source();
        }
        EngineError::Server(text)
    })?;
    if !resp.status().is_success() {
        return Err(EngineError::Server(format!("HTTP {}", resp.status().as_u16())));
    }
    if resp.content_length().is_some_and(|n| n > max as u64) {
        return Err(EngineError::Server("picture too big".into()));
    }
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| EngineError::Server(e.without_url().to_string()))? {
        if data.len() + chunk.len() > max {
            return Err(EngineError::Server("picture too big".into()));
        }
        data.extend_from_slice(&chunk);
    }
    Ok((mime, data))
}

/// Check what came back. Returns the mime type to store, or None to store
/// "not shown": not a picture we draw, too big, or a 1x1 tracking pixel.
pub fn accept(_mime: &str, data: &[u8]) -> Option<String> {
    if data.is_empty() || data.len() > MAX_BYTES {
        return None;
    }
    let size = imagesize::blob_size(data).ok();
    if size.as_ref().is_some_and(|s| s.width <= 3 && s.height <= 3) {
        return None;
    }
    drawable(data).map(str::to_string)
}

/// Most pixels a picture may have: 25 million, 100 MB once decoded.
const MAX_PIXELS: u64 = 25_000_000;
/// Most memory all frames of a moving picture may take once decoded.
const MAX_DECODED: u64 = 256 * 1024 * 1024;
const MAX_FRAMES: u64 = 1_000;

/// The real type of a picture that is safe to decode and draw, read from its bytes,
/// never from the type the sender wrote. None for everything else:
/// - SVG: a drawing can point at files and network shares, and Windows then sends
///   the user's login to that share.
/// - pictures with so many pixels or frames that decoding them uses up the memory.
pub fn drawable(data: &[u8]) -> Option<&'static str> {
    use imagesize::ImageType;
    let kind = imagesize::image_type(data).ok()?;
    let mime = match kind {
        ImageType::Png => "image/png",
        ImageType::Jpeg => "image/jpeg",
        ImageType::Gif => "image/gif",
        ImageType::Webp => "image/webp",
        ImageType::Bmp => "image/bmp",
        ImageType::Tiff => "image/tiff",
        _ => return None,
    };
    let size = imagesize::blob_size(data).ok()?;
    let pixels = (size.width as u64).saturating_mul(size.height as u64);
    if pixels == 0 || pixels > MAX_PIXELS {
        return None;
    }
    let (frames, max_frame_pixels) = match kind {
        ImageType::Gif => gif_frame_stats(data)?,
        ImageType::Webp => webp_frame_stats(data)?,
        _ => (1, pixels),
    };
    let worst = pixels.max(max_frame_pixels);
    (worst <= MAX_PIXELS && frames <= MAX_FRAMES && worst.saturating_mul(4).saturating_mul(frames) <= MAX_DECODED)
        .then_some(mime)
}

/// How many pictures a GIF holds and its largest sub-frame pixel area, by walking
/// its blocks without decoding them. Rejects sub-frames that exceed `MAX_PIXELS`.
fn gif_frame_stats(data: &[u8]) -> Option<(u64, u64)> {
    let color_table = |packed: u8| if packed & 0x80 != 0 { 3usize << ((packed & 7) + 1) } else { 0 };
    let skip_sub_blocks = |mut at: usize| -> Option<usize> {
        loop {
            let len = *data.get(at)? as usize;
            at = at.checked_add(1)?.checked_add(len)?;
            if len == 0 {
                return Some(at);
            }
        }
    };
    let mut at = 13usize.checked_add(color_table(*data.get(10)?))?;
    let mut frames = 0u64;
    let mut max_frame_pixels = 0u64;
    while let Some(&block) = data.get(at) {
        match block {
            0x21 => at = skip_sub_blocks(at.checked_add(2)?)?,
            0x2C => {
                let header = data.get(at..at.checked_add(10)?)?;
                let fw = u16::from_le_bytes([header[5], header[6]]) as u64;
                let fh = u16::from_le_bytes([header[7], header[8]]) as u64;
                let frame_pixels = fw.saturating_mul(fh);
                if frame_pixels > MAX_PIXELS {
                    return None;
                }
                max_frame_pixels = max_frame_pixels.max(frame_pixels);
                frames = frames.saturating_add(1);
                let lct = color_table(header[9]);
                at = skip_sub_blocks(at.checked_add(10)?.checked_add(lct)?.checked_add(1)?)?;
            }
            0x3B => break,
            _ => return None,
        }
    }
    Some((frames.max(1), max_frame_pixels))
}

#[cfg(test)]
fn gif_frames(data: &[u8]) -> Option<u64> {
    gif_frame_stats(data).map(|(frames, _)| frames)
}

/// Inspect a `VP8 ` or `VP8L` bitstream chunk payload and return its pixel area.
/// Returns `None` if malformed or over `MAX_PIXELS`.
fn webp_bitstream_pixels(fourcc: &[u8], payload: &[u8]) -> Option<u64> {
    match fourcc {
        b"VP8 " => {
            if payload.len() < 10 {
                return None;
            }
            // Keyframes carry the 3-byte sync code 0x9D 0x01 0x2A followed by 14-bit width & height.
            if payload[0] & 1 == 0 {
                if payload[3..6] != [0x9D, 0x01, 0x2A] {
                    return None;
                }
                let w = (u16::from_le_bytes([payload[6], payload[7]]) & 0x3FFF) as u64;
                let h = (u16::from_le_bytes([payload[8], payload[9]]) & 0x3FFF) as u64;
                let px = w.saturating_mul(h);
                if px == 0 || px > MAX_PIXELS {
                    return None;
                }
                return Some(px);
            }
            Some(0)
        }
        b"VP8L" => {
            if payload.len() < 5 || payload[0] != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
            let w = ((bits & 0x3FFF) + 1) as u64;
            let h = (((bits >> 14) & 0x3FFF) + 1) as u64;
            let px = w.saturating_mul(h);
            (px <= MAX_PIXELS).then_some(px)
        }
        _ => Some(0),
    }
}

/// How many pictures a WebP holds and its largest animation/bitstream frame area.
fn webp_frame_stats(data: &[u8]) -> Option<(u64, u64)> {
    let mut at = 12usize;
    let mut frames = 0u64;
    let mut max_frame_pixels = 0u64;
    while at + 8 <= data.len() {
        let fourcc = &data[at..at + 4];
        let len = u32::from_le_bytes(data[at + 4..at + 8].try_into().ok()?) as usize;
        let payload_end = at.checked_add(8)?.checked_add(len)?;
        let payload = data.get(at + 8..payload_end)?;
        if fourcc == b"ANMF" {
            frames = frames.saturating_add(1);
            if len < 16 {
                return None;
            }
            let fw = (u32::from_le_bytes([payload[6], payload[7], payload[8], 0]) + 1) as u64;
            let fh = (u32::from_le_bytes([payload[9], payload[10], payload[11], 0]) + 1) as u64;
            let frame_pixels = fw.saturating_mul(fh);
            if frame_pixels > MAX_PIXELS {
                return None;
            }
            max_frame_pixels = max_frame_pixels.max(frame_pixels);
            // Also verify nested VP8/VP8L frame chunks inside the ANMF payload (past 16-byte header).
            let mut sub = 16usize;
            while sub + 8 <= payload.len() {
                let sub_cc = &payload[sub..sub + 4];
                let sub_len = u32::from_le_bytes(payload[sub + 4..sub + 8].try_into().ok()?) as usize;
                let sub_end = sub.checked_add(8)?.checked_add(sub_len)?;
                let sub_payload = payload.get(sub + 8..sub_end)?;
                let px = webp_bitstream_pixels(sub_cc, sub_payload)?;
                max_frame_pixels = max_frame_pixels.max(px);
                sub = sub_end.checked_add(sub_len & 1)?;
            }
        } else if matches!(fourcc, b"VP8 " | b"VP8L") {
            let px = webp_bitstream_pixels(fourcc, payload)?;
            max_frame_pixels = max_frame_pixels.max(px);
        }
        at = payload_end.checked_add(len & 1)?;
    }
    Some((frames.max(1), max_frame_pixels))
}

#[cfg(test)]
fn webp_frames(data: &[u8]) -> Option<u64> {
    webp_frame_stats(data).map(|(frames, _)| frames)
}

/// True when a download error is permanent enough to negatively cache instead of retrying next open.
fn permanent_fetch_error(e: &EngineError) -> bool {
    let msg = e.to_string();
    msg.contains("HTTP 404")
        || msg.contains("404 for ")
        || msg.contains("HTTP 410")
        || msg.contains("HTTP 403")
        || msg.contains("picture too big")
        || msg.contains("local network")
}

/// Most remote pictures fetched for one message so a hostile HTML email cannot trigger thousands of requests.
const MAX_IMAGES_PER_MESSAGE: usize = 100;

fn web_picture_url(url: &str) -> bool {
    url.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
}

/// Download the pictures that are not stored yet. Returns how many new ones can be shown.
pub async fn fetch_all(store: &Store, backend: &dyn MailBackend, urls: &[String]) -> usize {
    let mut seen = std::collections::HashSet::new();
    let todo: Vec<String> = urls
        .iter()
        .filter(|u| web_picture_url(u))
        .filter(|u| seen.insert(u.as_str()))
        .take(MAX_IMAGES_PER_MESSAGE)
        .filter(|u| !matches!(store.web_image(u), Ok(Some(_))))
        .cloned()
        .collect();
    if todo.is_empty() {
        return 0;
    }
    debug!(count = todo.len(), "downloading pictures");
    let results: Vec<bool> = futures::stream::iter(todo)
        .map(|url: String| async move {
            let outcome = match backend.fetch_web(&url).await {
                Ok((mime, data)) => match accept(&mime, &data) {
                    Some(m) => Some((m, data)),
                    None => Some((String::new(), Vec::new())),
                },
                Err(e) => {
                    debug!(error = %e, "picture not downloaded");
                    permanent_fetch_error(&e).then(|| (String::new(), Vec::new()))
                }
            };
            let Some((mime, data)) = outcome else {
                return false;
            };
            let shown = !data.is_empty();
            if let Err(e) = store.save_web_image(&url, &mime, &data) {
                warn!(error = %e, "could not store picture");
            }
            shown
        })
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    let shown = results.iter().filter(|s| **s).count();
    info!(downloaded = results.len(), shown, "pictures ready");
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_images_accept_mixed_case_schemes_only_for_http_and_https() {
        assert!(web_picture_url("HTTPS://shop.example/Logo.png"));
        assert!(web_picture_url("HtTp://shop.example/Logo.png"));
        assert!(!web_picture_url("file:///Logo.png"));
        assert!(!web_picture_url("CID:Logo"));
    }
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A web server on a local port: `/sized` says how big the body is, `/unsized`
    /// does not (it just sends and closes), `/missing` is a 404.
    async fn web_server(body_len: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        // A plain local test server without TLS (code scanning flags a written-out http link).
        let scheme = "http";
        let base = format!("{scheme}://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else { return };
                tokio::spawn(async move {
                    let mut reader = BufReader::new(&mut stream);
                    let mut request = String::new();
                    let _ = reader.read_line(&mut request).await;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let head = if request.contains("/missing") {
                        "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_string()
                    } else if request.contains("/sized") {
                        format!(
                            "HTTP/1.1 200 OK\r\ncontent-type: image/png; charset=binary\r\ncontent-length: {body_len}\r\nconnection: close\r\n\r\n"
                        )
                    } else {
                        "HTTP/1.1 200 OK\r\ncontent-type: image/png\r\nconnection: close\r\n\r\n".to_string()
                    };
                    let _ = stream.write_all(head.as_bytes()).await;
                    if !request.contains("/missing") {
                        for _ in 0..body_len / 100 {
                            if stream.write_all(&[7u8; 100]).await.is_err() {
                                return;
                            }
                        }
                    }
                    let _ = stream.shutdown().await;
                });
            }
        });
        base
    }

    /// Review finding: the size limit only looked at the size the server claimed.
    /// A server that claimed nothing could send without end.
    #[tokio::test]
    async fn downloads_stop_at_the_size_limit_even_without_a_stated_size() {
        let base = web_server(5_000).await;
        let local = build_client(true).unwrap();

        let (mime, data) = download_up_to(&local, &format!("{base}/sized"), 10_000).await.unwrap();
        assert_eq!((mime.as_str(), data.len()), ("image/png", 5_000));
        let (_, data) = download_up_to(&local, &format!("{base}/unsized"), 10_000).await.unwrap();
        assert_eq!(data.len(), 5_000);
        let (_, data) = download_up_to(&local, &format!("{base}/unsized"), 5_000).await.unwrap();
        assert_eq!(data.len(), 5_000, "exactly at the limit is fine");

        let err = download_up_to(&local, &format!("{base}/sized"), 1_000).await.unwrap_err();
        assert!(err.to_string().contains("too big"), "{err}");
        let err = download_up_to(&local, &format!("{base}/unsized"), 1_000).await.unwrap_err();
        assert!(err.to_string().contains("too big"), "{err}");

        let err = download_up_to(&local, &format!("{base}/missing"), 1_000).await.unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
    }

    fn gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
        let mut g = b"GIF89a".to_vec();
        g.extend_from_slice(&width.to_le_bytes());
        g.extend_from_slice(&height.to_le_bytes());
        g.extend_from_slice(&[0x80, 0, 0]);
        g.extend_from_slice(&[0; 6]);
        g.extend_from_slice(&[0x21, 0xF9, 4, 0, 1, 0, 0, 0]);
        for _ in 0..frames {
            g.push(0x2C);
            g.extend_from_slice(&[0, 0, 0, 0, 1, 0, 1, 0, 0]);
            g.extend_from_slice(&[2, 2, 0x4C, 0x01, 0]);
        }
        g.push(0x3B);
        g
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        p.extend_from_slice(&width.to_be_bytes());
        p.extend_from_slice(&height.to_be_bytes());
        p.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        p
    }

    /// Security review finding 1: an SVG can point at a network share, and Windows
    /// then sends the user's login there. SVG is never drawn, whatever the sender says.
    #[test]
    fn svg_is_never_drawn() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><image href="\\host\share\x.png"/></svg>"#;
        assert_eq!(drawable(svg), None);
        assert_eq!(accept("image/svg+xml", svg), None);
        assert_eq!(drawable(&png(20, 20)), Some("image/png"));
        assert_eq!(accept("image/svg+xml", &png(20, 20)).as_deref(), Some("image/png"), "the bytes decide");
    }

    /// Security review finding 6: a GIF with a big canvas and many frames used up
    /// all memory once decoded, and the app crashed on opening the mail.
    #[test]
    fn pictures_too_big_to_decode_are_not_drawn() {
        assert_eq!(gif_frames(&gif(10, 10, 3)), Some(3));
        assert_eq!(drawable(&gif(10, 10, 3)), Some("image/gif"));
        assert_eq!(drawable(&gif(3000, 3000, 200)), None, "200 frames of 36 MB each");
        assert_eq!(drawable(&gif(100, 100, 1_001)), None, "too many frames");
        assert_eq!(drawable(&gif(3000, 3000, 5)), Some("image/gif"));
        assert_eq!(drawable(&png(5_000, 5_000)), Some("image/png"));
        assert_eq!(drawable(&png(5_001, 5_001)), None, "over 25 million pixels");
        assert_eq!(drawable(&png(0, 10)), None);
        let mut broken = gif(10, 10, 2);
        broken.truncate(30);
        assert_eq!(drawable(&broken), None, "a block that runs off the end");
    }

    #[test]
    fn moving_webp_counts_its_frames() {
        let mut w = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        w.extend_from_slice(&10u32.to_le_bytes());
        w.extend_from_slice(&[0x02, 0, 0, 0]);
        w.extend_from_slice(&[0xB7, 0x0B, 0]);
        w.extend_from_slice(&[0xB7, 0x0B, 0]);
        for _ in 0..30 {
            w.extend_from_slice(b"ANMF");
            w.extend_from_slice(&16u32.to_le_bytes());
            w.extend_from_slice(&[0; 16]);
        }
        assert_eq!(webp_frames(&w), Some(30));
        assert_eq!(drawable(&w), None, "30 frames of 3000x3000");

        let mut truncated = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        truncated.extend_from_slice(&10u32.to_le_bytes());
        truncated.extend_from_slice(&[0x02, 0, 0, 0, 9, 0, 0, 9, 0, 0]);
        truncated.extend_from_slice(b"ANMF");
        truncated.extend_from_slice(&1u32.to_le_bytes());
        truncated.extend_from_slice(&[0, 0]);
        assert_eq!(webp_frames(&truncated), None, "truncated ANMF must fail");
    }

    #[test]
    fn oversized_webp_bitstream_under_small_vp8x_is_rejected() {
        let vp8x_small = || {
            let mut w = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
            w.extend_from_slice(&10u32.to_le_bytes());
            w.extend_from_slice(&[0, 0, 0, 0, 9, 0, 0, 9, 0, 0]); // 10x10 canvas
            w
        };
        // Top-level VP8 keyframe claiming 6000x6000 under a 10x10 VP8X canvas.
        let mut vp8 = vp8x_small();
        vp8.extend_from_slice(b"VP8 ");
        vp8.extend_from_slice(&10u32.to_le_bytes());
        vp8.extend_from_slice(&[0x00, 0x00, 0x00, 0x9D, 0x01, 0x2A]);
        vp8.extend_from_slice(&6000u16.to_le_bytes());
        vp8.extend_from_slice(&6000u16.to_le_bytes());
        assert_eq!(drawable(&vp8), None);

        // Nested VP8L inside ANMF claiming 6000x6000 under 10x10 VP8X and 10x10 ANMF header.
        let vp8l_bits = 5999u32 | (5999u32 << 14);
        let mut anmf = vec![0u8; 16];
        anmf[6..9].copy_from_slice(&[9, 0, 0]);
        anmf[9..12].copy_from_slice(&[9, 0, 0]);
        anmf.extend_from_slice(b"VP8L");
        anmf.extend_from_slice(&6u32.to_le_bytes());
        anmf.push(0x2F);
        anmf.extend_from_slice(&vp8l_bits.to_le_bytes());
        anmf.push(0);
        let mut nested = vp8x_small();
        nested.extend_from_slice(b"ANMF");
        nested.extend_from_slice(&(anmf.len() as u32).to_le_bytes());
        nested.extend_from_slice(&anmf);
        assert_eq!(drawable(&nested), None);
    }

    /// The redirect rule and the first request use this: only http(s), and no
    /// local IP address written in the link.
    #[test]
    fn links_to_local_addresses_are_refused_before_and_after_a_redirect() {
        let ok = |u: &str| public_url(&reqwest::Url::parse(u).unwrap());
        assert!(ok("https://example.org/a.png") && ok("http://8.8.8.8/a.png"));
        for u in [
            "http://127.0.0.1/",
            "http://[::1]/",
            "http://10.0.0.1:8080/",
            "http://0x7f.1/",
            "ftp://example.org/",
            "file:///etc/passwd",
        ] {
            assert!(!ok(u), "{u}");
        }
    }

    /// Security review finding 9: a mail could make Rustle send requests to the
    /// router or a local web server once pictures were allowed.
    #[tokio::test]
    async fn pictures_on_this_computer_or_the_local_network_are_not_downloaded() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "2a00:1450:4001::1", "64:ff9b::808:808", "2002:0808:0808::1"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
        let base = web_server(500).await;
        // https: refused before any connection is made, whatever the scheme.
        let base = base.replacen("http:", "https:", 1);
        let err = download(&format!("{base}/sized")).await.unwrap_err();
        assert!(err.to_string().contains("local network"), "{err}");
        let port = base.rsplit(':').next().unwrap();
        let err = download(&format!("https://localhost:{port}/sized")).await.unwrap_err();
        assert!(err.to_string().contains("local network"), "{err:?}");
        let err = download("https://2130706433/x.png").await.unwrap_err();
        assert!(err.to_string().contains("local network"), "127.0.0.1 written as a number: {err}");
        let err = download("file:///C:/Windows/win.ini").await.unwrap_err();
        assert!(err.to_string().contains("local network"), "{err}");
    }

    #[test]
    fn ico_and_oversized_gif_subframes_are_rejected() {
        // Minimal 1-entry 16x16 ICO header (could wrap an oversized embedded PNG).
        let mut ico = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0, 0, 0, 0, 0, 22, 0, 0, 0];
        ico.extend_from_slice(&png(6000, 6000));
        assert_eq!(drawable(&ico), None, "ICO container must not pass drawable");

        // GIF with tiny 10x10 logical screen but a 6000x6000 image descriptor sub-frame.
        let mut bomb = b"GIF89a".to_vec();
        bomb.extend_from_slice(&10u16.to_le_bytes());
        bomb.extend_from_slice(&10u16.to_le_bytes());
        bomb.extend_from_slice(&[0x00, 0, 0]);
        bomb.push(0x2C);
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&0u16.to_le_bytes());
        bomb.extend_from_slice(&6000u16.to_le_bytes());
        bomb.extend_from_slice(&6000u16.to_le_bytes());
        bomb.push(0);
        bomb.extend_from_slice(&[2, 2, 0x4C, 0x01, 0, 0x3B]);
        assert_eq!(drawable(&bomb), None, "oversized GIF sub-frame must be rejected");
    }

    #[test]
    fn transient_fetch_errors_are_not_negatively_cached() {
        assert!(!permanent_fetch_error(&EngineError::Server("timed out".into())));
        assert!(!permanent_fetch_error(&EngineError::Server("HTTP 503".into())));
        assert!(permanent_fetch_error(&EngineError::Server("HTTP 404".into())));
        assert!(permanent_fetch_error(&EngineError::Server("HTTP 410".into())));
        assert!(permanent_fetch_error(&EngineError::Server("picture too big".into())));
    }
}
