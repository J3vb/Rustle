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

/// Download with a plain HTTP GET. No cookies, no referrer, a generic name.
pub async fn download(url: &str) -> Result<(String, Vec<u8>), EngineError> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .user_agent("Mozilla/5.0 (compatible; Rustle mail client)")
        .build()
        .map_err(|e| EngineError::Server(e.to_string()))?;
    let resp = client.get(url).send().await.map_err(|e| EngineError::Server(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(EngineError::Server(format!("HTTP {}", resp.status().as_u16())));
    }
    if resp.content_length().is_some_and(|n| n as usize > MAX_BYTES) {
        return Err(EngineError::Server("picture too big".into()));
    }
    let mime = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
        .unwrap_or_default();
    let bytes = resp.bytes().await.map_err(|e| EngineError::Server(e.to_string()))?;
    Ok((mime, bytes.to_vec()))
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
