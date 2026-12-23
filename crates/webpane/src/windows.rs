//! WebView2, through the `wry` crate.

#![expect(unsafe_code, reason = "Win32 and WebView2 calls; each block says why it is safe")]

use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::http::{Request, Response};
use wry::{Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows};

// wry serves the custom scheme `rustle` on Windows as the web address `ORIGIN`.
use crate::windows_focus::{self, Keyboard};
use crate::windows_tip::LinkTipWindow;
use crate::{FromPage, Going, ORIGIN, PAGE_PATH, Page, ServedPage, Tip, WebPane, going_to, hovered_link};

/// See [`crate::load_system_dlls_only`].
pub(crate) fn load_system_dlls_only() {
    use ::windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories, SetDllDirectoryW,
    };
    // SAFETY: process-wide settings with no pointers kept; called before other threads load DLLs.
    unsafe {
        if let Err(e) = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) {
            tracing::warn!(error = %e, "SetDefaultDllDirectories failed");
        }
        if let Err(e) = SetDllDirectoryW(::windows::core::w!("")) {
            tracing::warn!(error = %e, "SetDllDirectoryW failed");
        }
    }
    tracing::debug!("DLLs load from System32 only");
}

/// The window the web view becomes a child of.
struct Parent(RawWindowHandle);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        // SAFETY: the handle was read from a living window and verified with `IsWindow`
        // just before. If that window closes in between, Windows refuses the child and `create` fails.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

pub struct SystemPane {
    view: WebView,
    /// Must live as long as the web view.
    _context: WebContext,
    /// What the web view's requests are answered from, stored behind an `Arc` so each
    /// request clones a pointer instead of cloning the full page and image map.
    served: Arc<Mutex<Arc<ServedPage>>>,
    /// Every request the web view made, for the test with the real web view.
    #[cfg(test)]
    asked: Arc<Mutex<Vec<String>>>,
    /// Parent Win32 window handle, kept to detect DPI changes in `place()`.
    parent_hwnd: Option<::windows::Win32::Foundation::HWND>,
    /// The box under the mouse for the link it rests on.
    tip: Option<LinkTipWindow>,
    /// Brings the keyboard back to the window after a click in the web view.
    keyboard: Option<Keyboard>,
    /// COM event registration tokens removed on `Drop`.
    status_token: Option<i64>,
    nav_token: Option<i64>,
    frame_nav_token: Option<i64>,
    new_window_token: Option<i64>,
    resource_token: Option<i64>,
    download_token: Option<i64>,
    permission_token: Option<i64>,
    key_token: Option<i64>,
    /// Set once the print dialog is asked for: its keys are its own.
    printing: std::rc::Rc<std::cell::Cell<bool>>,
    loads: u64,
    visible: bool,
    bounds: (f32, f32, f32, f32),
    dpi: u32,
    zoom: f64,
}

