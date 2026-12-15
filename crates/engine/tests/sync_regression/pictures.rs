//! Regression tests for pictures from the web in mail.

use super::*;

/// Just enough of a PNG for its size to be read.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    v.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    v
}

#[tokio::test]
async fn pictures_are_downloaded_once_and_pixels_are_dropped() {
    let s = setup();
    s.server.serve_web("https://img.x.be/banner.png", "image/png", &png(600, 200));
    s.server.serve_web("https://t.x.be/open.png", "image/png", &png(1, 1));
    s.server.serve_web("https://x.be/page.html", "text/html", b"<html></html>");
    let urls: Vec<String> = [
        "https://img.x.be/banner.png",
        "https://t.x.be/open.png",
        "https://x.be/page.html",
        "https://img.x.be/missing.png",
        "cid:logo@x",
    ]
    .iter()
    .map(|u| u.to_string())
    .collect();
    let backend = s.server.clone();
    let shown = rustle_engine::images::fetch_all(&s.store, &backend, &urls).await;
    assert_eq!(shown, 1);
    assert_eq!(s.server.web_fetch_count(), 4, "cid pictures are not fetched from the web");
    let (mime, data) = s.store.web_image("https://img.x.be/banner.png").unwrap().unwrap();
    assert_eq!((mime.as_str(), data.len()), ("image/png", png(600, 200).len()));
    for hidden in ["https://t.x.be/open.png", "https://x.be/page.html", "https://img.x.be/missing.png"] {
        assert_eq!(s.store.web_image(hidden).unwrap(), Some((String::new(), Vec::new())), "{hidden}");
    }
    rustle_engine::images::fetch_all(&s.store, &backend, &urls).await;
    assert_eq!(s.server.web_fetch_count(), 4, "nothing is downloaded twice");
}

#[test]
fn engine_reports_when_pictures_are_ready() {
    let s = setup();
    s.server.deliver("INBOX", "News", "x@y.be", 1);
    s.server.serve_web("https://img.x.be/a.png", "image/png", &png(50, 50));
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(s.sync());
    let m = s.first_inbox_message();
    let handle = Engine::start(EngineConfig {
        store: s.store.clone(),
        backend: Arc::new(s.server.clone()),
        credentials: s.creds.clone(),
        secrets: Arc::new(MemorySecrets::default()),
        authorizer: Arc::new(rustle_accounts::FakeAuthorizer { refuse: false }),
        sync_interval: None,
        sync_options: SyncOptions::default(),
        updates: None,
        outbox: Default::default(),
        watch: None,
    });
    handle.send(Command::FetchImages { message: m.id, urls: vec!["https://img.x.be/a.png".into()] });
    let ev = rt
        .block_on(async { tokio::time::timeout(Duration::from_secs(5), handle.events.recv()).await.unwrap().unwrap() });
    assert_eq!(ev, Event::ImagesReady { message: m.id });
    assert!(s.store.web_image("https://img.x.be/a.png").unwrap().is_some_and(|(_, d)| !d.is_empty()));
    handle.shutdown();
}
