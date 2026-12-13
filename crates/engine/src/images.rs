//! Pictures from the web that messages show. Downloaded once, kept in the database.

use std::time::Duration;

use futures::StreamExt;
use rustle_storage::Store;
use tracing::{debug, info, warn};

use crate::EngineError;
use crate::backend::MailBackend;

/// Larger pictures are not shown.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
const PARALLEL: usize = 6;

/// One HTTP client for all pictures, so connections to the same server are reused.
fn client() -> Result<&'static reqwest::Client, EngineError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (compatible; Rustle mail client)")
        .build()
        .map_err(|e| EngineError::Server(e.to_string()))?;
    Ok(CLIENT.get_or_init(|| built))
}

/// Download with a plain HTTP GET. No cookies, no referrer, a generic name.
pub async fn download(url: &str) -> Result<(String, Vec<u8>), EngineError> {
    download_up_to(url, MAX_BYTES).await
}

/// Stops as soon as more than `max` bytes have arrived, also when the server
/// did not say how big the picture is.
async fn download_up_to(url: &str, max: usize) -> Result<(String, Vec<u8>), EngineError> {
    let mut resp = client()?.get(url).send().await.map_err(|e| EngineError::Server(e.to_string()))?;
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
/// "not shown": not a picture, too big, or a 1x1 tracking pixel.
pub fn accept(mime: &str, data: &[u8]) -> Option<String> {
    if data.is_empty() || data.len() > MAX_BYTES {
        return None;
    }
    let size = imagesize::blob_size(data).ok();
    if size.as_ref().is_some_and(|s| s.width <= 3 && s.height <= 3) {
        return None;
    }
    let sniffed = match imagesize::image_type(data).ok()? {
        imagesize::ImageType::Png => "image/png",
        imagesize::ImageType::Jpeg => "image/jpeg",
        imagesize::ImageType::Gif => "image/gif",
        imagesize::ImageType::Webp => "image/webp",
        imagesize::ImageType::Bmp => "image/bmp",
        imagesize::ImageType::Tiff => "image/tiff",
        imagesize::ImageType::Ico => "image/x-icon",
        _ if mime == "image/svg+xml" => "image/svg+xml",
        _ => return None,
    };
    Some(sniffed.to_string())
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
        let base = format!("http://{}", listener.local_addr().unwrap());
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

        let (mime, data) = download_up_to(&format!("{base}/sized"), 10_000).await.unwrap();
        assert_eq!((mime.as_str(), data.len()), ("image/png", 5_000));
        let (_, data) = download_up_to(&format!("{base}/unsized"), 10_000).await.unwrap();
        assert_eq!(data.len(), 5_000);
        let (_, data) = download_up_to(&format!("{base}/unsized"), 5_000).await.unwrap();
        assert_eq!(data.len(), 5_000, "exactly at the limit is fine");

        let err = download_up_to(&format!("{base}/sized"), 1_000).await.unwrap_err();
        assert!(err.to_string().contains("too big"), "{err}");
        let err = download_up_to(&format!("{base}/unsized"), 1_000).await.unwrap_err();
        assert!(err.to_string().contains("too big"), "{err}");

        let err = download_up_to(&format!("{base}/missing"), 1_000).await.unwrap_err();
        assert!(err.to_string().contains("404"), "{err}");
    }
}