fn locked(page: &Mutex<Arc<ServedPage>>) -> std::sync::MutexGuard<'_, Arc<ServedPage>> {
    page.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn window_dpi(hwnd: Option<::windows::Win32::Foundation::HWND>) -> u32 {
    let Some(hwnd) = hwnd else { return 96 };
    // SAFETY: `GetDpiForWindow` returns 0 if `hwnd` is invalid and never dereferences Rust memory.
    let dpi = unsafe { ::windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
    if dpi == 0 { 96 } else { dpi }
}

impl SystemPane {
    pub fn create(
        window: RawWindowHandle,
        data_dir: PathBuf,
        links: async_channel::Sender<FromPage>,
    ) -> Result<Self, String> {
        let parent_hwnd = match window {
            RawWindowHandle::Win32(handle) => {
                let hwnd = ::windows::Win32::Foundation::HWND(handle.hwnd.get() as *mut _);
                // SAFETY: `IsWindow` safely checks whether `hwnd` still refers to a live window.
                if !unsafe { ::windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() } {
                    return Err("the window closed before the web view was ready".into());
                }
                Some(hwnd)
            }
            _ => None,
        };
        let served = Arc::new(Mutex::new(Arc::new(ServedPage::with_load_id(Page::default(), 0))));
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
            // A click in the mail still moves it: `windows_focus` brings it back.
            .with_focused(false)
            .with_incognito(true)
            .with_javascript_disabled()
            .with_devtools(false)
            .with_hotkeys_zoom(false)
            .with_clipboard(false)
            .with_autoplay(false)
            .with_back_forward_navigation_gestures(false)
            .with_general_autofill_enabled(false)
            .with_download_started_handler(|_, _| false)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_background_color((255, 255, 255, 255))
            .with_browser_accelerator_keys(false)
            .with_default_context_menus(false)
            .with_custom_protocol("rustle".into(), move |_id, request: Request<Vec<u8>>| {
                let wanted = request.uri().path_and_query().map(|p| p.as_str().to_string()).unwrap_or_default();
                let referer = request.headers().get("referer").and_then(|v| v.to_str().ok());
                #[cfg(test)]
                noted.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(wanted.clone());
                // Clone only the Arc and release the lock before answering.
                let page = Arc::clone(&locked(&for_requests));
                let a = page.answer_for(&wanted, referer);
                let mut response = Response::builder()
                    .status(200)
                    .header("Content-Type", a.mime)
                    .header("Cache-Control", "no-store")
                    .header("X-Content-Type-Options", "nosniff");
                if let Some(policy) = a.policy {
                    response = response.header("Content-Security-Policy", policy);
                }
                response.body(Cow::Owned(a.body)).unwrap_or_else(|_| {
                    Response::builder()
                        .status(500)
                        .header("Content-Type", "text/plain; charset=utf-8")
                        .header("Cache-Control", "no-store")
                        .header("X-Content-Type-Options", "nosniff")
                        .header("Content-Security-Policy", "default-src 'none'")
                        .body(Cow::Borrowed(&[][..]))
                        .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
                })
            })
            .with_url(format!("{ORIGIN}{PAGE_PATH}?v=0"))
            .build_as_child(&Parent(window))
            .map_err(|e| e.to_string())?;
        // Re-check parent liveness after `build_as_child` pumped messages.
        if let Some(hwnd) = parent_hwnd
            // SAFETY: `IsWindow` safely checks whether `hwnd` still refers to a live window.
            && !unsafe { ::windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(hwnd)).as_bool() }
        {
            return Err("the window closed while the web view was starting".into());
        }
        harden_settings(&view);
        let resource_token = block_external_requests(&view)?;
        let download_token = block_downloads(&view)?;
        let permission_token = deny_permissions(&view)?;
        let (nav_token, frame_nav_token, new_window_token) = watch_navigation(&view, clicked, opened, parent_hwnd)?;
        let printing = std::rc::Rc::new(std::cell::Cell::new(false));
        let key_token = parent_hwnd.and_then(|hwnd| windows_focus::watch_keys(&view, hwnd, printing.clone()));
        tracing::info!("web view for the original look is ready");
        let (status_token, tip) = match parent_hwnd {
            Some(hwnd) => (watch_hovered_links(&view, hovered), LinkTipWindow::create(hwnd)),
            None => (None, None),
        };
        Ok(Self {
            view,
            _context: context,
            served,
            #[cfg(test)]
            asked,
            parent_hwnd,
            tip,
            keyboard: parent_hwnd.map(Keyboard::watch),
            key_token,
            printing,
            status_token,
            nav_token: Some(nav_token),
            frame_nav_token: Some(frame_nav_token),
            new_window_token: Some(new_window_token),
            resource_token: Some(resource_token),
            download_token,
            permission_token: Some(permission_token),
            loads: 0,
            visible: false,
            bounds: (0., 0., 0., 0.),
            dpi: window_dpi(parent_hwnd),
            zoom: 1.0,
        })
    }
}

impl SystemPane {
    /// The window the web view draws in, a child of the app's window.
    fn view_hwnd(&self) -> ::windows::Win32::Foundation::HWND {
        use wry::WebViewExtWindows;
        // wry is built on another version of the `windows` crate: only the number is the same.
        ::windows::Win32::Foundation::HWND(self.view.hwnd().0 as *mut _)
    }

    /// If the keyboard is in the web view, give it back to the app's window.
    fn give_back_keyboard(&self) {
        if let Some(keyboard) = &self.keyboard {
            keyboard.take_back_from(self.view_hwnd());
        }
    }
}

impl Drop for SystemPane {
    fn drop(&mut self) {
        // While the web view's window is still there: gone with the keyboard in it, no
        // window would have it.
        self.give_back_keyboard();

        use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_4, ICoreWebView2_12};
        use windows_core_wv::Interface;
        use wry::WebViewExtWindows;

