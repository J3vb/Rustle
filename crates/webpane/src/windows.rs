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
use crate::windows_tip::LinkTipWindow;
use crate::{FromPage, Going, ORIGIN, PAGE_PATH, Page, Tip, WebPane, answer, going_to, hovered_link};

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
    /// The box under the mouse for the link it rests on.
    tip: Option<LinkTipWindow>,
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
        links: async_channel::Sender<FromPage>,
    ) -> Result<Self, String> {
        let served = Arc::new(Mutex::new(Page::default()));
        let for_requests = served.clone();
        #[cfg(test)]
        let asked = Arc::new(Mutex::new(Vec::new()));
        #[cfg(test)]
        let noted = asked.clone();
        let (clicked, opened, hovered) = (links.clone(), links.clone(), links);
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
                    let _ = clicked.try_send(FromPage::Clicked(link));
                    false
                }
                Going::Stay => false,
            })
            .with_new_window_req_handler(move |url, _| {
                if let Going::HandToApp(link) = going_to(&url) {
                    let _ = opened.try_send(FromPage::Clicked(link));
                }
                NewWindowResponse::Deny
            })
            .with_url(format!("{ORIGIN}{PAGE_PATH}?v=0"))
            .build_as_child(&Parent(window))
            .map_err(|e| e.to_string())?;
        tracing::info!("web view for the original look is ready");
        let tip = match window {
            RawWindowHandle::Win32(handle) => {
                watch_hovered_links(&view, hovered);
                LinkTipWindow::create(::windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _))
            }
            _ => None,
        };
        Ok(Self {
            view,
            _context: context,
            served,
            #[cfg(test)]
            asked,
            tip,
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
        self.show_tip(None);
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
        self.show_tip(None);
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

    fn show_tip(&mut self, tip: Option<&Tip>) {
        let Some(window) = &mut self.tip else { return };
        match tip {
            Some(tip) if self.visible => window.show(tip),
            _ => window.hide(),
        }
    }
}

/// Tell the app which link the mouse rests on. WebView2 knows it as its status text
/// (what a browser shows in its bottom corner); wry has switched that bar off, so the
/// text only comes to us. Without that event (a very old WebView2) links show no box.
fn watch_hovered_links(view: &WebView, hovered: async_channel::Sender<FromPage>) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_12;
    use webview2_com::StatusBarTextChangedEventHandler;
    use windows_core_wv::{Interface, PWSTR};
    use wry::WebViewExtWindows;

    let Ok(core) = view.webview().cast::<ICoreWebView2_12>() else {
        tracing::info!("this WebView2 does not say which link the mouse is on");
        return;
    };
    let handler = StatusBarTextChangedEventHandler::create(Box::new(move |sender, _| {
        let Some(sender) = sender.and_then(|s| s.cast::<ICoreWebView2_12>().ok()) else { return Ok(()) };
        let mut text = PWSTR::null();
        // SAFETY: WebView2 fills `text` with memory we own; `take_pwstr` frees it.
        unsafe { sender.StatusBarText(&mut text)? };
        let link = hovered_link(&webview2_com::take_pwstr(text));
        let _ = hovered.try_send(FromPage::Hovered(link));
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `handler` is a COM object WebView2 keeps a reference to; `token` lives for the call.
    if let Err(e) = unsafe { core.add_StatusBarTextChanged(&handler, &mut token) } {
        tracing::warn!(error = %e, "could not follow which link the mouse is on");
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
    use windows::Win32::Foundation::HWND;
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

    fn test_window() -> (HWND, RawWindowHandle) {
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
        let raw = RawWindowHandle::Win32(Win32WindowHandle::new(NonZeroIsize::new(hwnd.0 as isize).unwrap()));
        (hwnd, raw)
    }

    /// A mouse move at (`x`, `y`) of the page, through the browser's own input path.
    fn move_mouse_in_page(pane: &SystemPane, x: i32, y: i32) {
        use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
        use windows_core_wv::HSTRING;
        use wry::WebViewExtWindows;

        // A failed move shows as no link under the mouse; panicking here would cross into WebView2.
        let done = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
        let params = format!(r#"{{"type":"mouseMoved","x":{x},"y":{y}}}"#);
        // SAFETY: the strings and the handler live for the call; WebView2 keeps its own reference.
        unsafe {
            pane.view
                .webview()
                .CallDevToolsProtocolMethod(&HSTRING::from("Input.dispatchMouseEvent"), &HSTRING::from(params), &done)
                .expect("the mouse move is sent");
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
        let (hwnd, parent) = test_window();
        let dir = tempfile::tempdir().unwrap();
        let (links, from_page) = async_channel::unbounded::<FromPage>();
        let mut pane = SystemPane::create(parent, dir.path().join("webview"), links).expect("WebView2 can be made");
        let clicks = || std::iter::from_fn(|| from_page.try_recv().ok()).filter(|m| matches!(m, FromPage::Clicked(_)));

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
        let mut seen = Vec::new();
        pump_until("the page's own jump to another address", &pane, |_| {
            seen.extend(clicks());
            !seen.is_empty()
        });
        assert_eq!(seen[0], FromPage::Clicked("https://away.example/gone".into()));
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

    /// Jeroen, Dec 2026: hovering a link, button or picture in a mail shows where it goes.
    #[test]
    #[ignore = "needs the WebView2 runtime and a desktop session"]
    #[expect(clippy::print_stderr, reason = "steps for a crash on the Windows CI run")]
    fn the_real_web_view_says_which_link_the_mouse_is_on_and_shows_the_box() {
        crate::load_system_dlls_only();
        let (hwnd, parent) = test_window();
        let dir = tempfile::tempdir().unwrap();
        let (links, from_page) = async_channel::unbounded::<FromPage>();
        let mut pane = SystemPane::create(parent, dir.path().join("webview"), links).expect("WebView2 can be made");
        let page = Page {
            id: 1,
            html: "<!DOCTYPE html><html style=\"height:100%\"><body style=\"height:100%;margin:0\">\
                   <a href=\"https://shop.example/track?id=1\" style=\"display:block;height:100%\">Track</a></body></html>"
                .into(),
            policy: "default-src 'none'; style-src 'unsafe-inline'".into(),
            files: HashMap::new(),
        };
        pane.show(&page).unwrap();
        pane.place(0., 0., 600., 400.);
        pump_until("the page", &pane, |asked| asked.iter().any(|a| a.starts_with("/mail?v=1")));
        pump_for(Duration::from_millis(500), &pane);

        // The real mouse did not reach the page on the CI machine (no input desktop), so the
        // move is made inside the browser's own input path: the web view then reports its
        // status text as it does for the real mouse.
        move_mouse_in_page(&pane, 300, 200);
        let mut hovered = None;
        pump_until("the link under the mouse", &pane, |_| {
            while let Ok(m) = from_page.try_recv() {
                if let FromPage::Hovered(Some(url)) = m {
                    hovered = Some(url);
                }
            }
            hovered.is_some()
        });
        assert_eq!(hovered.as_deref(), Some("https://shop.example/track?id=1"));

        let tip =
            Tip { title: "shop.example".into(), text: "https://shop.example/track?id=1".into(), ..Tip::default() };
        eprintln!("hover step: the link under the mouse came");
        pane.show_tip(Some(&tip));
        eprintln!("hover step: show_tip returned");
        assert!(pane.tip.is_some(), "the window for the box was made");
        pump_for(Duration::from_millis(200), &pane);
        eprintln!("hover step: window messages after show went through");
        assert!(pane.tip.as_ref().is_some_and(LinkTipWindow::is_visible), "the box shows");
        pane.hide();
        eprintln!("hover step: hidden");
        assert!(!pane.tip.as_ref().is_some_and(LinkTipWindow::is_visible), "hiding the web view hides the box");

        drop(pane);
        eprintln!("hover step: web view dropped");
        // SAFETY: our own window, made above.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
