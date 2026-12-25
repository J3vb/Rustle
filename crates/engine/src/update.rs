//! Auto-update: look for a newer Rustle on GitHub Releases. When the user asks,
//! download it and check its signature. Installing (swapping the exe and
//! restarting) is up to the app, once the user clicks "Restart".
//!
//! A release must have `rustle.exe` and `rustle.exe.minisig`: a minisign
//! signature by Rustle's release key (`update-key.pub`) whose trusted comment is
//! `rustle <version>`, so an older signed exe cannot pose as a newer one.
//! Releases also carry `rustle.exe.sha256` for copies from before signing.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use tracing::{debug, info, warn};

use crate::EngineError;

pub mod apk;

pub const EXE_ASSET: &str = "rustle.exe";
pub const SIG_ASSET: &str = "rustle.exe.minisig";
/// The public half of Rustle's release key. The secret half is the
/// `RUSTLE_UPDATE_KEY` secret on GitHub; only the release workflow uses it.
pub const SIGNING_KEY: &str = include_str!("../update-key.pub");
/// The newest published release of the public repository.
pub const RELEASES_URL: &str = "https://api.github.com/repos/J3vb/Rustle/releases/latest";
/// A download bigger than this is refused.
const MAX_EXE_BYTES: usize = 200 * 1_048_576;
const MAX_SIG_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct UpdateConfig {
    /// The running version (`CARGO_PKG_VERSION`).
    pub current_version: String,
    pub releases_url: String,
    /// Where downloaded versions are kept until installed.
    pub dir: PathBuf,
    /// How often to look again after the check at startup.
    pub interval: Duration,
    /// Look by itself (at startup and every `interval`). Off: only when the user asks.
    pub check_by_itself: bool,
    /// The minisign public key a download must be signed with ([`SIGNING_KEY`]).
    pub signing_key: String,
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

fn update_client() -> Result<&'static reqwest::Client, EngineError> {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .no_proxy()
        .dns_resolver(std::sync::Arc::new(rustle_protocol::net::PublicOnly))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 10 {
                attempt.error("too many update redirects")
            } else if !rustle_protocol::net::is_public_url(attempt.url(), true) {
                attempt.error("update redirect left public https")
            } else {
                attempt.follow()
            }
        }))
        .referer(false)
        .user_agent("Rustle-updater")
        .build()
        .map_err(|e| EngineError::Server(e.to_string()))?;
    Ok(CLIENT.get_or_init(|| built))
}

