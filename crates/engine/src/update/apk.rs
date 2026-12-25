//! The phone app's update: look for a newer `rustle.apk` on GitHub Releases and
//! download it. There is no minisign here. Android only installs an APK over
//! Rustle when it is signed with the same key, and the app checks that too
//! before it asks Android to install.

use std::path::Path;

use tracing::{info, warn};

use super::{HttpGet, RELEASES_URL, asset_url, newer_release, write_atomic};
use crate::EngineError;

pub const APK_ASSET: &str = "rustle.apk";
const MAX_APK_BYTES: usize = 200 * 1_048_576;

/// The newest release, when it is newer than `current` and has the APK: its version and address.
fn pick(release_json: &[u8], current: &str) -> Result<Option<(String, String)>, EngineError> {
    let Some((version, assets)) = newer_release(release_json, current)? else { return Ok(None) };
    Ok(asset_url(&assets, APK_ASSET).map(|url| (version, url)))
}

async fn latest(http: &dyn HttpGet, current: &str) -> Result<Option<(String, String)>, EngineError> {
    pick(&http.get(RELEASES_URL, 2 * 1_048_576).await?, current)
}

/// The version that can be downloaded, if there is a newer one.
pub async fn find(http: &dyn HttpGet, current: &str) -> Result<Option<String>, EngineError> {
    Ok(latest(http, current).await?.map(|(version, _)| version))
}

/// Download version `wanted` to the file `to`. Fails when the newest release is
/// no longer that one: another version needs its own tap.
pub async fn download(http: &dyn HttpGet, current: &str, wanted: &str, to: &Path) -> Result<(), EngineError> {
    let url = match latest(http, current).await? {
        Some((version, url)) if version == wanted => url,
        _ => {
            warn!(%wanted, "release changed before download");
            return Err(EngineError::Server("That version is no longer the newest one. Check again.".into()));
        }
    };
    info!(version = %wanted, "downloading update");
    let apk = http.get(&url, MAX_APK_BYTES).await?;
    let bytes = apk.len();
    let to = to.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<(), EngineError> {
        let dir = to.parent().ok_or_else(|| EngineError::Invalid("update path has no folder".into()))?;
        std::fs::create_dir_all(dir).map_err(|e| EngineError::Server(format!("update folder: {e}")))?;
        write_atomic(dir, &to, &apk)
    })
    .await
    .map_err(|e| EngineError::Server(format!("saving update failed: {e}")))??;
    info!(version = %wanted, bytes, "update downloaded");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use async_trait::async_trait;

    use super::*;

    struct FakeWeb(HashMap<String, Vec<u8>>);

    #[async_trait]
    impl HttpGet for FakeWeb {
        async fn get(&self, url: &str, _limit: usize) -> Result<Vec<u8>, EngineError> {
            self.0.get(url).cloned().ok_or_else(|| EngineError::Server("HTTP 404".into()))
        }
    }

    const APK_URL: &str = "https://releases.example.com/rustle.apk";

    fn web(tag: &str, asset: &str, url: &str) -> FakeWeb {
        let release = serde_json::json!({
            "tag_name": tag,
            "assets": [{"name": asset, "browser_download_url": url}]
        });
        FakeWeb(HashMap::from([
            (RELEASES_URL.to_string(), release.to_string().into_bytes()),
            (APK_URL.to_string(), b"apk".to_vec()),
        ]))
    }

    #[tokio::test]
    async fn only_a_newer_release_with_a_public_apk_is_offered() {
        let found = |w: FakeWeb| async move { find(&w, "0.6.0").await.unwrap() };
        assert_eq!(found(web("v0.7.0", APK_ASSET, APK_URL)).await.as_deref(), Some("0.7.0"));
        assert_eq!(found(web("v0.6.0", APK_ASSET, APK_URL)).await, None, "same version");
        assert_eq!(found(web("v0.7.0", "rustle.exe", APK_URL)).await, None, "a release without the APK");
        assert_eq!(found(web("v0.7.0", APK_ASSET, "http://releases.example.com/rustle.apk")).await, None);
        assert_eq!(found(web("v0.7.0", APK_ASSET, "https://127.0.0.1/rustle.apk")).await, None);
    }

    #[tokio::test]
    async fn downloads_the_version_that_was_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("update").join("rustle.apk");
        let w = web("v0.7.0", APK_ASSET, APK_URL);
        download(&w, "0.6.0", "0.7.0", &to).await.unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"apk");
    }

    #[tokio::test]
    async fn another_version_than_asked_is_not_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("rustle.apk");
        let w = web("v0.8.0", APK_ASSET, APK_URL);
        assert!(download(&w, "0.6.0", "0.7.0", &to).await.is_err());
        assert!(!to.exists());
    }
}
