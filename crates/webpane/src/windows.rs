//! WebView2, through the `wry` crate.

#![expect(unsafe_code, reason = "Win32 and WebView2 calls; each block says why it is safe")]

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::http::{Request, Response};
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};

// wry serves the custom scheme `rustle` on Windows as the web address `ORIGIN`.
use crate::{Going, ORIGIN, PAGE_PATH, Page, WebPane, answer, going_to};

/// See [`crate::load_system_dlls_only`].
pub(crate) fn load_system_dlls_only() {
    use ::windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories, SetDllDirectoryW,
    };
    // SAFETY: process-wide settings with no pointers kept; called before other threads load DLLs.
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
        let _ = SetDllDirectoryW(::windows::core::w!(""));
    }
    tracing::debug!("DLLs load from System32 only");
}

/// The window the web view becomes a child of.
struct Parent(RawWindowHandle);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: the handle was read from a living window just before. If that window
        // was closed in between, Windows refuses to make the child and `create` fails.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

pub struct SystemPane {
    view: WebView,
    /// Must live as long as the web view.
    _context: WebContext,
    /// What the web view's requests are answered from.
    served: Arc<Mutex<Page>>,
    /// Every request the web view made, for the test with the real web view.
    #[cfg(test)]
    asked: Arc<Mutex<Vec<String>>>,
    loads: u64,
    visible: bool,
    bounds: (f32, f32, f32, f32),
    zoom: f64,
}

fn locked(page: &Mutex<Page>) -> std::sync::MutexGuard<'_, Page> {
    page.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl SystemPane {
    pub fn create(
        window: RawWindowHandle,
        data_dir: PathBuf,
        links: async_channel::Sender<String>,
    ) -> Result<Self, String> {
        let served = Arc::new(Mutex::new(Page::default()));
        let for_requests = served.clone();
        #[cfg(test)]
        let asked = Arc::new(Mutex::new(Vec::new()));
        #[cfg(test)]
        let noted = asked.clone();
        let (clicked, opened) = (links.clone(), links);
        let mut context = WebContext::new(Some(data_dir));
        let view = WebViewBuilder::new_with_web_context(&mut context)
            .with_visible(false)
            // The keyboard stays with the window (the message list), also when a mail is opened.
            .with_focused(false)
            .with_incognito(true)
            .with_javascript_disabled()
            .with_devtools(false)
            .with_hotkeys_zoom(false)
            .with_clipboard(false)
            .with_background_color((255, 255, 255, 255))
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
            .with_custom_protocol("rustle".into(), move |_id, request: Request<Vec<u8>>| {
                let wanted = request.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
                #[cfg(test)]
                noted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(wanted.clone());
                // Copy out and let go of the lock before the answer is built.
                let page = locked(&for_requests).clone();
                let a = answer(&page, &wanted);
                let mut response = Response::builder()
                    .status(200)
                    .header("Content-Type", a.mime)
                    .header("Cache-Control", "no-store")
                    .header("X-Content-Type-Options", "nosniff");
                if let Some(policy) = a.policy {
                    response = response.header("Content-Security-Policy", policy);
                }
                response.body(Cow::Owned(a.body)).unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
            })
            .with_navigation_handler(move |url| match going_to(&url) {
                Going::Load => true,
                Going::HandToApp(link) => {
                    let _ = clicked.try_send(link);
                    false
                }
                Going::Stay => false,
            })
            .with_new_window_req_handler(move |url, _| {
                if let Going::HandToApp(link) = going_to(&url) {
                    let _ = opened.try_send(link);
                }
                NewWindowResponse::Deny
            })
            .with_url(format!("{ORIGIN}{PAGE_PATH}?v=0"))
            .build_as_child(&Parent(window))
            .map_err(|e| e.to_string())?;
        tracing::info!("web view for the original look is ready");
        Ok(Self {
            view,
            _context: context,
            served,
            #[cfg(test)]
            asked,
            loads: 0,
            visible: false,
            bounds: (0., 0., 0., 0.),
            zoom: 1.0,
        })
    }
}

impl WebPane for SystemPane {
    fn show(&mut self, page: &Page) -> Result<(), String> {
        {
            let mut served = locked(&self.served);
            if !served.differs_from(page) {
                // The same page from another piece of memory: remember that one, so the
                // next frame sees at once that nothing changed.
                served.html = page.html.clone();
                return Ok(());
            }
            *served = page.clone();
        }
        self.loads += 1;
        tracing::debug!(page = page.id, files = page.files.len(), "web view loads a page");
        self.view.load_url(&format!("{ORIGIN}{PAGE_PATH}?v={}", self.loads)).map_err(|e| e.to_string())
    }

    fn place(&mut self, x: f32, y: f32, width: f32, height: f32) {
        let bounds = (x, y, width.max(0.), height.max(0.));
        if bounds != self.bounds {
            self.bounds = bounds;
            let rect = Rect {
                position: LogicalPosition::new(f64::from(bounds.0), f64::from(bounds.1)).into(),
                size: LogicalSize::new(f64::from(bounds.2), f64::from(bounds.3)).into(),
            };
            if let Err(e) = self.view.set_bounds(rect) {
                tracing::warn!(error = %e, "could not place the web view");
            }
        }
        if !self.visible {
            self.visible = true;
            if let Err(e) = self.view.set_visible(true) {
                tracing::warn!(error = %e, "could not show the web view");
            }
        }
    }

    fn hide(&mut self) {
        if self.visible {
            self.visible = false;
            if let Err(e) = self.view.set_visible(false) {
                tracing::warn!(error = %e, "could not hide the web view");
            }
        }
    }