#[async_trait]
impl HttpGet for WebGet {
    async fn get(&self, url: &str, limit: usize) -> Result<Vec<u8>, EngineError> {
        let parsed = reqwest::Url::parse(url).map_err(|_| EngineError::Invalid("bad update URL".into()))?;
        if !rustle_protocol::net::is_public_url(&parsed, true) {
            return Err(EngineError::Invalid("update URL must use public https".into()));
        }
        let client = update_client()?;
        let mut resp = client
            .get(parsed)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json, application/octet-stream")
            .send()
            .await
            .map_err(|e| EngineError::Server(e.without_url().to_string()))?;
        if !resp.status().is_success() {
            return Err(EngineError::Server(format!("HTTP {}", resp.status().as_u16())));
        }
        if resp.content_length().is_some_and(|n| u64::try_from(limit).is_ok_and(|lim| n > lim)) {
            return Err(EngineError::Server("download too big".into()));
        }
        // Read in parts: a server that sends no length must not fill the memory either.
        let mut data = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| EngineError::Server(e.without_url().to_string()))? {
            if data.len().saturating_add(chunk.len()) > limit {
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

/// What a release offers: its version and where the exe and its signature are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub version: String,
    pub exe_url: String,
    pub sig_url: String,
}

/// Path where the minisign signature of a downloaded `exe_path` is stored.
pub fn sig_path_for(exe_path: &std::path::Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".minisig");
    PathBuf::from(os)
}

/// The version and files of a release that is published, stable and newer than
/// `current`. `None` for any other.
fn newer_release(release_json: &[u8], current: &str) -> Result<Option<(String, Vec<Asset>)>, EngineError> {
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
    if !new.pre.is_empty() || new <= now {
        return Ok(None);
    }
    Ok(Some((version, release.assets)))
}

/// Where the release has `name`, if that is public https.
fn asset_url(assets: &[Asset], name: &str) -> Option<String> {
    let url = &assets.iter().find(|a| a.name == name)?.browser_download_url;
    let public = reqwest::Url::parse(url).is_ok_and(|u| rustle_protocol::net::is_public_url(&u, true));
    if !public {
        warn!(name, "release asset URL is not public https, ignored");
    }
    public.then(|| url.clone())
}

/// Read the GitHub release JSON. Returns an offer only for a published, stable
/// release that is newer than `current` and has the exe and its signature.
pub fn pick_offer(release_json: &[u8], current: &str) -> Result<Option<Offer>, EngineError> {
    let Some((version, assets)) = newer_release(release_json, current)? else { return Ok(None) };
    match (asset_url(&assets, EXE_ASSET), asset_url(&assets, SIG_ASSET)) {
        (Some(exe_url), Some(sig_url)) => Ok(Some(Offer { version, exe_url, sig_url })),
        _ => {
            warn!(%version, "release has no usable rustle.exe or signature, ignored");
            Ok(None)
        }
    }
}

/// Ok when `sig_file` is a good minisign signature of `data` by `key` (a
/// `.pub` file or its key line), made for exactly this `version`.
pub fn check_signature(data: &[u8], sig_file: &[u8], version: &str, key: &str) -> Result<(), String> {
    let key_line = key
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty() && !line.starts_with("untrusted comment:"))
        .ok_or("no release key")?;
    let key = PublicKey::from_base64(key_line).map_err(|e| format!("release key: {e}"))?;
    let text = std::str::from_utf8(sig_file).map_err(|_| "the signature is not text")?;
    let sig = Signature::decode(text).map_err(|e| format!("signature: {e}"))?;
    key.verify(data, &sig, false).map_err(|e| format!("signature: {e}"))?;
    // The signed text comes from the download: it is compared, never echoed into a log.
    if sig.trusted_comment() != format!("rustle {version}") {
        return Err(format!("the signature is for another version, not {version}"));
    }
    Ok(())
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

/// One look for a newer version, as the event the app gets.
pub async fn check(http: &dyn HttpGet, cfg: &UpdateConfig) -> crate::Event {
    match find(http, cfg).await {
        Ok(Some(offer)) => crate::Event::UpdateAvailable { version: offer.version },
        Ok(None) => crate::Event::UpToDate,
        Err(e) => {
            warn!(error = %e, "update check failed");
            crate::Event::UpdateCheckFailed { error: e.to_string() }
        }
    }
}

/// Recheck the version on the button before fetching either asset. A different
/// release needs its own click. A withdrawn release removes the offer entirely.
pub async fn download(http: &dyn HttpGet, cfg: &UpdateConfig, requested: &str) -> crate::Event {
    let result = match find(http, cfg).await {
        Ok(None) => return crate::Event::UpToDate,
        Ok(Some(offer)) if offer.version != requested => {
            info!(%requested, offered = %offer.version, "release changed before download");
            return crate::Event::UpdateAvailable { version: offer.version };
        }
        Ok(Some(offer)) => download_offer(http, cfg, offer).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(r) => crate::Event::UpdateReady { version: r.version, path: r.path },
        Err(e) => {
            warn!(error = %e, "update download failed");
            crate::Event::UpdateFailed { version: requested.into(), error: e.to_string() }
        }
    }
}

/// A version downloaded earlier is reused only after checking its signature again.
async fn download_offer(http: &dyn HttpGet, cfg: &UpdateConfig, offer: Offer) -> Result<ReadyUpdate, EngineError> {
    let sig = http.get(&offer.sig_url, MAX_SIG_BYTES).await?;
    let path = cfg.dir.join(format!("rustle-{}.exe", offer.version));
    let sig_path = sig_path_for(&path);
    let already_ready = {
        let (dir, path, sig_path, sig, version, key) = (
            cfg.dir.clone(),
            path.clone(),
            sig_path.clone(),
            sig.clone(),
            offer.version.clone(),
            cfg.signing_key.clone(),
        );
        tokio::task::spawn_blocking(move || -> Result<bool, EngineError> {
            // Only a plain file of a sane size is read (not a link, not something huge).
            let plain = std::fs::symlink_metadata(&path)
                .is_ok_and(|m| m.file_type().is_file() && m.len() <= MAX_EXE_BYTES as u64);
            if plain
                && let Ok(existing) = std::fs::read(&path)
                && check_signature(&existing, &sig, &version, &key).is_ok()
            {
                if std::fs::read(&sig_path).ok().as_deref() != Some(sig.as_slice()) {
                    std::fs::create_dir_all(&dir).map_err(|e| EngineError::Server(format!("update folder: {e}")))?;
                    write_atomic(&dir, &sig_path, &sig)?;
                }
                return Ok(true);
            }
            Ok(false)
        })
        .await
        .map_err(|e| EngineError::Server(format!("update check failed: {e}")))??
    };
    if already_ready {
        debug!(version = %offer.version, "update already downloaded");
        return Ok(ReadyUpdate { version: offer.version, path });
    }
    info!(version = %offer.version, "downloading update");
    let exe = http.get(&offer.exe_url, MAX_EXE_BYTES).await?;
    let exe_len = exe.len();
    let (dir, write_path, write_sig_path, version, key) =
        (cfg.dir.clone(), path.clone(), sig_path, offer.version.clone(), cfg.signing_key.clone());
    tokio::task::spawn_blocking(move || -> Result<(), EngineError> {
        if let Err(why) = check_signature(&exe, &sig, &version, &key) {
            warn!(version = %version, %why, "update refused");
            return Err(EngineError::Server(format!(
                "update {version} is not signed with Rustle's release key, not installed",
            )));
        }
        std::fs::create_dir_all(&dir).map_err(|e| EngineError::Server(format!("update folder: {e}")))?;
        write_atomic(&dir, &write_path, &exe)?;
        write_atomic(&dir, &write_sig_path, &sig)?;
        remove_old_downloads(&dir, &write_path, &write_sig_path);
        Ok(())
    })
    .await
    .map_err(|e| EngineError::Server(format!("saving update failed: {e}")))??;
    info!(version = %offer.version, bytes = exe_len, "update ready");
    Ok(ReadyUpdate { version: offer.version, path })
}

fn write_atomic(dir: &std::path::Path, dest: &std::path::Path, bytes: &[u8]) -> Result<(), EngineError> {
    use std::io::Write;
    static NONCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let pid = std::process::id();
    let (partial, mut file) = loop {
        let n = NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let candidate = dir.join(format!(".rustle-{pid}-{n}.part"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(EngineError::Server(format!("saving update: {e}"))),
        }
    };
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&partial);
        return Err(EngineError::Server(format!("saving update: {e}")));
    }
    drop(file);
    std::fs::rename(&partial, dest).map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        EngineError::Server(format!("saving update: {e}"))
    })
}