        let core = self.view.webview();
        // SAFETY: each token was obtained from a successful `add_*` call on this live WebView2.
        unsafe {
            if let Some(token) = self.key_token.take() {
                let _ = self.view.controller().remove_AcceleratorKeyPressed(token);
            }
            if let Some(token) = self.status_token.take()
                && let Ok(core12) = core.cast::<ICoreWebView2_12>()
            {
                let _ = core12.remove_StatusBarTextChanged(token);
            }
            if let Some(token) = self.nav_token.take() {
                let _ = core.remove_NavigationStarting(token);
            }
            if let Some(token) = self.frame_nav_token.take() {
                let _ = core.remove_FrameNavigationStarting(token);
            }
            if let Some(token) = self.new_window_token.take() {
                let _ = core.remove_NewWindowRequested(token);
            }
            if let Some(token) = self.resource_token.take() {
                let _ = core.remove_WebResourceRequested(token);
            }
            if let Some(token) = self.download_token.take()
                && let Ok(core4) = core.cast::<ICoreWebView2_4>()
            {
                let _ = core4.remove_DownloadStarting(token);
            }
            if let Some(token) = self.permission_token.take() {
                let _ = core.remove_PermissionRequested(token);
            }
        }
    }
}

impl WebPane for SystemPane {
    fn show(&mut self, page: &Page) -> Result<(), String> {
        {
            let mut served = locked(&self.served);
            if !served.page().differs_from(page) {
                return Ok(());
            }
            self.loads += 1;
            *served = Arc::new(ServedPage::with_load_id(page.clone(), self.loads));
        }
        self.show_tip(None);
        tracing::debug!(page = page.id, files = page.files.len(), "web view loads a page");
        self.view.load_url(&format!("{ORIGIN}{PAGE_PATH}?v={}", self.loads)).map_err(|e| e.to_string())
    }

