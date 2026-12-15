//! Auto-update: look for a newer Rustle on GitHub Releases. When the user asks,
//! download it and check it against its published SHA-256. Installing (swapping
//! the exe and restarting) is up to the app, once the user clicks "Restart".
//!
//! A release must have two assets: `rustle.exe` and `rustle.exe.sha256`
//! (the hex digest, optionally followed by the file name).

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tracing::{debug, info, warn};

use crate::EngineError;

pub const EXE_ASSET: &str = "rustle.exe";
pub const SUM_ASSET: &str = "rustle.exe.sha256";
/// The newest published release of the public repository.
pub const RELEASES_URL: &str = "https://api.github.com/repos/J3vb/Rustle/releases/latest";
/// A download bigger than this is refused.
const MAX_EXE_BYTES: usize = 200 * 1_048_576;

#[derive(Debug, Clone)]
pub struct UpdateConfig {
    /// The running version (`CARGO_PKG_VERSION`).
    pub current_version: String,
    pub releases_url: String,
    /// Where downloaded versions are kept until installed.
    pub dir: PathBuf,
    /// How often to look again after the check at startup.
    pub interval: Duration,
}

/// A newer version, downloaded and checked, ready to install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyUpdate {
    pub version: String,
    pub path: PathBuf,
}

/// Plain HTTP GET, so tests can stand in for GitHub.
#[async_trait]
pub trait HttpGet: Send + Sync {
    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, EngineError>;
}

pub struct WebGet;

