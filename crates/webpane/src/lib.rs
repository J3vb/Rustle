//! The part of a window that draws a mail's own HTML with the system's web view
//! (WebView2 on Windows). The app decides what the page is and where it sits; this crate
//! only hands it to the web view and answers the page's requests from memory.
//!
//! The web view never goes to the internet for a page: it is created with scripts off,
//! every page and picture is served by [`answer`], and a click on a link is not followed
//! but sent to the app through a channel. So is the link the mouse rests on: the app
//! answers with the words of a small box that the web view shows under the mouse.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_focus;
#[cfg(windows)]
mod windows_tip;

/// True where [`system_pane`] can work.
pub const AVAILABLE: bool = cfg!(windows);

/// The web address the web view knows the app by. It is not a real place on the web:
/// every request to it is answered by [`answer`].
pub const ORIGIN: &str = "http://rustle.localhost";

/// The path the page itself is served at.
pub const PAGE_PATH: &str = "/mail";

/// What the web view shows: one page, and what it may ask for.
#[derive(Clone, Default)]
pub struct Page {
    /// Which mail this is. Another id means another page.
    pub id: u64,
    pub html: Arc<str>,
    /// Sent with the page as its `Content-Security-Policy`.
    pub policy: String,
    /// The files the page can get: path and query as the page asks for it
    /// (`/pic?src=…`), with mime type and bytes.
    pub files: HashMap<String, (String, Arc<Vec<u8>>)>,
}

impl Page {
    /// Does showing `other` after this page need the web view to load again?
    /// The same mail opened once more is the same page: loading it again would only
    /// make it flash and lose the place the user scrolled to.
    pub fn differs_from(&self, other: &Page) -> bool {
        self.id != other.id
            || self.policy != other.policy
            || (!Arc::ptr_eq(&self.html, &other.html) && self.html != other.html)
            || self.files.len() != other.files.len()
            || self.files.iter().any(|(k, (mime, bytes))| {
                other.files.get(k).is_none_or(|(other_mime, other_bytes)| {
                    mime != other_mime || (!Arc::ptr_eq(bytes, other_bytes) && bytes != other_bytes)
                })
            })
    }
}

/// Content-Security-Policy attached to every non-HTML subresource (pictures and placeholders)
/// so even a direct load of a subresource runs in a sandboxed, script-free context.
pub const SUBRESOURCE_POLICY: &str = "default-src 'none'; sandbox";

/// Only plain raster image MIME types are ever served by the custom protocol; SVG, HTML,
/// scripts, and unknown types fall back to the 1x1 transparent placeholder GIF.
/// Returns a canonical static MIME token so arbitrary header parameters never reach `Content-Type`.
pub(crate) fn safe_image_mime(mime: &str) -> Option<&'static str> {
    let essence = mime.split(';').next().unwrap_or("").trim();
    if essence.eq_ignore_ascii_case("image/png") {
        Some("image/png")
    } else if essence.eq_ignore_ascii_case("image/jpeg") {
        Some("image/jpeg")
    } else if essence.eq_ignore_ascii_case("image/gif") {
        Some("image/gif")
    } else if essence.eq_ignore_ascii_case("image/webp") {
        Some("image/webp")
    } else if essence.eq_ignore_ascii_case("image/bmp") {
        Some("image/bmp")
    } else if essence.eq_ignore_ascii_case("image/tiff") {
        Some("image/tiff")
    } else {
        None
    }
}

/// Extract numeric `v=<load_id>` query parameter from a path-and-query or full URL.
#[cfg(any(windows, test))]
pub(crate) fn query_load_id(uri_or_path: &str) -> Option<u64> {
    let (_, query) = uri_or_path.split_once('?')?;
    let query = query.split('#').next().unwrap_or(query);
    query.split('&').find_map(|pair| pair.strip_prefix("v=").and_then(|v| v.parse::<u64>().ok()))
}

/// What goes back to the web view for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub mime: String,
    pub body: Vec<u8>,
    /// Sent on the page itself, and a strict sandbox policy on every subresource.
    pub policy: Option<String>,
}

/// A see-through picture of one pixel: what a picture is while it is not downloaded
/// (or not allowed), so the page keeps its shape and shows no "broken picture" marks.
pub(crate) const NOTHING: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff,
    0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02,
    0x02, 0x44, 0x01, 0x00, 0x3b,
];