    fn place(&mut self, x: f32, y: f32, width: f32, height: f32) {
        if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
            return;
        }
        let bounds = (x, y, width.max(0.), height.max(0.));
        let dpi = window_dpi(self.parent_hwnd);
        if bounds != self.bounds || dpi != self.dpi {
            let rect = Rect {
                position: LogicalPosition::new(f64::from(bounds.0), f64::from(bounds.1)).into(),
                size: LogicalSize::new(f64::from(bounds.2), f64::from(bounds.3)).into(),
            };
            match self.view.set_bounds(rect) {
                Ok(()) => {
                    self.bounds = bounds;
                    self.dpi = dpi;
                }
                Err(e) => tracing::warn!(error = %e, "could not place the web view"),
            }
        }
        if !self.visible {
            match self.view.set_visible(true) {
                Ok(()) => self.visible = true,
                Err(e) => tracing::warn!(error = %e, "could not show the web view"),
            }
        }
    }

    fn hide(&mut self) {
        self.show_tip(None);
        self.give_back_keyboard();
        if self.visible {
            match self.view.set_visible(false) {
                Ok(()) => self.visible = false,
                Err(e) => tracing::warn!(error = %e, "could not hide the web view"),
            }
        }
    }

    fn clear(&mut self) {
        *locked(&self.served) = Arc::new(ServedPage::with_load_id(Page::default(), 0));
        self.hide();
        let _ = self.view.load_url("about:blank");
    }

    fn set_zoom(&mut self, factor: f64) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        if (factor - self.zoom).abs() > 0.001 {
            match self.view.zoom(factor) {
                Ok(()) => self.zoom = factor,
                Err(e) => tracing::warn!(error = %e, "could not set the zoom of the web view"),
            }
        }
    }

    fn check_print_ready(&self, ready: async_channel::Sender<bool>) -> Result<(), String> {
        // A fixed host script, with only our numeric navigation ID and internal
        // origin. Never enable page scripts or interpolate mail content here.
        // Page callbacks (including animation frames) may be suspended while
        // WebView2 is occluded. Check the actual layout and force a synchronous
        // raster of each loaded image. No pixel data leaves the document.
        let script = r#"(() => {
            if (location.href !== 'PAGE_URL' || document.readyState !== 'complete') return false;
            const images = Array.from(document.images);
            for (const image of images) {
                if (image.loading === 'lazy') image.loading = 'eager';
            }
            if (!images.every(image => image.complete && image.naturalWidth > 0)) return false;
            if (document.documentElement.getBoundingClientRect().width <= 0) return false;
            if (!images.length) return true;
            const canvas = document.createElement('canvas');
            canvas.width = canvas.height = 1;
            const context = canvas.getContext('2d', {willReadFrequently: true});
            if (!context) return false;
            for (const image of images) {
                context.drawImage(image, 0, 0, 1, 1);
                context.getImageData(0, 0, 1, 1);
            }
            return true;
        })()"#
            .replace("PAGE_URL", &format!("{ORIGIN}{PAGE_PATH}?v={}", self.loads));
        self.view
            .evaluate_script_with_callback(&script, move |result| {
                let _ = ready.try_send(result == "true");
            })
            .map_err(|e| e.to_string())
    }

    fn print(&mut self) -> Result<(), String> {
        self.printing.set(true);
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

/// Turn off WebView2 features an offline mail viewer never uses (web messages, host objects,
/// built-in error pages, script dialogs, autofill, password autosave, pinch/wheel zoom,
/// swipe navigation, and external drag-and-drop).
fn harden_settings(view: &WebView) {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2Controller4, ICoreWebView2Settings4, ICoreWebView2Settings5, ICoreWebView2Settings6,
    };
    use windows_core_wv::Interface;
    use wry::WebViewExtWindows;

    let core = view.webview();
    // SAFETY: `core` and `controller` are live WebView2 COM objects owned by `view`; all setters take plain bools.
    unsafe {
        if let Ok(settings) = core.Settings() {
            let _ = settings.SetIsWebMessageEnabled(false);
            let _ = settings.SetAreHostObjectsAllowed(false);
            let _ = settings.SetIsBuiltInErrorPageEnabled(false);
            let _ = settings.SetAreDefaultScriptDialogsEnabled(false);
            let _ = settings.SetIsZoomControlEnabled(false);
            if let Ok(s4) = settings.cast::<ICoreWebView2Settings4>() {
                let _ = s4.SetIsGeneralAutofillEnabled(false);
                let _ = s4.SetIsPasswordAutosaveEnabled(false);
            }
            if let Ok(s5) = settings.cast::<ICoreWebView2Settings5>() {
                let _ = s5.SetIsPinchZoomEnabled(false);
            }
            if let Ok(s6) = settings.cast::<ICoreWebView2Settings6>() {
                let _ = s6.SetIsSwipeNavigationEnabled(false);
            }
        }
        if let Ok(ctrl4) = view.controller().cast::<ICoreWebView2Controller4>() {
            let _ = ctrl4.SetAllowExternalDrop(false);
        }
    }
}

/// Unconditionally cancel every WebView2 download and suppress the download UI so `<a download>`
/// links can never drop files into Downloads bypassing AMSI scanning and `safe_file_name`.
fn block_downloads(view: &WebView) -> Result<Option<i64>, String> {
    use webview2_com::DownloadStartingEventHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_4;
    use windows_core_wv::Interface;
    use wry::WebViewExtWindows;

    let Ok(core4) = view.webview().cast::<ICoreWebView2_4>() else {
        tracing::warn!("this WebView2 does not expose ICoreWebView2_4 for DownloadStarting");
        return Ok(None);
    };
    let handler = DownloadStartingEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            // SAFETY: `args` is a live COM event-args pointer for the duration of this callback.
            unsafe {
                let _ = args.SetCancel(true);
                let _ = args.SetHandled(true);
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `handler` is a COM object WebView2 keeps a reference to; `token` lives for the call.
    unsafe { core4.add_DownloadStarting(&handler, &mut token) }.map_err(|e| e.to_string())?;
    Ok(Some(token))
}

/// Unconditionally deny every browser permission request (camera, mic, geolocation, clipboard,
/// notifications, automatic downloads, etc.) at the WebView2 COM layer.
fn deny_permissions(view: &WebView) -> Result<i64, String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_PERMISSION_STATE_DENY;
    use webview2_com::PermissionRequestedEventHandler;
    use wry::WebViewExtWindows;

    let core = view.webview();
    let handler = PermissionRequestedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            // SAFETY: `args` is a live COM event-args pointer for the duration of this callback.
            unsafe {
                let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
            }
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `handler` is a COM object WebView2 keeps a reference to; `token` lives for the call.
    unsafe { core.add_PermissionRequested(&handler, &mut token) }.map_err(|e| e.to_string())?;
    Ok(token)
}