    fn set_zoom(&mut self, factor: f64) {
        if (factor - self.zoom).abs() > 0.001 {
            self.zoom = factor;
            if let Err(e) = self.view.zoom(factor) {
                tracing::warn!(error = %e, "could not set the zoom of the web view");
            }
        }
    }

    fn print(&mut self) -> Result<(), String> {
        // Runs from the app (ExecuteScript), not from the page: page scripts stay off.
        self.view.print().map_err(|e| e.to_string())
    }
}

/// The real WebView2, in a real window. It needs the WebView2 runtime and a desktop to
/// make windows on, so it is not part of the normal test run:
/// `cargo test -p rustle-webpane -- --ignored` (the Windows job of CI runs it).
#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::num::NonZeroIsize;
    use std::time::{Duration, Instant};

    use raw_window_handle::Win32WindowHandle;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
        WINDOW_EX_STYLE, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
    };
    use windows::core::w;

    use super::*;

    /// Let window messages through (the web view lives on them) until `done` says so.
    fn pump_until(what: &str, pane: &SystemPane, mut done: impl FnMut(&[String]) -> bool) {
        let started = Instant::now();
        loop {
            let mut msg = MSG::default();
            // SAFETY: plain message loop of this thread; `msg` is ours.
            unsafe {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let asked = pane.asked.lock().unwrap().clone();
            if done(&asked) {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "waited a minute for: {what}. Asked so far: {asked:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn pump_for(time: Duration, pane: &SystemPane) {
        let until = Instant::now() + time;
        pump_until("some time to pass", pane, |_| Instant::now() >= until);
    }

    #[test]
    #[ignore = "needs the WebView2 runtime and a desktop session"]
    fn the_real_web_view_shows_a_page_from_memory_runs_nothing_and_follows_no_link() {
        // As in rustle.exe: the web view must work when DLLs load from System32 only.
        crate::load_system_dlls_only();
        // SAFETY: a plain top-level window of a class Windows always has.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Rustle web view test"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                40,
                40,
                900,
                700,
                None,
                None,
                None,
                None,
            )
        }
        .expect("a window to put the web view in");
        let parent = RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::new(hwnd.0 as isize).unwrap()));
        let dir = tempfile::tempdir().unwrap();
        let (links, clicked) = async_channel::unbounded::<String>();
        let mut pane = SystemPane::create(parent, dir.path().join("webview"), links).expect("WebView2 can be made");

        // A page with everything a mail must not be able to do. The policy here allows
        // scripts on purpose: the web view itself has them switched off.
        let mut files = HashMap::new();
        files.insert("/pic?src=cid%3Alogo".to_string(), ("image/gif".to_string(), Arc::new(crate::NOTHING.to_vec())));
        let page = Page {
            id: 1,
            html: "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
                   <meta http-equiv=\"refresh\" content=\"1;url=https://away.example/gone\"></head><body>\
                   <p>Hello</p><img src=\"/pic?src=cid%3Alogo\"><img src=\"/pic?src=https%3A%2F%2Fimg.example%2Fa%20b.png%3Fx%3D1%26y%3D2\">\
                   <script>new Image().src = '/pic?src=a-script-ran';</script>\
                   <img src=\"x\" onerror=\"new Image().src='/pic?src=a-handler-ran'\">\
                   <img src=\"/pic?src=the-end\"></body></html>"
                .into(),
            policy: "default-src 'none'; img-src 'self' data:; script-src 'unsafe-inline'".into(),
            files,
        };
        pane.show(&page).unwrap();
        pane.place(0., 0., 600., 400.);
        pane.set_zoom(1.25);
        pump_until("the page and its pictures", &pane, |asked| {
            asked.iter().any(|a| a == "/pic?src=the-end") && asked.iter().any(|a| a.starts_with("/mail?v=1"))
        });
        // The page jumps away by itself after a second: that must come to us, not happen.
        pump_until("the page's own jump to another address", &pane, |_| !clicked.is_empty());
        assert_eq!(clicked.try_recv().unwrap(), "https://away.example/gone");
        pump_for(Duration::from_millis(500), &pane);
        let asked = pane.asked.lock().unwrap().clone();
        // Pictures are asked from us, with the address as we wrote it.
        assert!(asked.iter().any(|a| a == "/pic?src=cid%3Alogo"), "{asked:?}");
        assert!(
            asked.iter().any(|a| crate::unescaped(a) == b"/pic?src=https://img.example/a b.png?x=1&y=2"),
            "{asked:?}"
        );
        assert!(!asked.iter().any(|a| a.contains("ran")), "a script ran in the page: {asked:?}");
        assert!(!asked.iter().any(|a| a.contains("gone")), "the web view left the page: {asked:?}");

        // The policy that comes with the page is obeyed: this one allows no pictures at all.
        let strict = Page {
            id: 2,
            html: "<!DOCTYPE html><html><body><img src=\"/pic?src=not-allowed\"><p>Second</p></body></html>".into(),
            policy: "default-src 'none'".into(),
            files: HashMap::new(),
        };
        pane.show(&strict).unwrap();
        pump_until("the second page", &pane, |asked| asked.iter().any(|a| a.starts_with("/mail?v=2")));
        pump_for(Duration::from_secs(1), &pane);
        let asked = pane.asked.lock().unwrap().clone();
        assert!(!asked.iter().any(|a| a.contains("not-allowed")), "the policy was not obeyed: {asked:?}");

        // The same page again is not loaded again; hiding and showing work.
        let before = asked.len();
        pane.show(&strict).unwrap();
        pane.hide();
        pane.place(10., 10., 300., 200.);
        pump_for(Duration::from_millis(300), &pane);
        assert_eq!(pane.asked.lock().unwrap().len(), before);

        drop(pane);
        // SAFETY: our own window, made above.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