#[async_trait]
impl HttpGet for WebGet {
    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, EngineError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(300))
            .user_agent("Rustle-updater")
            .build()
            .map_err(|e| EngineError::Server(e.to_string()))?;
        let mut resp = client
            .get(url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json, application/octet-stream")
            .send()
            .await
            .map_err(|e| EngineError::Server(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(EngineError::Server(format!("HTTP {}", resp.status().as_u16())));
        }
        if resp.content_length().is_some_and(|n| n as usize > limit) {
            return Err(EngineError::Server("download too big".into()));
        }
        // Read in parts: a server that sends no length must not fill the memory either.
        let mut data = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| EngineError::Server(e.to_string()))? {
            if data.len() + chunk.len() > limit {
                return Err(EngineError::Server("download too big".into()));
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// What a release offers: its version and where its two files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub exe_url: String,
    pub sum_url: String,
}

/// Read the GitHub release JSON. Returns an offer only for a published, stable
/// release that is newer than `current` and has both files.
pub fn pick_offer(release_json: &[u8], current: &str) -> Result<Option<Offer>, EngineError> {
    let release: Release =
        serde_json::from_slice(release_json).map_err(|e| EngineError::Server(format!("release info: {e}")))?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let version = release.tag_name.trim_start_matches('v').to_string();
    let (Ok(new), Ok(now)) = (semver::Version::parse(&version), semver::Version::parse(current)) else {
        warn!(tag = %release.tag_name, "release tag is not a version, ignored");
        return Ok(None);
    };
    if new <= now {
        return Ok(None);
    }
    let url = |name: &str| release.assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.clone());
    match (url(EXE_ASSET), url(SUM_ASSET)) {
        (Some(exe_url), Some(sum_url)) => Ok(Some(Offer { version, exe_url, sum_url })),
        _ => {
            warn!(%version, "release has no rustle.exe or checksum, ignored");
            Ok(None)
        }
    }
}

/// True when `data` hashes to the digest in a `.sha256` file.
pub fn checksum_matches(data: &[u8], sum_file: &[u8]) -> bool {
    let text = String::from_utf8_lossy(sum_file);
    let Some(expected) = text.split_whitespace().next() else { return false };
    let actual = hex(&Sha256::digest(data));
    expected.eq_ignore_ascii_case(&actual)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Look for a newer version. Downloads nothing but the release info.
pub async fn find(http: &dyn HttpGet, cfg: &UpdateConfig) -> Result<Option<Offer>, EngineError> {
    let json = http.get(&cfg.releases_url, 2 * 1_048_576).await?;
    let offer = pick_offer(&json, &cfg.current_version)?;
    match &offer {
        Some(o) => info!(version = %o.version, "update available"),
        None => debug!(current = %cfg.current_version, "no newer version"),
    }
    Ok(offer)
}

/// Download the newest version and check it. Returns it once it is on disk and
/// its checksum matches; a version downloaded earlier is not fetched again.
pub async fn download(http: &dyn HttpGet, cfg: &UpdateConfig) -> Result<ReadyUpdate, EngineError> {
    let Some(offer) = find(http, cfg).await? else {
        return Err(EngineError::Invalid("no newer version found".into()));
    };
    let sum = http.get(&offer.sum_url, 4096).await?;
    let path = cfg.dir.join(format!("rustle-{}.exe", offer.version));
    if let Ok(existing) = std::fs::read(&path)
        && checksum_matches(&existing, &sum)
    {
        debug!(version = %offer.version, "update already downloaded");
        return Ok(ReadyUpdate { version: offer.version, path });
    }
    info!(version = %offer.version, "downloading update");
    let exe = http.get(&offer.exe_url, MAX_EXE_BYTES).await?;
    if !checksum_matches(&exe, &sum) {
        return Err(EngineError::Server(format!("update {} failed its checksum, not installed", offer.version)));
    }
    std::fs::create_dir_all(&cfg.dir).map_err(|e| EngineError::Server(format!("update folder: {e}")))?;
    // Write next to the target first, so a half-written file is never taken for a good one.
    let partial = path.with_extension("part");
    std::fs::write(&partial, &exe).map_err(|e| EngineError::Server(format!("saving update: {e}")))?;
    std::fs::rename(&partial, &path).map_err(|e| EngineError::Server(format!("saving update: {e}")))?;
    remove_old_downloads(&cfg.dir, &path);
    info!(version = %offer.version, bytes = exe.len(), "update ready");
    Ok(ReadyUpdate { version: offer.version, path })
}

fn remove_old_downloads(dir: &std::path::Path, keep: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p != keep && name.starts_with("rustle-") && (name.ends_with(".exe") || name.ends_with(".part")) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct FakeWeb {
        files: HashMap<String, Vec<u8>>,
        asked: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl HttpGet for FakeWeb {
        async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, EngineError> {
            self.asked.lock().unwrap().push(url.to_string());
            let data = self.files.get(url).cloned().ok_or_else(|| EngineError::Server("HTTP 404".into()))?;
            if data.len() > limit {
                return Err(EngineError::Server("download too big".into()));
            }
            Ok(data)
        }
    }

    fn release(tag: &str, prerelease: bool) -> Vec<u8> {
        serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": prerelease,
            "assets": [
                {"name": "rustle.exe", "browser_download_url": "https://x/rustle.exe"},
                {"name": "rustle.exe.sha256", "browser_download_url": "https://x/rustle.exe.sha256"},
            ]
        })
        .to_string()
        .into_bytes()
    }

    fn web(tag: &str, exe: &[u8], sum_of: &[u8]) -> FakeWeb {
        let mut files = HashMap::new();
        files.insert("https://api/latest".to_string(), release(tag, false));
        files.insert("https://x/rustle.exe".to_string(), exe.to_vec());
        files.insert(
            "https://x/rustle.exe.sha256".to_string(),
            format!("{}  rustle.exe\n", hex(&Sha256::digest(sum_of))).into_bytes(),
        );
        FakeWeb { files, ..Default::default() }
    }

    fn cfg(dir: &std::path::Path, current: &str) -> UpdateConfig {
        UpdateConfig {
            current_version: current.into(),
            releases_url: "https://api/latest".into(),
            dir: dir.to_path_buf(),
            interval: Duration::from_secs(86_400),
        }
    }

    #[test]
    fn only_newer_stable_releases_are_offered() {
        assert!(pick_offer(&release("v0.2.0", false), "0.1.0").unwrap().is_some());
        assert!(pick_offer(&release("v0.1.0", false), "0.1.0").unwrap().is_none(), "same version");
        assert!(pick_offer(&release("v0.0.9", false), "0.1.0").unwrap().is_none(), "older");
        assert!(pick_offer(&release("v0.3.0", true), "0.1.0").unwrap().is_none(), "pre-release");
        assert!(pick_offer(&release("nightly", false), "0.1.0").unwrap().is_none(), "not a version");
        assert_eq!(pick_offer(&release("v0.10.0", false), "0.9.0").unwrap().unwrap().version, "0.10.0", "10 > 9");
        let no_assets = br#"{"tag_name":"v9.0.0","assets":[]}"#;
        assert!(pick_offer(no_assets, "0.1.0").unwrap().is_none());
    }

    #[test]
    fn checksum_file_formats() {
        let sum = hex(&Sha256::digest(b"abc"));
        assert!(checksum_matches(b"abc", sum.as_bytes()));
        assert!(checksum_matches(b"abc", format!("{}  rustle.exe\r\n", sum.to_uppercase()).as_bytes()));
        assert!(!checksum_matches(b"abd", sum.as_bytes()));
        assert!(!checksum_matches(b"abc", b""));
    }

    #[tokio::test]
    async fn newer_version_is_downloaded_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rustle-0.1.5.exe"), b"old").unwrap();
        let w = web("v0.2.0", b"new exe", b"new exe");
        let offer = find(&w, &cfg(dir.path(), "0.1.0")).await.unwrap().unwrap();
        assert_eq!(offer.version, "0.2.0");
        assert_eq!(*w.asked.lock().unwrap(), ["https://api/latest"], "finding downloads nothing else");
        let ready = download(&w, &cfg(dir.path(), "0.1.0")).await.unwrap();
        assert_eq!(ready.version, "0.2.0");
        assert_eq!(std::fs::read(&ready.path).unwrap(), b"new exe");
        assert!(!dir.path().join("rustle-0.1.5.exe").exists(), "older downloads are cleaned up");
        w.asked.lock().unwrap().clear();
        let again = download(&w, &cfg(dir.path(), "0.1.0")).await.unwrap();
        assert_eq!(again, ready);
        assert!(!w.asked.lock().unwrap().contains(&"https://x/rustle.exe".to_string()), "not downloaded twice");
    }

    #[tokio::test]
    async fn a_download_that_fails_its_checksum_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let w = web("v0.2.0", b"tampered", b"the real exe");
        let err = download(&w, &cfg(dir.path(), "0.1.0")).await.unwrap_err().to_string();
        assert!(err.contains("checksum"), "{err}");
        assert_eq!(std::fs::read_dir(dir.path()).map(|d| d.count()).unwrap_or(0), 0, "nothing saved");
    }

    #[tokio::test]
    async fn up_to_date_downloads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let w = web("v0.1.0", b"x", b"x");
        assert!(find(&w, &cfg(dir.path(), "0.1.0")).await.unwrap().is_none());
        assert_eq!(*w.asked.lock().unwrap(), ["https://api/latest"]);
    }
}
