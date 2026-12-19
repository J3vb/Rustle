//! The text of the open mail: lines that know where they are, marking text with the mouse, pictures and links.

use super::*;

mod mailto;

/// Where the text lines of the open message are on screen: (line number, layout).
pub(super) type BodyLayouts = Rc<RefCell<Vec<(usize, gpui::TextLayout)>>>;

/// A line of message text that reports where it was drawn, so the mouse can mark text in it.
pub(super) struct TrackedText {
    pub(super) inner: gpui::InteractiveText,
    pub(super) line: usize,
    pub(super) layout: gpui::TextLayout,
    pub(super) seen: BodyLayouts,
}

impl gpui::Element for TrackedText {
    type RequestLayoutState = ();
    type PrepaintState = gpui::Hitbox;

    fn id(&self) -> Option<gpui::ElementId> {
        self.inner.id()
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> gpui::Hitbox {
        let hitbox = self.inner.prepaint(id, inspector_id, bounds, state, window, cx);
        // Only now does the layout know its place; before this, asking it would panic.
        self.seen.borrow_mut().push((self.line, self.layout.clone()));
        hitbox
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut gpui::Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(id, inspector_id, bounds, state, hitbox, window, cx)
    }
}

impl MailView {
    /// The place in the message text closest to a point in the window.
    pub(super) fn body_pos_at(&self, point: Point<Pixels>) -> Option<TextPos> {
        let layouts = self.body_layouts.borrow();
        let mut last = None;
        for (line, layout) in layouts.iter() {
            let bounds = layout.bounds();
            if point.y < bounds.top() {
                return Some(TextPos { line: *line, offset: 0 });
            }
            if point.y < bounds.bottom() {
                let Some(row) = layout.line_layouts().into_iter().next() else { continue };
                let inside = gpui::point(point.x - bounds.left(), point.y - bounds.top());
                let offset = match row.closest_index_for_position(inside, layout.line_height()) {
                    Ok(ix) | Err(ix) => ix,
                };
                return Some(TextPos { line: *line, offset });
            }
            last = Some(TextPos { line: *line, offset: layout.len() });
        }
        last
    }

    pub(super) fn body_mouse_down(&mut self, id: MessageId, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let Some(pos) = self.body_pos_at(event.position) else { return };
        let line_text = match &self.state.body {
            BodyView::Ready(b, body) if *b == id => body.lines.get(pos.line).map(|l| l.text()).unwrap_or_default(),
            _ => return,
        };
        let earlier = self.text_sel.filter(|(m, _)| *m == id).map(|(_, s)| s);
        let sel = match (event.click_count, earlier) {
            (_, Some(s)) if event.modifiers.shift => TextSelection { anchor: s.anchor, head: pos },
            (2, _) => {
                let word = selection::word_at(&line_text, pos.offset);
                TextSelection {
                    anchor: TextPos { line: pos.line, offset: word.start },
                    head: TextPos { line: pos.line, offset: word.end },
                }
            }
            (n, _) if n >= 3 => TextSelection {
                anchor: TextPos { line: pos.line, offset: 0 },
                head: TextPos { line: pos.line, offset: line_text.len() },
            },
            _ => TextSelection::at(pos),
        };
        self.text_sel = Some((id, sel));
        self.text_dragging = event.click_count == 1;
        cx.notify();
    }

    pub(super) fn body_mouse_move(&mut self, id: MessageId, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.text_dragging {
            return;
        }
        if !event.dragging() {
            self.text_dragging = false;
            return;
        }
        let Some(pos) = self.body_pos_at(event.position) else { return };
        if let Some((m, sel)) = &mut self.text_sel
            && *m == id
            && sel.head != pos
        {
            sel.head = pos;
            cx.notify();
        }
    }

    pub(super) fn render_body(&self, id: MessageId, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.invite_confirm.seen(id);
        let muted = |text: String| div().text_sm().text_color(Theme::muted()).child(text);
        match &self.state.body {
            BodyView::Ready(b, body) if *b == id => self.render_body_text(id, body, cx).into_any_element(),
            BodyView::Failed(b, err) if *b == id => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().text_color(Theme::error()).child(format!("Could not load this message: {err}")))
                .child(
                    hint_button("retry-body", "Try again", "")
                        .debug_selector(|| "retry-body".into())
                        .on_click(cx.listener(|this, _, _, cx| this.retry_body(cx))),
                )
                .into_any_element(),
            _ => muted("Loading…".into()).debug_selector(|| "body-loading".into()).into_any_element(),
        }
    }

