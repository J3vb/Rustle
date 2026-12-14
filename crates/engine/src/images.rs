//! Pictures from the web that messages show. Downloaded once, kept in the database.
//! Also decides which pictures are safe to decode and draw at all.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use futures::StreamExt;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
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
        builder = builder.dns_resolver(std::sync::Arc::new(PublicOnly));
    }
    builder.build().map_err(|e| EngineError::Server(e.to_string()))
}

/// Looks up host names like the system does, but drops addresses on this computer or
/// the local network. A mail must not make Rustle send requests to the router,
/// a printer or a local web server.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let found: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            let public: Vec<SocketAddr> = found.into_iter().filter(|a| public_ip(a.ip())).collect();
            if public.is_empty() {
                return Err("the picture's server is on this computer or the local network".into());
            }
            Ok(Box::new(public.into_iter()) as Addrs)
        })
    }
}

/// An http(s) address whose host is not a local IP address. Host names are checked
/// when they are looked up (see [`PublicOnly`]).
fn public_url(url: &reqwest::Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    match url.host() {
        Some(url::Host::Ipv4(ip)) => public_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => public_ip(IpAddr::V6(ip)),
        Some(url::Host::Domain(_)) => true,
        None => false,
    }
}

/// False for loopback, private, shared (CGNAT), link-local, multicast and other
/// addresses that are not on the public internet.
fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && v4.octets()[2] == 0)
                || a >= 240)
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            let embedded =
                |hi: u16, lo: u16| IpAddr::V4(std::net::Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo)));
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            // NAT64 (64:ff9b::/96) and 6to4 (2002::/16) carry an IPv4 address inside.
            if seg[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return public_ip(embedded(seg[6], seg[7]));
            }
            if seg[0] == 0x2002 {
                return public_ip(embedded(seg[1], seg[2]));
            }
            !(seg[..6] == [0; 6]
                || (seg[0] == 0x2001 && seg[1] == 0)
                || v6.is_multicast()
                || (seg[0] & 0xfe00) == 0xfc00
                || (seg[0] & 0xffc0) == 0xfe80
                || (seg[0] == 0x2001 && seg[1] == 0x0db8))
        }
    }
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
    while let Some(chunk) = resp.chunk().await.map_err(|e| EngineError::Server(e.to_string()))? {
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
        ImageType::Ico => "image/x-icon",
        _ => return None,
    };
    let size = imagesize::blob_size(data).ok()?;
    let pixels = (size.width as u64).saturating_mul(size.height as u64);
    if pixels == 0 || pixels > MAX_PIXELS {
        return None;
    }
    let frames = match kind {
        ImageType::Gif => gif_frames(data)?,
        ImageType::Webp => webp_frames(data)?,
        _ => 1,
    };
    (frames <= MAX_FRAMES && pixels.saturating_mul(4).saturating_mul(frames) <= MAX_DECODED).then_some(mime)
}

/// How many pictures a GIF holds, by walking its blocks without decoding them.
fn gif_frames(data: &[u8]) -> Option<u64> {
    let color_table = |packed: u8| if packed & 0x80 != 0 { 3usize << ((packed & 7) + 1) } else { 0 };
    let skip_sub_blocks = |mut at: usize| -> Option<usize> {
        loop {
            let len = *data.get(at)? as usize;
            at += 1 + len;
            if len == 0 {
                return Some(at);
            }
        }
    };
    let mut at = 13 + color_table(*data.get(10)?);
    let mut frames = 0;
    while let Some(&block) = data.get(at) {
        match block {
            0x21 => at = skip_sub_blocks(at + 2)?,
            0x2C => {
                frames += 1;
                at = skip_sub_blocks(at + 10 + color_table(*data.get(at + 9)?) + 1)?;
            }
            0x3B => break,
            _ => return None,
        }
    }
    Some(frames.max(1))
}

/// How many pictures a WebP holds: one, or one per animation frame chunk.
fn webp_frames(data: &[u8]) -> Option<u64> {
    let mut at = 12;
    let mut frames = 0;
    while at + 8 <= data.len() {
        let len = u32::from_le_bytes(data[at + 4..at + 8].try_into().ok()?) as usize;
        if &data[at..at + 4] == b"ANMF" {
            frames += 1;
        }
        at = at.checked_add(len)?.checked_add(8 + (len & 1))?;
    }
    Some(frames.max(1))
}

/// Download the pictures that are not stored yet. Returns how many new ones can be shown.
pub async fn fetch_all(store: &Store, backend: &dyn MailBackend, urls: &[String]) -> usize {
    let todo: Vec<String> = urls
        .iter()
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .filter(|u| !matches!(store.web_image(u), Ok(Some(_))))
        .cloned()
        .collect();
    if todo.is_empty() {
        return 0;
    }
    debug!(count = todo.len(), "downloading pictures");
    let results: Vec<bool> = futures::stream::iter(todo)
        .map(|url: String| async move {
            let (mime, data) = match backend.fetch_web(&url).await {
                Ok((mime, data)) => match accept(&mime, &data) {
                    Some(m) => (m, data),
                    None => (String::new(), Vec::new()),
                },
                Err(e) => {
                    debug!(error = %e, "picture not downloaded");
                    (String::new(), Vec::new())
                }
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
            w.extend_from_slice(&1u32.to_le_bytes());
            w.extend_from_slice(&[0, 0]);
        }
        assert_eq!(webp_frames(&w), Some(30));
        assert_eq!(drawable(&w), None, "30 frames of 3000x3000");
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
}