/// Reject every WebView2 resource request outside our in-memory custom protocol (and safe
/// inline raster `data:` URLs) with an empty 403 before WebView2 touches the network.
fn block_external_requests(view: &WebView) -> Result<i64, String> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL, ICoreWebView2_2,
        ICoreWebView2_22,
    };
    use webview2_com::WebResourceRequestedEventHandler;
    use windows_core_wv::{HSTRING, Interface, PWSTR};
    use wry::WebViewExtWindows;

    let core = view.webview();
    let env = {
        let core2 = core.cast::<ICoreWebView2_2>().map_err(|e| e.to_string())?;
        // SAFETY: `core2` is a live ICoreWebView2_2 owned by `view`.
        unsafe { core2.Environment() }.map_err(|e| e.to_string())?
    };
    let all = HSTRING::from("*");
    // SAFETY: `all` lives for the call; registers a catch-all filter on our live WebView2.
    unsafe {
        if let Ok(core22) = core.cast::<ICoreWebView2_22>() {
            core22
                .AddWebResourceRequestedFilterWithRequestSourceKinds(
                    &all,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                )
                .map_err(|e| e.to_string())?;
        } else {
            core.AddWebResourceRequestedFilter(&all, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
                .map_err(|e| e.to_string())?;
        }
    }
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        // SAFETY: `args` and its request live for the callback; `take_pwstr` frees `uri`.
        let uri = unsafe {
            let req = args.Request()?;
            let mut uri = PWSTR::null();
            req.Uri(&mut uri)?;
            webview2_com::take_pwstr(uri)
        };
        if crate::allowed_resource_uri(&uri) {
            return Ok(());
        }
        // SAFETY: creates an empty 403 response from our live environment and sets it on `args`.
        unsafe {
            let resp = env.CreateWebResourceResponse(
                None,
                403,
                &HSTRING::from("Forbidden"),
                &HSTRING::from("Content-Security-Policy: default-src 'none'"),
            )?;
            args.SetResponse(&resp)?;
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `handler` is a COM object WebView2 keeps a reference to; `token` lives for the call.
    unsafe { core.add_WebResourceRequested(&handler, &mut token) }.map_err(|e| e.to_string())?;
    Ok(token)
}

/// Cancel every navigation away from the mail page, and hand external links to the app only
/// when the user initiated them (blocking `<meta http-equiv="refresh">` auto-opens).
fn watch_navigation(
    view: &WebView,
    clicked: async_channel::Sender<FromPage>,
    opened: async_channel::Sender<FromPage>,
    parent: Option<::windows::Win32::Foundation::HWND>,
) -> Result<(i64, i64, i64), String> {
    use webview2_com::{NavigationStartingEventHandler, NewWindowRequestedEventHandler};
    use windows_core_wv::{BOOL, PWSTR};
    use wry::WebViewExtWindows;

    let core = view.webview();
    let nav_handler = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut uri = PWSTR::null();
        let mut user = BOOL(0);
        // SAFETY: `args` lives for the callback; `take_pwstr` frees `uri`.
        let url = unsafe {
            args.Uri(&mut uri)?;
            let _ = args.IsUserInitiated(&mut user);
            webview2_com::take_pwstr(uri)
        };
        let allow = if url.eq_ignore_ascii_case("about:blank") {
            !user.as_bool()
        } else {
            match going_to(&url) {
                Going::Load => true,
                Going::HandToApp(link) => {
                    if user.as_bool() {
                        // The app answers (maybe with a warning card): its keys must work.
                        parent.inspect(|&window| windows_focus::ask_back(window));
                        let _ = clicked.try_send(FromPage::Clicked(link));
                    }
                    false
                }
                Going::Stay => false,
            }
        };
        if !allow {
            // SAFETY: cancels navigation on the live event args object.
            unsafe { args.SetCancel(true)? };
        }
        Ok(())
    }));
    let frame_handler = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut uri = PWSTR::null();
        // SAFETY: `args` lives for the callback; `take_pwstr` frees `uri`.
        let url = unsafe {
            args.Uri(&mut uri)?;
            webview2_com::take_pwstr(uri)
        };
        if !url.eq_ignore_ascii_case("about:blank") {
            // SAFETY: subframes inside a mail must never navigate anywhere.
            unsafe { args.SetCancel(true)? };
        }
        Ok(())
    }));
    let new_window_handler = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else { return Ok(()) };
        let mut uri = PWSTR::null();
        let mut user = BOOL(0);
        // SAFETY: `args` lives for the callback; `take_pwstr` frees `uri`.
        let url = unsafe {
            args.Uri(&mut uri)?;
            let _ = args.IsUserInitiated(&mut user);
            args.SetHandled(true)?;
            webview2_com::take_pwstr(uri)
        };
        if user.as_bool()
            && let Going::HandToApp(link) = going_to(&url)
        {
            parent.inspect(|&window| windows_focus::ask_back(window));
            let _ = opened.try_send(FromPage::Clicked(link));
        }
        Ok(())
    }));
    let (mut nav_token, mut frame_token, mut new_window_token) = (0i64, 0i64, 0i64);
    // SAFETY: handlers are COM objects WebView2 keeps a reference to; tokens live for the calls.
    unsafe {
        core.add_NavigationStarting(&nav_handler, &mut nav_token).map_err(|e| e.to_string())?;
        core.add_FrameNavigationStarting(&frame_handler, &mut frame_token).map_err(|e| e.to_string())?;
        core.add_NewWindowRequested(&new_window_handler, &mut new_window_token).map_err(|e| e.to_string())?;
    }
    Ok((nav_token, frame_token, new_window_token))
}

