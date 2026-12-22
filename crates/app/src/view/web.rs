//! The "original look": a mail that was made as a web page is drawn by the system's web
//! view (WebView2 on Windows), in the lower part of the reading pane.
//!
//! The web view is a window of its own that lies on top of everything GPUI draws. So
//! it is hidden whenever something has to be drawn over the mail (a menu, a dialog),
//! and the place of the mail then shows an empty card for that moment.

use gpui::{Bounds, Context, Pixels, Window, canvas, div, px};
use rustle_domain::MessageId;
use rustle_webpane::{FromPage, HasWindowHandle, Page, RawWindowHandle, WebPane};

use super::*;
use crate::settings::MailLook;

/// Makes the web view for a window. `None` as the window: it has no handle (tests).
/// Links the user clicks in the page, and the link the mouse rests on, arrive on the channel.
pub type WebMaker =
    Rc<dyn Fn(Option<RawWindowHandle>, async_channel::Sender<FromPage>) -> Result<Box<dyn WebPane>, String>>;

/// Cached `Page` last handed to the web view so steady-state frames avoid re-encoding
/// picture addresses and cloning `HashMap`s every frame.
pub(super) struct CachedPage {
    id: MessageId,
    html: Arc<str>,
    sources: Vec<(String, Arc<Vec<u8>>)>,
    page: Page,
}

/// The web view of one window.
#[derive(Default)]
pub(super) enum Web {
    /// Not made yet: no mail has asked for it.
    #[default]
    NotStarted,
    Starting,
    Ready(Rc<RefCell<Box<dyn WebPane>>>),
    /// It could not be made on this computer; mail is shown in the clean view.
    Failed(String),
    /// The window wants to close while its web view is still being made. It waits for
    /// that, so the web view is never left without the window it sits in.
    Closing,
    /// The window is closing: the web view is gone and no new one is made.
    Closed,
}

/// How long a window that wants to close waits for a web view that is being made. Making
/// one takes a fraction of a second, a few seconds on a cold start. After this long it is
/// taken as stuck and the window closes anyway: a window (or the app) that cannot be
/// closed is worse than the "Invalid window handle" line a web view left behind can log.
pub(super) const WAIT_FOR_WEB_BEFORE_CLOSING: std::time::Duration = std::time::Duration::from_secs(10);

impl MailView {
    /// Show HTML mail in its original look, with web views made by `maker`.
    /// Without this (or when making one fails) every mail is shown in the clean view.
    pub fn use_web(&mut self, maker: WebMaker, cx: &mut Context<Self>) {
        self.web_maker = Some(maker);
        cx.notify();
    }

    /// The window is about to close: let go of its web view first. The web view is a child
    /// window of this one; closed after its parent, Windows reports "Invalid window handle".
    pub fn let_go_of_web(&mut self, cx: &mut Context<Self>) {
        if matches!(self.web, Web::Ready(_) | Web::Starting) {
            tracing::debug!("web view let go before its window closes");
        }
        self.web = Web::Closed;
        self.web_shows = None;
        self.web_page_cache = None;
        self.dark_page = None;
        cx.notify();
    }

