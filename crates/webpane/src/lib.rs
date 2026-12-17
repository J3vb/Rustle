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
            || (!Arc::ptr_eq(&self.html, &other.html) && self.html != other.html)
            || self.files.len() != other.files.len()
            || self.files.keys().any(|k| !other.files.contains_key(k))
    }
}

/// What goes back to the web view for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub mime: String,
    pub body: Vec<u8>,
    /// Only on the page itself.
    pub policy: Option<String>,
}

/// A see-through picture of one pixel: what a picture is while it is not downloaded
/// (or not allowed), so the page keeps its shape and shows no "broken picture" marks.
pub(crate) const NOTHING: &[u8] = &[
    0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff,
    0x21, 0xf9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02,
    0x02, 0x44, 0x01, 0x00, 0x3b,
];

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
    let found = page.files.get(path_and_query).or_else(|| {
        let asked = unescaped(path_and_query);
        page.files.iter().find(|(key, _)| unescaped(key) == asked).map(|(_, file)| file)
    });
    match found {
        Some((mime, data)) => Answer { mime: mime.clone(), body: data.to_vec(), policy: None },
        None => Answer { mime: "image/gif".into(), body: NOTHING.to_vec(), policy: None },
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

/// The web view never leaves the page of the mail by itself.
pub fn going_to(url: &str) -> Going {
    let own_page = format!("{ORIGIN}{PAGE_PATH}");
    let rest = url.strip_prefix(&own_page);
    if url == "about:blank" || rest.is_some_and(|r| r.is_empty() || r.starts_with('?') || r.starts_with('#')) {
        return Going::Load;
    }
    // "http://rustle.localhost/…": a link without a full address, which in a mail leads nowhere.
    let lower = url.to_ascii_lowercase();
    if lower == ORIGIN || lower.starts_with(&format!("{ORIGIN}/")) || lower.starts_with(&format!("{ORIGIN}?")) {
        return Going::Stay;
    }
    Going::HandToApp(url.to_string())
}

/// What the page tells the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromPage {
    /// The user clicked a link. The web view did not follow it.
    Clicked(String),
    /// The mouse rests on a link to this address (see [`hovered_link`]); `None`: on no link.
    Hovered(Option<String>),
}

/// The web view's status text (the address of the link under the mouse) as a link the
/// app should say something about. `None` for no link, or one that leads nowhere.
pub fn hovered_link(status: &str) -> Option<String> {
    match going_to(status.trim()) {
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

/// A web view inside a window.
pub trait WebPane {
    /// Make this the page on screen. Loads only when it differs from the page that is
    /// there (see [`Page::differs_from`]), so it is cheap to call on every frame.
    fn show(&mut self, page: &Page) -> Result<(), String>;
    /// Where the web view sits, in the window's own (logical) pixels. Also makes it visible.
    fn place(&mut self, x: f32, y: f32, width: f32, height: f32);
    fn hide(&mut self);
    /// 1.0 is the page's own size.
    fn set_zoom(&mut self, factor: f64);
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
        assert_eq!((logo.mime.as_str(), logo.body.as_slice(), logo.policy), ("image/png", &[1u8, 2, 3][..], None));
    }

    #[test]
    fn a_picture_is_found_whatever_escapes_the_web_view_writes() {
        let p = page();
        for asked in ["/pic?src=cid%3alogo", "/pic?src=cid:logo", "/pic?src=%63id%3Alogo"] {
            assert_eq!(answer(&p, asked).mime, "image/png", "{asked}");
        }
        assert_eq!(answer(&p, "/pic?src=cid%3Alogo2").mime, "image/gif");
    }

    #[test]
    fn the_web_view_only_ever_loads_the_page_of_the_mail() {
        for own in ["http://rustle.localhost/mail?v=3", "http://rustle.localhost/mail?v=3#totals", "about:blank"] {
            assert_eq!(going_to(own), Going::Load, "{own}");
        }
        // A link without a full address would otherwise replace the mail by an empty page.
        for nowhere in [
            "http://rustle.localhost/unsubscribe.html",
            "http://rustle.localhost/mailbox",
            "http://rustle.localhost/pic?src=cid%3Alogo",
            "http://rustle.localhost/",
            "HTTP://RUSTLE.LOCALHOST/x",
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
    fn only_links_that_lead_somewhere_are_hovered() {
        assert_eq!(hovered_link("https://shop.example/track?id=1"), Some("https://shop.example/track?id=1".into()));
        assert_eq!(hovered_link(" mailto:help@shop.example "), Some("mailto:help@shop.example".into()));
        for status in ["", "  ", "http://rustle.localhost/mail#top", "http://rustle.localhost/x", "about:blank"] {
            assert_eq!(hovered_link(status), None, "{status:?}");
        }
    }

    #[test]
    fn a_picture_that_is_not_there_is_an_empty_picture() {
        let p = page();
        for asked in ["/pic?src=https%3A%2F%2Ftracker.example%2Fp.gif", "/favicon.ico", "/", "/pic"] {
            let a = answer(&p, asked);
            assert_eq!(a.mime, "image/gif", "{asked}");
            assert!(a.body.starts_with(b"GIF89a") && a.policy.is_none());
        }
    }

    #[test]
    fn the_web_view_loads_again_only_for_another_page_or_new_pictures() {
        let p = page();
        assert!(!p.differs_from(&p.clone()));
        let mut other_mail = p.clone();
        other_mail.id = 8;
        assert!(p.differs_from(&other_mail));
        let mut same_text = p.clone();
        same_text.html = "<html><body>Hi</body></html>".into();
        assert!(!p.differs_from(&same_text), "the same mail opened again is not loaded again");
        let mut new_text = p.clone();
        new_text.html = "<html><body>Ho</body></html>".into();
        assert!(p.differs_from(&new_text));
        let mut more = p.clone();
        more.files.insert("/pic?src=x".into(), ("image/png".into(), Arc::new(vec![9])));
        assert!(p.differs_from(&more) && more.differs_from(&p));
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