/// A [`Page`] with pre-indexed unescaped file paths and its navigation `load_id` so the web
/// view answers requests in O(1) and never serves a newer mail's `cid:` images to an older
/// in-flight navigation.
#[cfg(any(windows, test))]
pub(crate) struct ServedPage {
    load_id: u64,
    page: Page,
    unescaped_files: HashMap<Vec<u8>, (&'static str, Arc<Vec<u8>>)>,
}

#[cfg(any(windows, test))]
impl ServedPage {
    #[cfg(test)]
    pub(crate) fn new(page: Page) -> Self {
        Self::with_load_id(page, 0)
    }

    pub(crate) fn with_load_id(page: Page, load_id: u64) -> Self {
        let mut unescaped_files = HashMap::with_capacity(page.files.len());
        for (key, (mime, data)) in &page.files {
            if let Some(canon) = safe_image_mime(mime) {
                unescaped_files.entry(unescaped(key)).or_insert_with(|| (canon, data.clone()));
            }
        }
        Self { load_id, page, unescaped_files }
    }

    pub(crate) fn page(&self) -> &Page {
        &self.page
    }

    #[cfg(test)]
    pub(crate) fn answer(&self, path_and_query: &str) -> Answer {
        self.answer_for(path_and_query, None)
    }

    pub(crate) fn answer_for(&self, path_and_query: &str, referer: Option<&str>) -> Answer {
        let path = path_and_query.split('?').next().unwrap_or_default();
        if path == PAGE_PATH {
            if self.load_id != 0 && query_load_id(path_and_query).is_some_and(|v| v != self.load_id) {
                return Answer {
                    mime: "text/html; charset=utf-8".into(),
                    body: Vec::new(),
                    policy: Some("default-src 'none'".into()),
                };
            }
            return Answer {
                mime: "text/html; charset=utf-8".into(),
                body: self.page.html.as_bytes().to_vec(),
                policy: Some(self.page.policy.clone()),
            };
        }
        if self.load_id != 0 && referer.and_then(query_load_id).is_some_and(|v| v != self.load_id) {
            return Answer {
                mime: "image/gif".into(),
                body: NOTHING.to_vec(),
                policy: Some(SUBRESOURCE_POLICY.into()),
            };
        }
        let found = self
            .page
            .files
            .get(path_and_query)
            .and_then(|(mime, data)| Some((safe_image_mime(mime)?, data)))
            .or_else(|| self.unescaped_files.get(&unescaped(path_and_query)).map(|(mime, data)| (*mime, data)));
        match found {
            Some((mime, data)) => {
                Answer { mime: mime.into(), body: data.to_vec(), policy: Some(SUBRESOURCE_POLICY.into()) }
            }
            None => {
                Answer { mime: "image/gif".into(), body: NOTHING.to_vec(), policy: Some(SUBRESOURCE_POLICY.into()) }
            }
        }
    }
}

/// Answer a request of the page from what the app gave. Nothing is ever fetched.
pub fn answer(page: &Page, path_and_query: &str) -> Answer {
    let path = path_and_query.split('?').next().unwrap_or_default();
    if path == PAGE_PATH {
        return Answer {
            mime: "text/html; charset=utf-8".into(),
            body: page.html.as_bytes().to_vec(),
            policy: Some(page.policy.clone()),
        };
    }
    // The web view may write the same address with other escapes than we did.
    let found =
        page.files.get(path_and_query).and_then(|(mime, data)| Some((safe_image_mime(mime)?, data))).or_else(|| {
            let asked = unescaped(path_and_query);
            page.files.iter().find_map(|(key, (mime, data))| {
                (unescaped(key) == asked).then(|| safe_image_mime(mime).map(|m| (m, data))).flatten()
            })
        });
    match found {
        Some((mime, data)) => {
            Answer { mime: mime.into(), body: data.to_vec(), policy: Some(SUBRESOURCE_POLICY.into()) }
        }
        None => Answer { mime: "image/gif".into(), body: NOTHING.to_vec(), policy: Some(SUBRESOURCE_POLICY.into()) },
    }
}

/// `%41` and `A` are the same byte.
fn unescaped(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex =
            (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    out
}

/// What happens when the web view wants to go to an address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Going {
    /// The page of the mail itself (also a jump inside it): the web view loads it.
    Load,
    /// A link the user clicked: the app decides, the web view stays where it is.
    HandToApp(String),
    /// Nothing happens (a link in the mail that leads nowhere).
    Stay,
}

/// True when `lower` (already ASCII-lowercased) has host `rustle.localhost` under any scheme,
/// port, userinfo, or trailing dot.
fn is_local_origin_host(lower: &str) -> bool {
    let Some((_, after_scheme)) = lower.split_once("://") else { return false };
    let authority = after_scheme.split(['/', '?', '#', '\\']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("").trim_end_matches('.');
    host == "rustle.localhost"
}

/// Whether WebView2 may let a resource request pass through to our custom protocol (or safe
/// inline raster data URLs / `about:blank`). Every other URI is rejected with 403 before
/// touching the network.
#[cfg(any(windows, test))]
pub(crate) fn allowed_resource_uri(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    if lower == "about:blank" || lower.starts_with(&format!("{ORIGIN}/")) {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("data:") {
        let mime = rest.split([';', ',']).next().unwrap_or("").trim();
        return safe_image_mime(mime).is_some();
    }
    false
}

/// The web view never leaves the page of the mail by itself.
pub fn going_to(url: &str) -> Going {
    let own_page = format!("{ORIGIN}{PAGE_PATH}");
    let rest = url.strip_prefix(&own_page);
    if url == "about:blank" || rest.is_some_and(|r| r.is_empty() || r.starts_with('?') || r.starts_with('#')) {
        return Going::Load;
    }
    // Any URL targeting our internal host (relative link, port, https, fragment) leads nowhere.
    let lower = url.to_ascii_lowercase();
    if is_local_origin_host(&lower) || lower.starts_with("about:") {
        return Going::Stay;
    }
    Going::HandToApp(url.to_string())
}

/// Is this key press (a Windows virtual-key code) for reading the mail, so that it stays
/// in the web view while the keyboard is there? Every other key is the app's: Delete,
/// Escape, Ctrl+R and so on. The scroll keys stay: passed on, the arrows would open
/// another mail (and mark it read) under someone who is reading.
#[cfg(any(windows, test))]
pub(crate) fn key_stays_in_page(key: u32, ctrl: bool, alt: bool) -> bool {
    match key {
        // Shift, Ctrl, Alt, Caps Lock, the Windows keys, Num and Scroll Lock: alone they
        // ask for nothing, and Ctrl must not move the keyboard before the C of a copy.
        0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0x90 | 0x91 | 0xA0..=0xA5 => true,
        // Print Screen, the browser, volume and media keys, and input method keys.
        0x2C | 0xA6..=0xB7 | 0xE5 | 0xE7 => true,
        _ if alt => false,
        // Ctrl with Insert, A or C: copy and select all.
        0x2D | 0x41 | 0x43 => ctrl,
        // End and Home, also with Ctrl: to the bottom or top of the mail.
        0x23 | 0x24 => true,
        // Tab, Enter: to a link and follow it. Page Up, Page Down and the arrows: scroll.
        0x09 | 0x0D | 0x21 | 0x22 | 0x25..=0x28 => !ctrl,
        _ => false,
    }
}

/// What the page tells the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromPage {
    /// The user clicked a link. The web view did not follow it.
    Clicked(String),
    /// The mouse rests on a link to this address (see [`hovered_link`]); `None`: on no link.
    Hovered(Option<String>),
}

/// Longest link status text accepted from the web view (64 KiB). A cut address would not be
/// found among the mail's links, and would lose a wrapped link's target at its end.
const MAX_HOVERED_LINK: usize = 64 * 1024;

/// The web view's status text (the address of the link under the mouse) as a link the
/// app should say something about. `None` for no link, or one that leads nowhere.
pub fn hovered_link(status: &str) -> Option<String> {
    let trimmed = status.trim();
    let bounded = if trimmed.len() > MAX_HOVERED_LINK {
        let mut end = MAX_HOVERED_LINK;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        &trimmed[..end]
    } else {
        trimmed
    };
    match going_to(bounded) {
        Going::HandToApp(url) if !url.is_empty() => Some(url),
        _ => None,
    }
}

/// The small box under the mouse that says where a link goes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tip {
    /// The first line, in bold.
    pub title: String,
    /// The lines under it. May be empty.
    pub text: String,
    /// Shows a warning sign before the title.
    pub warning: bool,
    /// Colours as `0xRRGGBB`.
    pub background: u32,
    pub color: u32,
}

/// Choose the Win32 tooltip's `(title, body)` text: when a warning has no body, keep the
/// title and warning icon visible rather than collapsing it into a plain body-only tip.
#[cfg(any(windows, test))]
pub(crate) fn tip_parts(tip: &Tip) -> (&str, &str) {
    if tip.text.trim().is_empty() {
        if tip.warning { (&tip.title, " ") } else { ("", &tip.title) }
    } else {
        (&tip.title, &tip.text)
    }
}

/// Encode `text` into a NUL-terminated UTF-16 buffer for Win32 tooltips, stripping embedded
/// NULs and control characters (keeping `\n` when `allow_newlines` is true) and capping at
/// `max_utf16` UTF-16 code units without splitting a surrogate pair.
#[cfg(any(windows, test))]
pub(crate) fn clean_tip_wide(text: &str, allow_newlines: bool, max_utf16: Option<usize>) -> Vec<u16> {
    let mut out = Vec::new();
    for c in text.chars() {
        if c == '\0' || (c.is_control() && !(allow_newlines && c == '\n')) {
            continue;
        }
        let units = c.len_utf16();
        if let Some(limit) = max_utf16
            && out.len() + units > limit
        {
            break;
        }
        let mut buf = [0u16; 2];
        out.extend_from_slice(c.encode_utf16(&mut buf));
    }
    out.push(0);
    out
}

/// A web view inside a window.
pub trait WebPane {
    /// Make this the page on screen. Loads only when it differs from the page that is
    /// there (see [`Page::differs_from`]), so it is cheap to call on every frame.
    fn show(&mut self, page: &Page) -> Result<(), String>;
    /// Where the web view sits, in the window's own (logical) pixels. Also makes it visible.
    fn place(&mut self, x: f32, y: f32, width: f32, height: f32);
    /// Also gives the keyboard back to the window if it was in the web view.
    fn hide(&mut self);
    /// Clear the currently loaded page and subresource map (used when locking or leaving HTML mail).
    fn clear(&mut self) {
        self.hide();
    }
    /// 1.0 is the page's own size.
    fn set_zoom(&mut self, factor: f64);
    /// Report whether the current document and its images are ready for printing.
    /// The callback can be asynchronous. A false result can be polled again.
    fn check_print_ready(&self, ready: async_channel::Sender<bool>) -> Result<(), String>;
    /// Open the print window for the page that is shown (the page's own scripts stay off).
    fn print(&mut self) -> Result<(), String>;
    /// Show `tip` just under the mouse, or take it away (`None`). It also goes away by
    /// itself when the web view is hidden or loads another page.
    fn show_tip(&mut self, tip: Option<&Tip>);
}

/// Let Windows load DLLs only from System32, never from the folder rustle.exe runs
/// in or the current folder. rustle.exe often runs from Downloads, where a mail
/// attachment named like a system DLL could otherwise be loaded. Call it first
/// thing in `main`. Lives here because the WebView2 test checks the web view
/// still works with it. Does nothing on other systems.
pub fn load_system_dlls_only() {
    #[cfg(windows)]
    windows::load_system_dlls_only();
}

/// Make the system's web view as a child of `window`. Links the user clicks, and the link
/// the mouse rests on, arrive on `links`; the web view itself never follows one. `data_dir` is where the web view
/// keeps its own files.
///
/// On Windows the making waits for WebView2 while window messages go on. Call it from a
/// task, not from inside a GPUI update, or those messages find the app busy.
pub fn system_pane(
    window: RawWindowHandle,
    data_dir: PathBuf,
    links: async_channel::Sender<FromPage>,
) -> Result<Box<dyn WebPane>, String> {
    #[cfg(windows)]
    {
        windows::SystemPane::create(window, data_dir, links).map(|pane| Box::new(pane) as Box<dyn WebPane>)
    }
    #[cfg(not(windows))]
    {
        let _ = (window, data_dir, links);
        Err("the original look needs Windows (WebView2)".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Page {
        let mut files = HashMap::new();
        files.insert("/pic?src=cid%3Alogo".to_string(), ("image/png".to_string(), Arc::new(vec![1, 2, 3])));
        Page { id: 7, html: "<html><body>Hi</body></html>".into(), policy: "default-src 'none'".into(), files }
    }

    #[test]
    fn the_page_comes_with_its_policy_and_pictures_come_from_memory() {
        let p = page();
        let mail = answer(&p, "/mail?v=3");
        assert_eq!(mail.mime, "text/html; charset=utf-8");
        assert_eq!(mail.body, b"<html><body>Hi</body></html>");
        assert_eq!(mail.policy.as_deref(), Some("default-src 'none'"));
        let logo = answer(&p, "/pic?src=cid%3Alogo");
        assert_eq!(
            (logo.mime.as_str(), logo.body.as_slice(), logo.policy.as_deref()),
            ("image/png", &[1u8, 2, 3][..], Some(SUBRESOURCE_POLICY))
        );
    }

    #[test]
    fn svg_and_html_subresources_are_refused() {
        let mut p = page();
        p.files.insert("/pic?src=svg".into(), ("image/svg+xml".into(), Arc::new(b"<svg/>".to_vec())));
        p.files.insert("/pic?src=doc".into(), ("text/html".into(), Arc::new(b"<b>x</b>".to_vec())));
        p.files.insert("/pic?src=ico".into(), ("image/x-icon".into(), Arc::new(vec![0, 0, 1, 0])));
        let served = ServedPage::new(p.clone());
        assert_eq!(served.page().id, p.id);
        for path in ["/pic?src=svg", "/pic?src=doc", "/pic?src=ico"] {
            let direct = answer(&p, path);
            let indexed = served.answer(path);
            assert_eq!(direct, indexed, "{path}");
            assert_eq!(direct.mime, "image/gif", "{path}");
            assert_eq!(direct.body, NOTHING, "{path}");
            assert_eq!(direct.policy.as_deref(), Some(SUBRESOURCE_POLICY), "{path}");
        }
    }

    #[test]
    fn a_picture_is_found_whatever_escapes_the_web_view_writes() {
        let p = page();
        let served = ServedPage::new(p.clone());
        for asked in ["/pic?src=cid%3alogo", "/pic?src=cid:logo", "/pic?src=%63id%3Alogo"] {
            assert_eq!(answer(&p, asked).mime, "image/png", "{asked}");
            assert_eq!(served.answer(asked).mime, "image/png", "{asked}");
        }
        assert_eq!(answer(&p, "/pic?src=cid%3Alogo2").mime, "image/gif");
        assert_eq!(served.answer("/pic?src=cid%3Alogo2").mime, "image/gif");
    }

    #[test]
    fn the_web_view_only_ever_loads_the_page_of_the_mail() {
        for own in ["http://rustle.localhost/mail?v=3", "http://rustle.localhost/mail?v=3#totals", "about:blank"] {
            assert_eq!(going_to(own), Going::Load, "{own}");
        }
        // A link without a full address (or another scheme/port to our host) leads nowhere.
        for nowhere in [
            "http://rustle.localhost/unsubscribe.html",
            "http://rustle.localhost/mailbox",
            "http://rustle.localhost/pic?src=cid%3Alogo",
            "http://rustle.localhost/",
            "HTTP://RUSTLE.LOCALHOST/x",
            "http://rustle.localhost:80/x",
            "https://rustle.localhost/x",
            "http://rustle.localhost#top",
            "http://user@rustle.localhost/x",
            "http://rustle.localhost./x",
            "about:srcdoc",
        ] {
            assert_eq!(going_to(nowhere), Going::Stay, "{nowhere}");
        }
        for link in
            ["https://shop.example/track?id=1", "mailto:help@shop.example", "javascript:alert(1)", "file:///c:/x"]
        {
            assert_eq!(going_to(link), Going::HandToApp(link.to_string()), "the app decides about {link}");
        }
        // Not ours, although it starts the same.
        assert!(matches!(going_to("http://rustle.localhost.evil.example/"), Going::HandToApp(_)));
    }

    #[test]
    fn only_custom_origin_and_raster_data_resources_are_allowed() {
        assert!(allowed_resource_uri("http://rustle.localhost/mail?v=1"));
        assert!(allowed_resource_uri("http://rustle.localhost/pic?src=cid%3A1"));
        assert!(allowed_resource_uri("about:blank"));
        assert!(allowed_resource_uri("data:image/png;base64,AAAA"));
        for blocked in [
            "https://tracker.example/pixel.gif",
            "http://127.0.0.1/secret",
            "http://rustle.localhost:80/mail",
            "https://rustle.localhost/mail",
            "data:image/svg+xml,<svg/>",
            "data:text/html,<b>hi</b>",
            "file:///C:/Windows/win.ini",
        ] {
            assert!(!allowed_resource_uri(blocked), "{blocked}");
        }
    }

    #[test]
    fn keys_pressed_in_the_mail_are_the_apps_unless_they_read_the_mail() {
        const PLAIN: (bool, bool) = (false, false);
        const CTRL: (bool, bool) = (true, false);
        const ALT: (bool, bool) = (false, true);
        // Delete, Escape, F1, F5, Ctrl+R, Ctrl+N, Ctrl+D, Ctrl+Z, Ctrl+Down, Alt+Down, Alt+Up.
        let app = [(0x2E, PLAIN), (0x1B, PLAIN), (0x70, PLAIN), (0x74, PLAIN), (0x52, CTRL), (0x4E, CTRL)];
        let more = [(0x44, CTRL), (0x5A, CTRL), (0x28, CTRL), (0x28, ALT), (0x26, ALT), (0x43, ALT), (0x0D, CTRL)];
        for (key, (ctrl, alt)) in app.into_iter().chain(more) {
            assert!(!key_stays_in_page(key, ctrl, alt), "key {key:#x} ctrl {ctrl} alt {alt}");
        }
        // Scrolling: the arrows, Home, End and Page Up/Down must not open another mail.
        let scroll = [(0x25, PLAIN), (0x26, PLAIN), (0x27, PLAIN), (0x28, PLAIN), (0x24, PLAIN), (0x23, PLAIN)];
        let pages = [(0x21, PLAIN), (0x22, PLAIN), (0x24, CTRL), (0x23, CTRL)];
        // Copy, select all, move between links, and the keys that ask for nothing.
        let page = [(0x43, CTRL), (0x2D, CTRL), (0x41, CTRL), (0x09, PLAIN), (0x0D, PLAIN), (0x11, CTRL)];
        let rest = [(0x10, PLAIN), (0x12, ALT), (0xA2, CTRL), (0xAF, PLAIN), (0x2C, ALT)];
        for (key, (ctrl, alt)) in scroll.into_iter().chain(pages).chain(page).chain(rest) {
            assert!(key_stays_in_page(key, ctrl, alt), "key {key:#x} ctrl {ctrl} alt {alt}");
        }
    }

    #[test]
    fn only_links_that_lead_somewhere_are_hovered() {
        assert_eq!(hovered_link("https://shop.example/track?id=1"), Some("https://shop.example/track?id=1".into()));
        assert_eq!(hovered_link(" mailto:help@shop.example "), Some("mailto:help@shop.example".into()));
        for status in ["", "  ", "http://rustle.localhost/mail#top", "http://rustle.localhost/x", "about:blank"] {
            assert_eq!(hovered_link(status), None, "{status:?}");
        }
        let long = format!("https://shop.example/{}&url=https%3A%2F%2Fevil.example", "a".repeat(5000));
        assert_eq!(hovered_link(&long).as_deref(), Some(long.as_str()), "a long address arrives whole");
        let huge = format!("https://shop.example/{}", "a".repeat(70_000));
        let capped = hovered_link(&huge).unwrap();
        assert!(capped.len() <= MAX_HOVERED_LINK);
        assert!(capped.starts_with("https://shop.example/"));
    }

    #[test]
    fn a_picture_that_is_not_there_is_an_empty_picture() {
        let p = page();
        for asked in ["/pic?src=https%3A%2F%2Ftracker.example%2Fp.gif", "/favicon.ico", "/", "/pic"] {
            let a = answer(&p, asked);
            assert_eq!(a.mime, "image/gif", "{asked}");
            assert!(a.body.starts_with(b"GIF89a"));
            assert_eq!(a.policy.as_deref(), Some(SUBRESOURCE_POLICY));
        }
    }

    #[test]
    fn the_web_view_loads_again_only_for_another_page_policy_or_pictures() {
        let p = page();
        assert!(!p.differs_from(&p.clone()));
        let mut other_mail = p.clone();
        other_mail.id = 8;
        assert!(p.differs_from(&other_mail));
        let mut other_policy = p.clone();
        other_policy.policy = "default-src 'none'; img-src 'self'".into();
        assert!(p.differs_from(&other_policy));
        let mut same_text = p.clone();
        same_text.html = "<html><body>Hi</body></html>".into();
        assert!(!p.differs_from(&same_text), "the same mail opened again is not loaded again");
        let mut new_text = p.clone();
        new_text.html = "<html><body>Ho</body></html>".into();
        assert!(p.differs_from(&new_text));
        let mut more = p.clone();
        more.files.insert("/pic?src=x".into(), ("image/png".into(), Arc::new(vec![9])));
        assert!(p.differs_from(&more) && more.differs_from(&p));
        let mut changed_bytes = p.clone();
        changed_bytes.files.insert("/pic?src=cid%3Alogo".into(), ("image/png".into(), Arc::new(vec![4, 5, 6])));
        assert!(p.differs_from(&changed_bytes));
        let mut changed_mime = p.clone();
        changed_mime.files.insert("/pic?src=cid%3Alogo".into(), ("image/jpeg".into(), Arc::new(vec![1, 2, 3])));
        assert!(p.differs_from(&changed_mime));
    }

    #[test]
    fn tip_wide_strips_nuls_and_never_splits_utf16_surrogate_pairs() {
        let with_nul = clean_tip_wide("mailto:a\0@evil.com\nline2", true, None);
        let decoded = String::from_utf16(&with_nul[..with_nul.len() - 1]).unwrap();
        assert_eq!(decoded, "mailto:a@evil.com\nline2");

        // 98 ASCII chars + 2-unit emoji would be 100 units (> 99), so the emoji must be omitted whole.
        let long_title = format!("{}😀tail", "a".repeat(98));
        let encoded = clean_tip_wide(&long_title, false, Some(99));
        assert_eq!(encoded.len(), 99, "98 units + trailing NUL");
        assert_eq!(encoded[98], 0);
        assert_eq!(String::from_utf16(&encoded[..98]).unwrap(), "a".repeat(98));

        let warn_no_body = Tip { title: "Careful".into(), text: "  ".into(), warning: true, ..Tip::default() };
        assert_eq!(tip_parts(&warn_no_body), ("Careful", " "));
        let plain_no_body = Tip { title: "example.com".into(), text: "".into(), warning: false, ..Tip::default() };
        assert_eq!(tip_parts(&plain_no_body), ("", "example.com"));
    }

    #[test]
    fn canonical_mime_and_load_id_prevent_header_injection_and_cross_mail_cid_leaks() {
        let mut p = page();
        p.files.insert(
            "/pic?src=cid%3Asecret".into(),
            ("IMAGE/PNG; charset=utf-8\r\nX-Injected: 1".into(), Arc::new(vec![9, 8, 7])),
        );
        let served = ServedPage::with_load_id(p, 2);

        // Matching load_id returns canonical static MIME with parameters stripped.
        let ok = served.answer_for("/pic?src=cid%3Asecret", Some("http://rustle.localhost/mail?v=2"));
        assert_eq!(ok.mime, "image/png");
        assert_eq!(ok.body, vec![9, 8, 7]);
        assert_eq!(ok.policy.as_deref(), Some(SUBRESOURCE_POLICY));

        // Stale Referer (v=1 against load_id=2) receives placeholder instead of newer mail's cid image.
        let stale = served.answer_for("/pic?src=cid%3Asecret", Some("http://rustle.localhost/mail?v=1"));
        assert_eq!(stale.mime, "image/gif");
        assert_eq!(stale.body, NOTHING);

        // Stale /mail?v=1 request against load_id=2 receives empty sandboxed body.
        let stale_page = served.answer_for("/mail?v=1", None);
        assert!(stale_page.body.is_empty());
        assert_eq!(stale_page.policy.as_deref(), Some("default-src 'none'"));
        assert_eq!(served.answer_for("/mail?v=2", None).body, b"<html><body>Hi</body></html>");
    }

    #[cfg(not(windows))]
    #[test]
    fn without_windows_there_is_no_web_view_and_it_says_so() {
        use raw_window_handle::{RawWindowHandle, WebWindowHandle};
        let (tx, _rx) = async_channel::unbounded();
        let handle = RawWindowHandle::Web(WebWindowHandle::new(1));
        assert!(system_pane(handle, PathBuf::from("x"), tx).is_err());
    }
}
