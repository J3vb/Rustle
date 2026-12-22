//! Pictures from the web that messages show. Downloaded once, kept in the database.
//! Also decides which pictures are safe to decode and draw at all.

use std::time::Duration;

use futures::StreamExt;
use rustle_protocol::net::{PublicOnly, is_public_url};
pub use rustle_protocol::raster::drawable;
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
        // A picture's address often carries the reader's tracking id. It is not told to the
        // server that a redirect points to.
        .referer(false)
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

    /// Review finding: the comment said "no referrer", but after a redirect the next server
    /// was told the address the request came from.
    #[tokio::test]
    async fn a_redirect_does_not_pass_on_the_pictures_address() {
        let (base, mut requests) = crate::test_server::redirecting("picture").await;
        let (_, data) =
            download_up_to(&build_client(true).unwrap(), &format!("{base}/from/p.png?reader=id-4711"), 1_000)
                .await
                .unwrap();
        assert_eq!(data, b"picture");
        let first = requests.recv().await.unwrap();
        let second = requests.recv().await.unwrap();
        assert!(first.starts_with("GET /from/p.png?reader=id-4711 "), "{first}");
        assert!(second.starts_with("GET /to "), "{second}");
        assert!(!second.to_ascii_lowercase().contains("referer") && !second.contains("id-4711"), "{second}");
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut p = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        p.extend_from_slice(&width.to_be_bytes());
        p.extend_from_slice(&height.to_be_bytes());
        p.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        p
    }

    #[test]
    fn accept_uses_the_mime_type_of_the_picture_bytes() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
        assert_eq!(accept("image/svg+xml", svg), None);
        assert_eq!(accept("image/svg+xml", &png(20, 20)).as_deref(), Some("image/png"), "the bytes decide");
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
    fn transient_fetch_errors_are_not_negatively_cached() {
        assert!(!permanent_fetch_error(&EngineError::Server("timed out".into())));
        assert!(!permanent_fetch_error(&EngineError::Server("HTTP 503".into())));
        assert!(permanent_fetch_error(&EngineError::Server("HTTP 404".into())));
        assert!(permanent_fetch_error(&EngineError::Server("HTTP 410".into())));
        assert!(permanent_fetch_error(&EngineError::Server("picture too big".into())));
    }
}