fn remove_old_downloads(dir: &std::path::Path, keep_exe: &std::path::Path, keep_sig: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let own_part_prefix = format!(".rustle-{}-", std::process::id());
    for e in entries.flatten() {
        let p = e.path();
        if p == keep_exe || p == keep_sig {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with(&own_part_prefix) && name.ends_with(".part") {
            continue;
        }
        if (name.starts_with("rustle-") || name.starts_with(".rustle-"))
            && (name.ends_with(".exe") || name.ends_with(".exe.minisig") || name.ends_with(".part"))
        {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use minisign::{KeyAlgorithm, KeyPair};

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
                {"name": "rustle.exe", "browser_download_url": "https://releases.example.com/rustle.exe"},
                {"name": "rustle.exe.sha256", "browser_download_url": "https://releases.example.com/rustle.exe.sha256"},
                {"name": "rustle.exe.minisig", "browser_download_url": "https://releases.example.com/rustle.exe.minisig"},
            ]
        })
        .to_string()
        .into_bytes()
    }

    /// A made-up release key, new for each test.
    fn key(alg: KeyAlgorithm) -> KeyPair {
        KeyPair::generate_unencrypted_keypair(alg).unwrap()
    }

    fn public(keys: &KeyPair) -> String {
        keys.pk.to_box().unwrap().into_string()
    }

    fn sign(keys: &KeyPair, data: &[u8], comment: &str) -> Vec<u8> {
        minisign::sign(None, &keys.sk, data, Some(comment), None).unwrap().into_string().into_bytes()
    }

    /// GitHub with one release: `exe` and a signature of `signed` with `comment`.
    fn web(tag: &str, exe: &[u8], keys: &KeyPair, signed: &[u8], comment: &str) -> FakeWeb {
        let mut files = HashMap::new();
        files.insert("https://api.example.com/latest".to_string(), release(tag, false));
        files.insert("https://releases.example.com/rustle.exe".to_string(), exe.to_vec());
        files.insert("https://releases.example.com/rustle.exe.minisig".to_string(), sign(keys, signed, comment));
        FakeWeb { files, ..Default::default() }
    }

    fn cfg(dir: &std::path::Path, current: &str, keys: &KeyPair) -> UpdateConfig {
        UpdateConfig {
            current_version: current.into(),
            releases_url: "https://api.example.com/latest".into(),
            dir: dir.to_path_buf(),
            interval: Duration::from_secs(86_400),
            check_by_itself: true,
            signing_key: public(keys),
        }
    }

    #[test]
    fn only_newer_stable_releases_are_offered() {
        assert!(pick_offer(&release("v0.2.0", false), "0.1.0").unwrap().is_some());
        assert!(pick_offer(&release("v0.1.0", false), "0.1.0").unwrap().is_none(), "same version");
        assert!(pick_offer(&release("v0.0.9", false), "0.1.0").unwrap().is_none(), "older");
        assert!(pick_offer(&release("v0.3.0", true), "0.1.0").unwrap().is_none(), "pre-release flag");
        assert!(pick_offer(&release("v0.3.0-beta.1", false), "0.1.0").unwrap().is_none(), "semver pre-release tag");
        assert!(pick_offer(&release("nightly", false), "0.1.0").unwrap().is_none(), "not a version");
        assert_eq!(pick_offer(&release("v0.10.0", false), "0.9.0").unwrap().unwrap().version, "0.10.0", "10 > 9");
        let no_assets = br#"{"tag_name":"v9.0.0","assets":[]}"#;
        assert!(pick_offer(no_assets, "0.1.0").unwrap().is_none());
        let unsigned = br#"{"tag_name":"v9.0.0","assets":[
            {"name":"rustle.exe","browser_download_url":"https://releases.example.com/rustle.exe"},
            {"name":"rustle.exe.sha256","browser_download_url":"https://releases.example.com/rustle.exe.sha256"}]}"#;
        assert!(pick_offer(unsigned, "0.1.0").unwrap().is_none(), "a release without a signature is never offered");
    }

    #[test]
    fn a_signature_counts_only_for_its_key_its_file_and_its_version() {
        for alg in [KeyAlgorithm::Ed25519, KeyAlgorithm::SlhDsa] {
            let ours = key(alg);
            let good = sign(&ours, b"exe", "rustle 0.2.0");
            assert_eq!(check_signature(b"exe", &good, "0.2.0", &public(&ours)), Ok(()), "{alg}");
            let key_line = public(&ours).lines().last().unwrap().to_string();
            assert_eq!(check_signature(b"exe", &good, "0.2.0", &key_line), Ok(()), "the key line alone works too");

            assert!(check_signature(b"exf", &good, "0.2.0", &public(&ours)).is_err(), "other file");
            let theirs = key(alg);
            let forged = sign(&theirs, b"exe", "rustle 0.2.0");
            assert!(check_signature(b"exe", &forged, "0.2.0", &public(&ours)).is_err(), "other key");
            let old = sign(&ours, b"exe", "rustle 0.1.0");
            let err = check_signature(b"exe", &old, "0.2.0", &public(&ours)).unwrap_err();
            assert!(err.contains("another version"), "an old signed exe cannot pose as a new one");
        }
        let ours = key(KeyAlgorithm::Ed25519);
        assert!(check_signature(b"exe", b"", "0.2.0", &public(&ours)).is_err(), "empty signature");
        assert!(check_signature(b"exe", &[0xff, 0xfe], "0.2.0", &public(&ours)).is_err(), "not text");
        let good = sign(&ours, b"exe", "rustle 0.2.0");
        assert!(check_signature(b"exe", &good, "0.2.0", "").is_err(), "no key");
    }

    #[test]
    fn the_shipped_release_key_is_the_release_key() {
        let line = SIGNING_KEY.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap();
        assert!(PublicKey::from_base64(line).is_ok(), "update-key.pub must hold a minisign key");
        // Key id C54DD826B738FCA8 (SLH-DSA). Change this only when the key is replaced on purpose,
        // the way docs/releasing.md says: a stand-in key must never ship.
        assert_eq!(
            line, "U0yo/Di3JthNxTOw+R4d32U26eN+qaxpuSb1JIUgOl6FTSAxjqpMqym0",
            "update-key.pub is not the release key"
        );
    }

    #[tokio::test]
    async fn a_changed_or_withdrawn_offer_never_downloads_assets() {
        let dir = tempfile::tempdir().unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let cfg = cfg(dir.path(), "0.1.0", &keys);
        for (latest, expected) in
            [("v0.1.0", crate::Event::UpToDate), ("v0.3.0", crate::Event::UpdateAvailable { version: "0.3.0".into() })]
        {
            let w = web(latest, b"x", &keys, b"x", "rustle 0.3.0");
            assert_eq!(download(&w, &cfg, "0.2.0").await, expected);
            assert_eq!(*w.asked.lock().unwrap(), [cfg.releases_url.as_str()]);
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    async fn ready_update(w: &FakeWeb, cfg: &UpdateConfig) -> ReadyUpdate {
        match download(w, cfg, "0.2.0").await {
            crate::Event::UpdateReady { version, path } => ReadyUpdate { version, path },
            event => panic!("expected a verified download, got {event:?}"),
        }
    }

    #[tokio::test]
    async fn retry_repairs_a_missing_executable_or_signature() {
        let dir = tempfile::tempdir().unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let cfg = cfg(dir.path(), "0.1.0", &keys);
        let w = web("v0.2.0", b"exe", &keys, b"exe", "rustle 0.2.0");
        let ready = ready_update(&w, &cfg).await;
        let sig_path = sig_path_for(&ready.path);
        for missing in [&sig_path, &ready.path] {
            std::fs::remove_file(missing).unwrap();
            assert_eq!(ready_update(&w, &cfg).await, ready);
            let exe = std::fs::read(&ready.path).unwrap();
            let sig = std::fs::read(&sig_path).unwrap();
            check_signature(&exe, &sig, &ready.version, &cfg.signing_key).unwrap();
        }
    }

    #[tokio::test]
    async fn newer_version_is_downloaded_once() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rustle-0.1.5.exe"), b"old").unwrap();
        std::fs::write(dir.path().join("rustle-0.1.5.exe.minisig"), b"oldsig").unwrap();
        let own_part = dir.path().join(format!(".rustle-{}-99.part", std::process::id()));
        let foreign_part = dir.path().join(".rustle-0-1.part");
        std::fs::write(&own_part, b"in-flight").unwrap();
        std::fs::write(&foreign_part, b"stale").unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let w = web("v0.2.0", b"new exe", &keys, b"new exe", "rustle 0.2.0");
        let offer = find(&w, &cfg(dir.path(), "0.1.0", &keys)).await.unwrap().unwrap();
        assert_eq!(offer.version, "0.2.0");
        assert_eq!(*w.asked.lock().unwrap(), ["https://api.example.com/latest"], "finding downloads nothing else");
        let ready = ready_update(&w, &cfg(dir.path(), "0.1.0", &keys)).await;
        assert_eq!(ready.version, "0.2.0");
        assert_eq!(std::fs::read(&ready.path).unwrap(), b"new exe");
        assert!(sig_path_for(&ready.path).exists(), "sidecar signature saved for install-time verification");
        assert!(!dir.path().join("rustle-0.1.5.exe").exists(), "older downloads are cleaned up");
        assert!(!dir.path().join("rustle-0.1.5.exe.minisig").exists(), "older signatures are cleaned up");
        assert!(own_part.exists(), "in-flight .part files from this process are preserved");
        assert!(!foreign_part.exists(), "stale .part files from older processes are cleaned up");
        w.asked.lock().unwrap().clear();
        let again = ready_update(&w, &cfg(dir.path(), "0.1.0", &keys)).await;
        assert_eq!(again, ready);
        assert!(
            !w.asked.lock().unwrap().contains(&"https://releases.example.com/rustle.exe".to_string()),
            "not downloaded twice"
        );
    }

    #[tokio::test]
    async fn non_https_and_private_urls_are_refused() {
        let http_asset = br#"{"tag_name":"v9.0.0","assets":[
            {"name":"rustle.exe","browser_download_url":"http://releases.example.com/rustle.exe"},
            {"name":"rustle.exe.minisig","browser_download_url":"https://releases.example.com/rustle.exe.minisig"}]}"#;
        assert!(pick_offer(http_asset, "0.1.0").unwrap().is_none());
        let local_asset = br#"{"tag_name":"v9.0.0","assets":[
            {"name":"rustle.exe","browser_download_url":"https://127.0.0.1/rustle.exe"},
            {"name":"rustle.exe.minisig","browser_download_url":"https://releases.example.com/rustle.exe.minisig"}]}"#;
        assert!(pick_offer(local_asset, "0.1.0").unwrap().is_none(), "loopback asset URL is refused");
        let single_label = br#"{"tag_name":"v9.0.0","assets":[
            {"name":"rustle.exe","browser_download_url":"https://intranet/rustle.exe"},
            {"name":"rustle.exe.minisig","browser_download_url":"https://intranet/rustle.exe.minisig"}]}"#;
        assert!(pick_offer(single_label, "0.1.0").unwrap().is_none(), "single-label asset URL is refused");
        assert!(WebGet.get("http://127.0.0.1/latest", 1024).await.is_err());
        assert!(WebGet.get("https://127.0.0.1/latest", 1024).await.is_err());
    }

    #[tokio::test]
    async fn a_download_with_a_bad_signature_is_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let w = web("v0.2.0", b"tampered", &keys, b"the real exe", "rustle 0.2.0");
        let event = download(&w, &cfg(dir.path(), "0.1.0", &keys), "0.2.0").await;
        let crate::Event::UpdateFailed { version, error } = event else { panic!("expected failed download") };
        assert_eq!(version, "0.2.0");
        assert!(error.contains("not signed"), "{error}");
        assert_eq!(std::fs::read_dir(dir.path()).map(|d| d.count()).unwrap_or(0), 0, "nothing saved");
    }

    #[tokio::test]
    async fn a_file_left_on_disk_is_checked_again_before_it_is_used() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("rustle-0.2.0.exe"), b"swapped on disk").unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let w = web("v0.2.0", b"new exe", &keys, b"new exe", "rustle 0.2.0");
        let ready = ready_update(&w, &cfg(dir.path(), "0.1.0", &keys)).await;
        assert_eq!(std::fs::read(&ready.path).unwrap(), b"new exe", "the signed exe replaced it");
    }

    #[tokio::test]
    async fn up_to_date_downloads_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let w = web("v0.1.0", b"x", &keys, b"x", "rustle 0.1.0");
        assert!(find(&w, &cfg(dir.path(), "0.1.0", &keys)).await.unwrap().is_none());
        assert_eq!(*w.asked.lock().unwrap(), ["https://api.example.com/latest"]);
    }

    #[tokio::test]
    async fn a_check_says_newer_newest_or_what_went_wrong() {
        let dir = tempfile::tempdir().unwrap();
        let keys = key(KeyAlgorithm::Ed25519);
        let w = web("v0.2.0", b"x", &keys, b"x", "rustle 0.2.0");
        assert_eq!(
            check(&w, &cfg(dir.path(), "0.1.0", &keys)).await,
            crate::Event::UpdateAvailable { version: "0.2.0".into() }
        );
        assert_eq!(check(&w, &cfg(dir.path(), "0.2.0", &keys)).await, crate::Event::UpToDate);
        let offline = FakeWeb::default();
        assert_eq!(
            check(&offline, &cfg(dir.path(), "0.1.0", &keys)).await,
            crate::Event::UpdateCheckFailed { error: EngineError::Server("HTTP 404".into()).to_string() }
        );
        assert!(
            w.asked.lock().unwrap().iter().all(|u| u == "https://api.example.com/latest"),
            "a check downloads no exe"
        );
    }
}