    /// May the window close now? `false`: its web view is being made at this moment. The
    /// window then closes by itself as soon as that is done (a fraction of a second).
    pub fn ready_to_close(&mut self, cx: &mut Context<Self>) -> bool {
        if matches!(self.web, Web::Closing) {
            return false;
        }
        if matches!(self.web, Web::Starting) {
            tracing::debug!("the window waits for its web view before it closes");
            self.web = Web::Closing;
            self.web_shows = None;
            cx.notify();
            // Not for ever: a web view that does not come must not keep the window open.
            let window = self.web_window;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WAIT_FOR_WEB_BEFORE_CLOSING).await;
                let Some(window) = window else { return };
                let _ = window.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if matches!(view.web, Web::Closing) {
                            tracing::warn!("the web view did not come in time, closing without it");
                            view.web = Web::Closed;
                            view.close_after_web(window, cx);
                        }
                    });
                });
            })
            .detach();
            return false;
        }
        self.let_go_of_web(cx);
        true
    }

    pub(super) fn web_maker(&self) -> Option<WebMaker> {
        self.web_maker.clone()
    }

    /// The look for this mail: what the user picked on the mail itself, or else the setting.
    pub(super) fn look_of(&self, id: MessageId) -> MailLook {
        match self.look_choice {
            Some((of, look)) if of == id => look,
            _ => self.settings.mail_look,
        }
    }

    pub(super) fn choose_look(&mut self, id: MessageId, look: MailLook, cx: &mut Context<Self>) {
        tracing::info!(mail = id.0, ?look, "look of the mail switched");
        self.look_choice = Some((id, look));
        self.text_sel = None;
        cx.notify();
    }

    /// The mail on screen is one the web view can show: it has a page of its own and this
    /// window can make web views.
    pub(super) fn has_two_looks(&self, id: MessageId) -> bool {
        self.web_maker.is_some() && self.state.original_page().is_some_and(|(of, _)| of == id)
    }

    /// The open mail and its page, when it is to be shown in the original look.
    fn page_wanted(&self) -> Option<(MessageId, Arc<str>)> {
        if self.web_maker.is_none() || matches!(self.web, Web::Failed(_) | Web::Closing | Web::Closed) {
            return None;
        }
        let (id, html) = self.state.original_page()?;
        (self.look_of(id) == MailLook::Original).then(|| (id, html.clone()))
    }

    /// The reading pane draws this mail with the web view (and not as text).
    pub(super) fn shows_page(&self, id: MessageId) -> bool {
        self.web_shows == Some(id)
    }

    /// Something GPUI draws lies over the mail, or the mail is not what the window shows.
    pub(super) fn page_is_covered(&self, id: MessageId) -> bool {
        self.menu.is_some()
            || self.search_panel_shown()
            || self.suggestions_shown()
            || self.pdf_big.is_some()
            || self.folder_dialog.is_some()
            || self.rules_dialog.is_some()
            || self.link_warning.is_some()
            || self.state.delete_question().is_some()
            || self.close_question_open()
            || self.unsubscribe_ask.is_some()
            || self.settings_view.is_some()
            || self.password_dialog.is_some()
            || self.event_form.is_some()
            || self.web_form.is_some()
            || self.form.is_some()
            || self.compose.is_some()
            || self.show_drafts
            || self.show_outbox
            || self.show_snoozed
            || self.keys_open
            || self.notices_open
            || self.screen != Screen::Mail
            || self.state.reading().map(|m| m.id) != Some(id)
    }

    /// Once per frame, before the pictures' virus checks start: the original look
    /// also needs the page's own pictures.
    pub(super) fn sync_page_pictures(&mut self) {
        let cmds = self.state.set_page_pictures(self.page_wanted().is_some());
        self.send_all(cmds);
    }

    /// Once per frame, before drawing: start the web view when a mail first needs it,
    /// give it the page and the pictures that are downloaded, and hide it when it is
    /// not to be seen.
    pub(super) fn sync_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.page_wanted();
        if wanted.is_some() && matches!(self.web, Web::NotStarted) {
            self.start_web(window, cx);
        }
        let was_showing = self.web_shows.take().is_some();
        let wanted = wanted.map(|(id, html)| (id, self.dark_if_wanted(id, html)));
        let Web::Ready(pane) = &self.web else { return };
        let pane = pane.clone();
        let Some((id, html)) = wanted else {
            if was_showing {
                pane.borrow_mut().clear();
            }
            return;
        };
        // The page reloads when its pictures change: while checks run it keeps
        // the pictures it had, and gets the new ones together when all are done
        // (one reload per batch of downloaded pictures, not one per picture).
        let names = self.state.page_picture_names();
        if !names.iter().any(|src| self.picture_waiting(src)) {
            self.web_pictures = names.iter().filter(|src| self.picture_allowed(src)).cloned().collect();
        }
        let sources: Vec<(String, Arc<Vec<u8>>)> = self
            .web_pictures
            .iter()
            .filter(|src| self.picture_allowed(src))
            .filter_map(|src| {
                let pic = self.state.pictures.get(src)?;
                Some((src.clone(), pic.data.clone()))
            })
            .collect();
        let reuse = self.web_page_cache.as_ref().is_some_and(|c| {
            c.id == id
                && Arc::ptr_eq(&c.html, &html)
                && c.sources.len() == sources.len()
                && c.sources.iter().zip(&sources).all(|((a, ab), (b, bb))| a == b && Arc::ptr_eq(ab, bb))
        });
        if !reuse {
            // Only sniffed safe raster images reach the web view; SVGs and image bombs are excluded.
            let files = sources
                .iter()
                .filter_map(|(src, data)| {
                    let mime = rustle_engine::images::drawable(data)?;
                    Some((rustle_protocol::original::picture_address(src), (mime.to_string(), data.clone())))
                })
                .collect();
            let page = Page {
                id: id.0 as u64,
                html: html.clone(),
                policy: rustle_protocol::original::CONTENT_SECURITY_POLICY.to_string(),
                files,
            };
            self.web_page_cache = Some(CachedPage { id, html, sources, page });
        }
        let page = &self.web_page_cache.as_ref().expect("cached page just populated").page;
        let covered = self.page_is_covered(id);
        let shown = {
            let mut pane = pane.borrow_mut();
            pane.set_zoom(f64::from(self.text_scale() * self.zoom.factor()));
            let shown = pane.show(page);
            if shown.is_err() || covered {
                pane.hide();
            }
            shown
        };
        match shown {
            Ok(()) => self.web_shows = Some(id),
            Err(error) => {
                tracing::warn!(%error, "the web view could not show the mail, back to the clean view");
                self.web = Web::Failed(error);
            }
        }
    }

    /// The "Dark mail" setting with dark colours on screen: the page in dark colours,
    /// made once per mail and kept while the same page is shown.
    fn dark_if_wanted(&mut self, id: MessageId, html: Arc<str>) -> Arc<str> {
        if !self.settings.dark_mail || crate::theme::is_light() {
            return html;
        }
        if let Some((for_id, from, dark)) = &self.dark_page
            && *for_id == id
            && Arc::ptr_eq(from, &html)
        {
            return dark.clone();
        }
        let dark: Arc<str> = rustle_protocol::original::darkened(&html).into();
        self.dark_page = Some((id, html, dark.clone()));
        dark
    }

    fn start_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(maker) = self.web_maker.clone() else { return };
        let parent = HasWindowHandle::window_handle(window).ok().map(|handle| handle.as_raw());
        self.web = Web::Starting;
        self.web_window = Some(Window::window_handle(window));
        if self._activation_sub.is_none() {
            self._activation_sub = Some(cx.observe_window_activation(window, |view, window, _| {
                if !window.is_window_active() {
                    view.page_link_hovered(None);
                }
            }));
        }
        let (links, from_page) = async_channel::unbounded::<FromPage>();
        cx.spawn_in(window, async move |this, cx| {
            // Making the web view lets window messages through while it waits. That must
            // not happen in the middle of a GPUI update, so first step out of this one.
            cx.background_executor().spawn(async {}).await;
            // Closed in that short moment: make nothing for a window on its way out.
            let go_on = this.update_in(cx, |view, window, cx| match view.web {
                Web::Starting => true,
                Web::Closing => {
                    view.web = Web::Closed;
                    view.close_after_web(window, cx);
                    false
                }
                _ => false,
            });
            if !go_on.unwrap_or(false) {
                return;
            }
            let started = std::time::Instant::now();
            let made = maker(parent, links);
            let ms = started.elapsed().as_millis() as u64;
            let alive = this.update_in(cx, |view, window, cx| {
                match view.web {
                    Web::Starting => {}
                    // The window was told to close while the web view was being made. It
                    // waited: the web view goes first, then the window.
                    Web::Closing => {
                        tracing::debug!("the web view came while its window wanted to close");
                        drop(made);
                        view.web = Web::Closed;
                        view.close_after_web(window, cx);
                        return;
                    }
                    // The whole app is stopping.
                    _ => {
                        drop(made);
                        return;
                    }
                }
                view.web = match made {
                    Ok(pane) => {
                        tracing::info!(ms, "web view for the original look is ready");
                        Web::Ready(Rc::new(RefCell::new(pane)))
                    }
                    Err(error) => {
                        tracing::warn!(%error, "no web view here, mail is shown in the clean view");
                        Web::Failed(error)
                    }
                };
                cx.notify();
            });
            if alive.is_err() {
                return;
            }
            // The web view follows no link itself. A click arrives here, and so does the
            // link the mouse rests on.
            while let Ok(said) = from_page.recv().await {
                let alive = this.update(cx, |view, cx| match said {
                    FromPage::Clicked(url) => view.page_link_clicked(&url, cx),
                    FromPage::Hovered(url) => view.page_link_hovered(url.as_deref()),
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn page_link_clicked(&mut self, url: &str, cx: &mut Context<Self>) {
        match rustle_protocol::original::link_to_open(url) {
            Some(url) => self.open_link(url, cx),
            None => tracing::info!("a link in the mail that is no web or mail address was not opened"),
        }
    }

    /// Under the header of a mail that has two looks: the switch between them, or why
    /// there is only one here.
    pub(super) fn render_look_switch(&self, id: MessageId, cx: &mut Context<Self>) -> Option<gpui::Div> {
        if !self.has_two_looks(id) {
            return None;
        }
        if let Web::Failed(error) = &self.web {
            return Some(
                div().debug_selector(|| "look-failed".into()).mb_3().text_xs().text_color(Theme::muted()).child(
                    format!("The original look does not work on this computer ({error}). This is the clean view."),
                ),
            );
        }
        let look = self.look_of(id);
        let side = |name: &'static str, text: &'static str, this_look: MailLook| {
            let chosen = look == this_look;
            div()
                .id(name)
                .debug_selector(move || name.to_string())
                .flex()
                .items_center()
                .h(scaled(24.))
                .px_3()
                .text_xs()
                .cursor_pointer()
                .when(chosen, |d| d.bg(Theme::selected()).text_color(Theme::bright()))
                .when(!chosen, |d| d.text_color(Theme::muted()).hover(|s| s.bg(Theme::hover())))
                .child(text)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_look(id, this_look, cx)))
        };
        Some(
            div().flex().flex_none().mb_3().child(
                div()
                    .debug_selector(|| "look-switch".into())
                    .flex()
                    .flex_none()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(Theme::border())
                    .overflow_hidden()
                    .child(side("look-original", "Original", MailLook::Original))
                    .child(side("look-clean", "Clean", MailLook::Clean)),
            ),
        )
    }

    /// Where the web view sits: a light card under the header. Painting it puts the web
    /// view exactly there. While something covers the mail the card is empty.
    pub(super) fn render_page_slot(&self, id: MessageId) -> gpui::Div {
        let pane = match &self.web {
            Web::Ready(pane) if !self.page_is_covered(id) => Some(pane.clone()),
            _ => None,
        };
        // The web view is a window of its own that GPUI cannot draw over: reserve a
        // shrinkable spacer below `#page-slot` when the update card overlaps the pane,
        // while guaranteeing `#page-slot` keeps at least 80px in short windows.
        let card_room = self.corner_card_room();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h(px(80.))
            .px(px(16.))
            .pb(scaled(16.))
            .child(
                div().debug_selector(|| "page-slot".into()).flex().flex_1().min_h(px(80.)).bg(gpui::white()).child(
                    canvas(
                        |_, _, _| (),
                        move |bounds: Bounds<Pixels>, _, _, _| {
                            if let Some(pane) = pane {
                                pane.borrow_mut().place(
                                    f32::from(bounds.origin.x),
                                    f32::from(bounds.origin.y),
                                    f32::from(bounds.size.width),
                                    f32::from(bounds.size.height),
                                );
                            }
                        },
                    )
                    .size_full(),
                ),
            )
            .when(card_room > 0., |d| d.child(div().h(px(card_room)).min_h(px(0.)).flex_shrink(1.)))
    }
}