    #[expect(clippy::too_many_lines, reason = "one GPUI builder; split when it next grows")]
    pub(super) fn render_body_text(
        &self,
        id: MessageId,
        body: &MessageBody,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let z = self.zoom.factor();
        let mut col = div()
            .flex()
            .flex_col()
            .max_w(scaled(760. * z))
            .text_size(zoom::mail_text(z))
            .text_color(Theme::text())
            .debug_selector(|| "body".into())
            .on_scroll(cx.listener(Self::zoom_by_wheel))
            .children(self.render_scam_banner(id, body, cx))
            .children(self.render_invite(id, body, cx));
        if !body.attachments.is_empty() {
            let mut chips = div().flex().flex_wrap().gap_2().pb_3();
            for att in &body.attachments {
                let a = att.clone();
                let save_as = att.clone();
                let ix = att.index;
                let flagged = self.flagged_by(id, ix).is_some();
                chips = chips.child(
                    div()
                        .id(("attachment", att.index))
                        .debug_selector({
                            let ix = att.index;
                            move || format!("attachment-{ix}")
                        })
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(scaled(26.))
                        .px_2()
                        .rounded(px(3.))
                        .border_1()
                        .border_color(if flagged { Theme::error() } else { Theme::border() })
                        .bg(Theme::sidebar())
                        .cursor_pointer()
                        .hover(|s| s.bg(Theme::hover()))
                        .text_xs()
                        .child(div().text_color(Theme::bright()).child(crate::attachments::display_name(&att.filename)))
                        .child(
                            div()
                                .font_family(Theme::mono_family())
                                .text_color(Theme::muted())
                                .child(human_size(att.size)),
                        )
                        .child(
                            div()
                                .id(("attachment-save", ix))
                                .debug_selector(move || format!("attachment-save-{ix}"))
                                .pl_2()
                                .border_l_1()
                                .border_color(Theme::border())
                                .text_color(Theme::muted())
                                .hover(|s| s.text_color(Theme::bright()))
                                .child("Save as…")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.save_attachment_as(id, save_as.clone(), cx);
                                })),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(id, a.clone(), cx))),
                );
            }
            col = col.child(chips);
            for att in body.attachments.iter().filter(|a| is_pdf(a)) {
                if let Some(preview) = self.render_pdf_preview(id, att, cx) {
                    col = col.child(preview);
                }
            }
            for att in body.attachments.iter().filter(|a| office::is_office(a)) {
                if let Some(preview) = self.render_office_preview(id, att, cx) {
                    col = col.child(preview);
                }
            }
            for att in &body.attachments {
                let Some((img, (w, h))) = self.pictures.get(&crate::state::attachment_key(att.index)) else { continue };
                // Fit inside 680 x 360 without stretching.
                let scale = (680. / w.max(1.)).min(360. / h.max(1.)).min(1.);
                let (w, h) = (w * scale, h * scale);
                let a = att.clone();
                let ix = att.index;
                col = col.child(
                    div().flex().flex_none().pb_3().child(
                        div()
                            .id(("attachment-preview", ix))
                            .debug_selector(move || format!("attachment-preview-{ix}"))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.open_attachment(id, a.clone(), cx)))
                            .child(
                                gpui::img(img.clone())
                                    .object_fit(gpui::ObjectFit::Contain)
                                    .rounded(px(3.))
                                    .when(w > 0. && h > 0., |i| i.w(px(w)).h(px(h))),
                            ),
                    ),
                );
            }
        }
        if self.state.pictures_blocked {
            let sender = self.state.blocked_pictures_sender();
            let junk = self.state.messages.iter().find(|m| m.id == id).is_some_and(|m| self.state.in_junk(m));
            col = col.child(
                div()
                    .debug_selector(|| "pictures-bar".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .mb_3()
                    .text_xs()
                    .text_color(Theme::muted())
                    .child(if junk {
                        "Pictures from the web are not loaded for mail in Junk."
                    } else {
                        "Pictures from the web are not loaded yet."
                    })
                    .child(
                        hint_button("show-pictures", "Show pictures", "")
                            .debug_selector(|| "show-pictures".into())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let cmds = this.state.show_blocked_pictures();
                                this.send_all(cmds);
                                cx.notify();
                            })),
                    )
                    .when_some(sender, |bar, email| {
                        bar.child(
                            div()
                                .id("always-show-pictures")
                                .debug_selector(|| "always-show-pictures".into())
                                .flex()
                                .items_center()
                                .h(scaled(24.))
                                .px_2()
                                .rounded(px(3.))
                                .text_color(Theme::text())
                                .cursor_pointer()
                                .hover(|s| s.bg(Theme::hover()))
                                .child(format!("Always show from {email}"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let cmds = this.state.always_show_pictures_from_sender();
                                    this.send_all(cmds);
                                    cx.notify();
                                })),
                        )
                    }),
            );
        }
        col = col.children(self.render_unsubscribe_bar(id, body, cx));
        col = col.children(self.render_look_switch(id, cx));
        if self.shows_page(id) {
            // The web view draws the mail itself, under this.
            return col;
        }
        if body.lines.is_empty() {
            return col.child(div().text_color(Theme::muted()).child("(this message has no text)"));
        }
        let sel = self.text_sel.filter(|(m, _)| *m == id).map(|(_, s)| s);
        let text = div()
            .id("body-text")
            .debug_selector(|| "body-text".into())
            .flex()
            .flex_col()
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e, _, cx| this.body_mouse_down(id, e, cx)))
            .on_mouse_move(cx.listener(move |this, e, _, cx| this.body_mouse_move(id, e, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.text_dragging = false))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.text_dragging = false));
        // A long message draws only the lines near the screen; the rest is empty
        // space of the height those lines had when they were last drawn.
        let count = body.lines.len();
        let pieces: Vec<Piece> = if self.draw_all_lines {
            (0..count).map(Piece::Line).collect()
        } else {
            let viewport = self.reading_scroll.bounds();
            // A scroll past the end is cut back to the end before this frame is painted.
            let furthest = f32::from(self.reading_scroll.max_offset().y).max(0.);
            let scrolled = (-f32::from(self.reading_scroll.offset().y)).clamp(0., furthest);
            let screen = f32::from(viewport.size.height);
            let margin = screen.max(600.);
            let visible = scrolled - margin..scrolled + screen + margin;
            self.line_window.borrow().plan(id, count, visible, |ix| body.lines[ix].image.is_some())
        };
        let mut lines = div().flex().flex_col();
        for piece in &pieces {
            lines = match piece {
                Piece::Line(ix) => lines.child(self.render_body_line(*ix, &body.lines[*ix], sel, cx)),
                Piece::Gap { height, .. } => lines.child(div().flex_none().h(px(*height))),
            };
        }
        let measured = self.line_window.clone();
        let scroll = self.reading_scroll.clone();
        let lines = lines.on_children_prepainted(move |children, window, _| {
            let viewport = scroll.bounds();
            // From window coordinates to "pixels below the top of everything that scrolls".
            let shift = f32::from(viewport.top()) + f32::from(scroll.offset().y);
            let drawn: Vec<(f32, f32)> =
                children.iter().map(|b| (f32::from(b.top()) - shift, f32::from(b.size.height))).collect();
            let width = children.first().map(|b| f32::from(b.size.width)).unwrap_or(0.);
            let top = -f32::from(scroll.offset().y);
            let on_screen = top..top + f32::from(viewport.size.height);
            if measured.borrow_mut().record(id, count, &pieces, &drawn, width, on_screen) {
                window.request_animation_frame();
            }
        });
        col.child(text.child(lines))
    }

    /// Turn stored picture bytes into drawable images, once per picture, after
    /// their virus check. The bytes decide the type; SVG and pictures too big to
    /// decode are never drawn (and cached as undrawable so frames do not re-sniff them).
    pub(super) fn sync_pictures(&mut self, cx: &mut Context<Self>) {
        self.sync_picture_checks(cx);
        let allowed: std::collections::HashSet<String> =
            self.state.pictures.keys().filter(|src| self.picture_allowed(src)).cloned().collect();
        self.pictures.retain(|src, _| allowed.contains(src));
        self.undrawable_pictures
            .retain(|src, bytes| self.state.pictures.get(src).is_some_and(|pic| Arc::ptr_eq(&pic.data, bytes)));
        for (src, pic) in &self.state.pictures {
            if self.pictures.contains_key(src)
                || !allowed.contains(src)
                || self.undrawable_pictures.get(src).is_some_and(|b| Arc::ptr_eq(b, &pic.data))
            {
                continue;
            }
            let Some(format) = rustle_engine::images::drawable(&pic.data).and_then(image_format) else {
                self.undrawable_pictures.insert(src.clone(), pic.data.clone());
                continue;
            };
            let size = imagesize::blob_size(&pic.data).map(|s| (s.width as f32, s.height as f32)).unwrap_or((0., 0.));
            self.pictures.insert(src.clone(), (Arc::new(gpui::Image::from_bytes(format, pic.data.to_vec())), size));
        }
    }

    pub(super) fn render_body_line(
        &self,
        ix: usize,
        line: &BodyLine,
        sel: Option<TextSelection>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let content: gpui::AnyElement = if let Some(image) = &line.image {
            self.render_picture(ix, image, cx)
        } else if line.is_blank() {
            div().h(zoom::blank_line(self.zoom.factor())).into_any_element()
        } else {
            let marked = sel.and_then(|s| s.in_line(ix, line.spans.iter().map(|s| s.text.len()).sum()));
            let mut text = String::new();
            let mut highlights = Vec::new();
            let mut links = Vec::new();
            let mut targets = Vec::new();
            for span in &line.spans {
                let start = text.len();
                text.push_str(&span.text);
                let range = start..text.len();
                let mut style = gpui::HighlightStyle::default();
                if span.bold {
                    style.font_weight = Some(FontWeight::BOLD);
                }
                if span.italic {
                    style.font_style = Some(gpui::FontStyle::Italic);
                }
                if let Some(url) = &span.link {
                    style.color = Some(Theme::link());
                    style.underline = Some(gpui::UnderlineStyle { thickness: px(1.), color: None, wavy: false });
                    links.push(range.clone());
                    targets.push(url.clone());
                }
                for (part, is_marked) in selection::split_by(range, marked.as_ref()) {
                    let mut style = style;
                    if is_marked {
                        style.background_color = Some(Theme::text_marked());
                    }
                    if style != gpui::HighlightStyle::default() {
                        highlights.push((part, style));
                    }
                }
            }
            let styled = gpui::StyledText::new(text).with_highlights(highlights);
            let layout = styled.layout().clone();
            let view = cx.entity().downgrade();
            let for_tip = view.clone();
            let tip_ranges: Vec<(std::ops::Range<usize>, String)> =
                links.iter().cloned().zip(targets.iter().cloned()).collect();
            let interactive = gpui::InteractiveText::new(("body-line", ix), styled)
                .on_click(links, move |i, _, cx| {
                    if let Some(url) = targets.get(i) {
                        let url = url.clone();
                        let _ = view.update(cx, |this, cx| this.open_link(&url, cx));
                    }
                })
                .tooltip(move |at, _, cx| {
                    let (_, url) = tip_ranges.iter().find(|(range, _)| range.contains(&at))?;
                    super::link_hover::link_tip_view(&for_tip, url, cx)
                });
            let tracked = TrackedText { inner: interactive, line: ix, layout, seen: self.body_layouts.clone() };
            let z = self.zoom.factor();
            let line_px = self.settings.line_spacing.line_px() * z;
            let row = div().min_h(scaled(line_px)).line_height(scaled(line_px)).child(tracked);
            if line.heading {
                // Padding, not a margin: line heights must add up (see `body_window`).
                row.text_size(gpui::rems(z))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(Theme::bright())
                    .pt_1()
                    .into_any_element()
            } else {
                row.into_any_element()
            }
        };
        let mut el = content;
        for _ in 0..line.quote.min(6) {
            el = div()
                .border_l_2()
                .border_color(Theme::quote_bar())
                .pl_3()
                .text_color(Theme::muted())
                .child(el)
                .into_any_element();
        }
        el
    }

    pub(super) fn render_picture(
        &self,
        ix: usize,
        image: &rustle_domain::BodyImage,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let Some((img, (w, h))) = self.pictures.get(&image.src) else {
            // Not loaded (yet, or not at all): show its description if it has one.
            return if image.alt.is_empty() {
                div().into_any_element()
            } else {
                div().text_xs().text_color(Theme::muted()).child(format!("[{}]", image.alt)).into_any_element()
            };
        };
        let max_w = 680.;
        let (w, h) = if *w > max_w { (max_w, h * max_w / w) } else { (*w, *h) };
        let el = gpui::img(img.clone())
            .max_w_full()
            .object_fit(gpui::ObjectFit::Contain)
            .when(w > 0. && h > 0., |i| i.w(px(w)).h(px(h)));
        let mut wrap = div().id(("picture-box", ix)).py_1().debug_selector(move || format!("picture-{ix}")).child(el);
        if let Some(link) = &image.link {
            let view = cx.entity().downgrade();
            let for_tip = link.clone();
            let link = link.clone();
            wrap = wrap
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.open_link(&link, cx)))
                .tooltip(move |_, cx| super::link_hover::picture_tip_view(&view, &for_tip, cx));
        }
        wrap.into_any_element()
    }

    /// Web links open in the browser; mail links start a new message here.
    pub(crate) fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        let lower = url.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("mailto:").map(|_| &url[7..]) {
            let Some(seed) = mailto::prefill(rest) else {
                self.state.status = Status::Error("This email link contains an invalid address or header.".into());
                cx.notify();
                return;
            };
            tracing::info!("mail link opened in compose");
            self.start_seeded(ComposeKind::New, Some(seed), cx);
        } else if (lower.starts_with("https://") || lower.starts_with("http://"))
            && let Some(open) = self.checked_link(url, cx)
        {
            self.open_web_link(&open, cx);
        }
    }
}