/// Tell the app which link the mouse rests on. WebView2 knows it as its status text
/// (what a browser shows in its bottom corner); wry has switched that bar off, so the
/// text only comes to us. Without that event (a very old WebView2) links show no box.
fn watch_hovered_links(view: &WebView, hovered: async_channel::Sender<FromPage>) -> Option<i64> {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_12;
    use webview2_com::StatusBarTextChangedEventHandler;
    use windows_core_wv::{Interface, PWSTR};
    use wry::WebViewExtWindows;

    let Ok(core) = view.webview().cast::<ICoreWebView2_12>() else {
        tracing::info!("this WebView2 does not say which link the mouse is on");
        return None;
    };
    let mut last: Option<String> = None;
    let handler = StatusBarTextChangedEventHandler::create(Box::new(move |sender, _| {
        let Some(sender) = sender.and_then(|s| s.cast::<ICoreWebView2_12>().ok()) else { return Ok(()) };
        let mut text = PWSTR::null();
        // SAFETY: WebView2 fills `text` with memory we own; `take_pwstr` frees it.
        unsafe { sender.StatusBarText(&mut text)? };
        let link = hovered_link(&webview2_com::take_pwstr(text));
        if link != last {
            last = link.clone();
            let _ = hovered.try_send(FromPage::Hovered(link));
        }
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `handler` is a COM object WebView2 keeps a reference to; `token` lives for the call.
    if let Err(e) = unsafe { core.add_StatusBarTextChanged(&handler, &mut token) } {
        tracing::warn!(error = %e, "could not follow which link the mouse is on");
        return None;
    }
    Some(token)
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
        // The page tries to jump away by itself after a second: a non-user-initiated
        // navigation must be silently canceled without handing a fake click to the app.
        pump_for(Duration::from_millis(1600), &pane);
        let seen: Vec<_> = clicks().collect();
        assert!(seen.is_empty(), "non-user meta refresh must not fire Clicked: {seen:?}");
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

    #[test]
    #[ignore = "needs the WebView2 runtime and a desktop session"]
    fn print_readiness_waits_for_webview2_decoding_and_paint_of_the_current_page() {
        let (hwnd, parent) = test_window();
        let dir = tempfile::tempdir().unwrap();
        let (links, _) = async_channel::unbounded::<FromPage>();
        let mut pane = SystemPane::create(parent, dir.path().join("webview"), links).unwrap();
        let mut page = Page {
            id: 1,
            html: r#"<!doctype html><img src="/pic?src=ticket">"#.into(),
            policy: "default-src 'none'; img-src 'self'".into(),
            files: HashMap::new(),
        };
        page.files.insert("/pic?src=ticket".into(), ("image/gif".into(), Arc::new(crate::NOTHING.to_vec())));
        pane.place(0., 0., 600., 400.);
        pane.show(&page).unwrap();
        let (tx, rx) = async_channel::bounded(1);
        let mut last = None;
        pump_until("image decoded and painted", &pane, |asked| {
            if rx.try_recv() == Ok(true) {
                assert!(asked.iter().any(|a| a == "/pic?src=ticket"));
                return true;
            }
            if last.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(100)) {
                pane.check_print_ready(tx.clone()).unwrap();
                last = Some(Instant::now());
            }
            false
        });
        // A new document must never borrow the previous image's ready state.
        let (tx, rx) = async_channel::bounded(1);
        page.id = 2;
        page.html = r#"<!doctype html><img src="/pic?src=broken">"#.into();
        page.files.insert("/pic?src=broken".into(), ("image/gif".into(), Arc::new(b"invalid image".to_vec())));
        pane.show(&page).unwrap();
        pump_until("second image", &pane, |asked| asked.iter().any(|a| a == "/pic?src=broken"));
        pump_for(Duration::from_millis(800), &pane);
        for _ in 0..2 {
            pane.check_print_ready(tx.clone()).unwrap();
            pump_until("readiness result", &pane, |_| !rx.is_empty());
            assert!(!rx.try_recv().unwrap());
            pump_for(Duration::from_millis(100), &pane);
        }
        drop(pane);
        // SAFETY: our own window, made above.
        unsafe { DestroyWindow(hwnd).unwrap() };
    }

    /// A click in the mail gives the web view the keyboard; it must come back.
    #[test]
    #[ignore = "needs the WebView2 runtime and a desktop session"]
    fn the_keyboard_comes_back_from_the_real_web_view() {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows::Win32::UI::WindowsAndMessaging::{IsChild, SendMessageW, WM_KEYDOWN, WM_LBUTTONDOWN};

        let (hwnd, parent) = test_window();
        let dir = tempfile::tempdir().unwrap();
        let (links, _) = async_channel::unbounded::<FromPage>();
        let mut pane = SystemPane::create(parent, dir.path().join("webview"), links).expect("WebView2 can be made");
        let page = Page { id: 1, html: "<p>Hello</p>".into(), policy: "default-src 'none'".into(), ..Page::default() };
        pane.show(&page).unwrap();
        pane.place(0., 0., 600., 400.);
        pump_until("the page", &pane, |asked| asked.iter().any(|a| a.starts_with("/mail?v=1")));
        // SAFETY: `GetFocus` only reads which window has the keyboard.
        let focus = || unsafe { GetFocus() };
        // What a click in the mail does: the keyboard is in the web view's window.
        let into_the_mail = |pane: &SystemPane| {
            // SAFETY: the web view's own window, alive as long as `pane`.
            unsafe {
                let _ = SetFocus(Some(pane.view_hwnd()));
            }
            // SAFETY: only looks at window handles.
            let inside = focus() == pane.view_hwnd() || unsafe { IsChild(pane.view_hwnd(), focus()) }.as_bool();
            assert!(inside, "the test could not give the web view the keyboard");
        };

        into_the_mail(&pane);
        // SAFETY: a mouse button message to our own window, as GPUI gets it for a click outside the mail.
        unsafe {
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(LPARAM(0)));
        }
        assert_eq!(focus(), hwnd, "a click on the app");

        into_the_mail(&pane);
        windows_focus::pass_key(hwnd, WM_KEYDOWN, 0x2E, 1);
        pump_until("the keyboard after a key press", &pane, |_| focus() == hwnd);

        into_the_mail(&pane);
        pane.hide();
        assert_eq!(focus(), hwnd, "a dialog over the mail");

        pane.place(0., 0., 600., 400.);
        into_the_mail(&pane);
        drop(pane);
        assert_eq!(focus(), hwnd, "the web view is gone");
        // SAFETY: our own window, made above.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    /// Jeroen, Dec 2026: hovering a link, button or picture in a mail shows where it goes.
    #[test]
    #[ignore = "needs the WebView2 runtime and a desktop session"]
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
        pane.show_tip(Some(&tip));
        assert!(pane.tip.is_some(), "the window for the box was made");
        pump_for(Duration::from_millis(200), &pane);
        assert!(pane.tip.as_ref().is_some_and(LinkTipWindow::is_visible), "the box shows");
        pane.hide();
        assert!(!pane.tip.as_ref().is_some_and(LinkTipWindow::is_visible), "hiding the web view hides the box");

        drop(pane);
        // SAFETY: our own window, made above.
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }
}
