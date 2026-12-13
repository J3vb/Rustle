//! A multi-line text editor with soft wrapping, for writing mail.
//!
//! Same editing model as [`crate::input::TextInput`] (also adapted from GPUI's
//! `examples/input.rs`, Apache-2.0), plus newlines, up/down and wrapping.

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    App, AvailableSpace, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, SharedString, Size, Style, TextRun,
    UTF16Selection, Window, WrappedLine, actions, div, fill, point, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::input::{
    Backspace, Changed, Copy, Cut, Delete, End, Home, Left, Paste, Right, SelectAll, SelectLeft, SelectRight,
};
use crate::theme::{Theme, scaled};

actions!(text_area, [Up, Down, SelectUp, SelectDown, Newline]);

/// Line height in pixels at Normal text size and Normal line spacing.
const LINE_HEIGHT: f32 = 20.;
const FONT_SIZE: f32 = 13.;

pub fn key_bindings() -> Vec<KeyBinding> {
    let ctx = Some("TextArea");
    vec![
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("enter", Newline, ctx),
        KeyBinding::new("ctrl-a", SelectAll, ctx),
        KeyBinding::new("ctrl-v", Paste, ctx),
        KeyBinding::new("ctrl-c", Copy, ctx),
        KeyBinding::new("ctrl-x", Cut, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
    ]
}

/// Byte ranges of each hard line (split on `\n`), newline excluded.
pub fn line_ranges(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if c == '\n' {
            out.push(start..i);
            start = i + 1;
        }
    }
    out.push(start..text.len());
    out
}

pub struct TextArea {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    /// Wrapped lines from the last paint, with the top y of each.
    last_lines: Vec<(WrappedLine, Pixels)>,
    last_bounds: Option<Bounds<Pixels>>,
    /// Column to keep when moving up and down.
    goal_x: Option<Pixels>,
    is_selecting: bool,
    /// Line height at Normal text size (the Settings screen can widen it).
    line_px: f32,
    /// Line height in real pixels at the last paint.
    last_lh: Pixels,
}

/// (font size, line height) in real pixels: both grow with the window's text size.
fn metrics(line_px: f32, window: &Window) -> (Pixels, Pixels) {
    let k = window.rem_size() / px(16.);
    (px(FONT_SIZE) * k, px(line_px) * k)
}

impl EventEmitter<Changed> for TextArea {}

impl TextArea {
    pub fn new(placeholder: impl Into<SharedString>, tab_index: isize, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(tab_index).tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_lines: Vec::new(),
            last_bounds: None,
            goal_x: None,
            is_selecting: false,
            line_px: LINE_HEIGHT,
            last_lh: px(LINE_HEIGHT),
        }
    }

    #[cfg(test)]
    pub fn line_px(&self) -> f32 {
        self.line_px
    }

    /// Room between lines, as the line height in pixels at Normal text size.
    pub fn set_line_px(&mut self, line_px: f32, cx: &mut Context<Self>) {
        if self.line_px != line_px {
            self.line_px = line_px;
            cx.notify();
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// Replace the text and put the cursor at `cursor` (a byte offset).
    pub fn set_text(&mut self, text: impl Into<SharedString>, cursor: usize, cx: &mut Context<Self>) {
        self.content = text.into();
        let c = cursor.min(self.content.len());
        self.selected_range = c..c;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.emit(Changed);
        cx.notify();
    }

    pub fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected_range.is_empty() {
            self.previous_boundary(self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected_range.is_empty() {
            self.next_boundary(self.selected_range.end)
        } else {
            self.selected_range.end
        };
        self.move_to(to, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(-1);
        let goal = self.goal_x;
        self.move_to(to, window, cx);
        self.goal_x = goal;
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(1);
        let goal = self.goal_x;
        self.move_to(to, window, cx);
        self.goal_x = goal;
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(-1);
        self.select_to(to, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.vertical(1);
        self.select_to(to, window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    /// Start of the current hard line.
    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.cursor_offset();
        let start = self.content[..c].rfind('\n').map(|i| i + 1).unwrap_or(0);
        self.move_to(start, window, cx);
    }

    /// End of the current hard line.
    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let c = self.cursor_offset();
        let end = self.content[c..].find('\n').map(|i| c + i).unwrap_or(self.content.len());
        self.move_to(end, window, cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if self.cursor_offset() == prev {
                return;
            }
            self.select_to(prev, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if self.cursor_offset() == next {
                return;
            }
            self.select_to(next, window, cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\r\n", "\n"), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string()));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        let ix = self.index_for_position(event.position);
        if event.modifiers.shift { self.select_to(ix, window, cx) } else { self.move_to(ix, window, cx) }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            let ix = self.index_for_position(event.position);
            self.select_to(ix, window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        self.goal_x = None;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    /// Where a byte offset is drawn, relative to the editor's top-left.
    fn position_for(&self, offset: usize) -> Option<Point<Pixels>> {
        let lh = self.last_lh;
        let ranges = line_ranges(&self.content);
        for (range, (line, top)) in ranges.iter().zip(&self.last_lines) {
            if offset >= range.start && offset <= range.end {
                let p = line.position_for_index(offset - range.start, lh).unwrap_or(point(px(0.), px(0.)));
                return Some(point(p.x, *top + p.y));
            }
        }
        None
    }

    /// The byte offset nearest to a point relative to the editor's top-left.
    fn offset_for(&self, p: Point<Pixels>) -> usize {
        let lh = self.last_lh;
        let ranges = line_ranges(&self.content);
        if self.last_lines.len() != ranges.len() || p.y < px(0.) {
            return 0;
        }
        for (range, (line, top)) in ranges.iter().zip(&self.last_lines) {
            let h = line.size(lh).height.max(lh);
            if p.y < *top + h {
                let local = point(p.x.max(px(0.)), p.y - *top);
                let ix = match line.closest_index_for_position(local, lh) {
                    Ok(i) | Err(i) => i,
                };
                return range.start + ix.min(range.end - range.start);
            }
        }
        self.content.len()
    }

    fn index_for_position(&self, position: Point<Pixels>) -> usize {
        match self.last_bounds {
            Some(b) => self.offset_for(point(position.x - b.left(), position.y - b.top())),
            None => self.content.len(),
        }
    }

    /// The offset one visual row up (-1) or down (+1), keeping the column.
    fn vertical(&mut self, dir: i32) -> usize {
        let c = self.cursor_offset();
        let Some(pos) = self.position_for(c) else { return c };
        let x = *self.goal_x.get_or_insert(pos.x);
        let y = pos.y + self.last_lh * dir as f32 + self.last_lh / 2.;
        if y < px(0.) {
            return 0;
        }
        self.offset_for(point(x, y))
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16 = 0;
        let mut utf8 = 0;
        for ch in self.content.chars() {
            if utf8 >= offset {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    fn range_to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(r.start)..self.offset_to_utf16(r.end)
    }

    fn range_from_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(r.start)..self.offset_from_utf16(r.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).rev().find_map(|(i, _)| (i < offset).then_some(i)).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content.grapheme_indices(true).find_map(|(i, _)| (i > offset).then_some(i)).unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextArea {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected_range), reversed: self.selection_reversed })
    }

    fn set_selected_text_range(&mut self, range_utf16: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.goal_x = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content = (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.marked_range = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let start16 = self.offset_to_utf16(range.start);
        let len16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|s| self.range_from_utf16(&(start16 + s.start.min(len16)..start16 + s.end.min(len16))))
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start = self.position_for(range.start)?;
        let end = self.position_for(range.end)?;
        Some(Bounds::from_corners(
            point(bounds.left() + start.x, bounds.top() + start.y),
            point(bounds.left() + end.x.max(start.x), bounds.top() + end.y + self.last_lh),
        ))
    }

    fn character_index_for_point(&mut self, p: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        let b = self.last_bounds?;
        Some(self.offset_to_utf16(self.offset_for(point(p.x - b.left(), p.y - b.top()))))
    }
}

struct AreaElement {
    input: Entity<TextArea>,
}

struct AreaPrepaint {
    lines: Vec<(WrappedLine, Pixels)>,
    line_height: Pixels,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

fn shape(
    text: &SharedString,
    width: Pixels,
    color: gpui::Hsla,
    font_size: Pixels,
    window: &mut Window,
) -> Vec<WrappedLine> {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_text(text.clone(), font_size, &[run], Some(width), None)
        .map(|v| v.into_vec())
        .unwrap_or_default()
}

impl Element for AreaElement {
    type RequestLayoutState = ();
    type PrepaintState = AreaPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text = self.input.read(cx).content.clone();
        let line_px = self.input.read(cx).line_px;
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(600.),
            });
            let (font_size, lh) = metrics(line_px, window);
            let lines = shape(&text, width, Theme::text(), font_size, window);
            let rows: f32 = lines.iter().map(|l| (l.size(lh).height / lh).max(1.)).sum();
            Size { width, height: lh * rows.max(1.) }
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let (font_size, lh) = metrics(input.line_px, window);
        let empty = input.content.is_empty();
        let (text, color) =
            if empty { (input.placeholder.clone(), Theme::muted()) } else { (input.content.clone(), Theme::text()) };
        let selected = input.selected_range.clone();
        let cursor_at = input.cursor_offset();
        let content = input.content.clone();

        let shaped = shape(&text, bounds.size.width, color, font_size, window);
        let mut lines = Vec::with_capacity(shaped.len());
        let mut y = px(0.);
        for l in shaped {
            let h = l.size(lh).height.max(lh);
            lines.push((l, y));
            y += h;
        }

        let ranges = line_ranges(&content);
        let pos = |offset: usize| -> Point<Pixels> {
            for (range, (line, top)) in ranges.iter().zip(&lines) {
                if offset >= range.start && offset <= range.end {
                    let p = if empty {
                        point(px(0.), px(0.))
                    } else {
                        line.position_for_index(offset - range.start, lh).unwrap_or_default()
                    };
                    return point(p.x, *top + p.y);
                }
            }
            point(px(0.), px(0.))
        };
        let origin = bounds.origin;
        let mut selection = Vec::new();
        let mut cursor = None;
        if selected.is_empty() {
            let p = pos(cursor_at);
            cursor = Some(fill(Bounds::new(point(origin.x + p.x, origin.y + p.y), size(px(1.5), lh)), Theme::accent()));
        } else {
            let (a, b) = (pos(selected.start), pos(selected.end));
            let right = bounds.size.width;
            let mut quad = |x0: Pixels, y0: Pixels, x1: Pixels| {
                selection.push(fill(
                    Bounds::from_corners(point(origin.x + x0, origin.y + y0), point(origin.x + x1, origin.y + y0 + lh)),
                    Theme::selected(),
                ))
            };
            if a.y == b.y {
                quad(a.x, a.y, b.x);
            } else {
                quad(a.x, a.y, right);
                let mut row = a.y + lh;
                while row < b.y {
                    quad(px(0.), row, right);
                    row += lh;
                }
                quad(px(0.), b.y, b.x);
            }
        }
        AreaPrepaint { lines, line_height: lh, cursor, selection }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        for q in prepaint.selection.drain(..) {
            window.paint_quad(q);
        }
        let lh = prepaint.line_height;
        for (line, top) in &prepaint.lines {
            let _ = line.paint(
                point(bounds.left(), bounds.top() + *top),
                lh,
                gpui::TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
        }
        if focus_handle.is_focused(window)
            && let Some(c) = prepaint.cursor.take()
        {
            window.paint_quad(c);
        }
        let lines = std::mem::take(&mut prepaint.lines);
        let empty = self.input.read(cx).content.is_empty();
        self.input.update(cx, |input, _| {
            input.last_lines = if empty { Vec::new() } else { lines };
            input.last_bounds = Some(bounds);
            input.last_lh = lh;
        });
    }
}

impl Render for TextArea {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("TextArea")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .min_h(scaled(self.line_px * 8.))
            .text_size(scaled(FONT_SIZE))
            .line_height(scaled(self.line_px))
            .text_color(Theme::text())
            .child(AreaElement { input: cx.entity() })
    }
}

impl Focusable for TextArea {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    struct Host {
        area: Entity<TextArea>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(px(400.)).child(self.area.clone())
        }
    }

    fn open(cx: &mut TestAppContext) -> (Entity<TextArea>, &mut VisualTestContext) {
        cx.update(|cx| cx.bind_keys(key_bindings()));
        let (host, cx) = cx.add_window_view(|_, cx| Host { area: cx.new(|cx| TextArea::new("Write here", 0, cx)) });
        let area = host.read_with(cx, |h, _| h.area.clone());
        cx.update(|window, cx| window.focus(&area.read(cx).focus_handle.clone(), cx));
        cx.run_until_parked();
        (area, cx)
    }

    #[test]
    fn hard_lines() {
        assert_eq!(line_ranges("a\nbc\n"), vec![0..1, 2..4, 5..5]);
        assert_eq!(line_ranges(""), vec![0..0]);
    }

    #[gpui::test]
    fn enter_makes_new_lines_and_home_end_stay_on_the_line(cx: &mut TestAppContext) {
        let (area, cx) = open(cx);
        cx.simulate_input("Hallo");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("wereld");
        area.read_with(cx, |a, _| assert_eq!(a.text(), "Hallo\nwereld"));
        cx.simulate_keystrokes("home");
        cx.simulate_input("> ");
        cx.simulate_keystrokes("end");
        cx.simulate_input("!");
        area.read_with(cx, |a, _| assert_eq!(a.text(), "Hallo\n> wereld!"));
    }

    #[gpui::test]
    fn up_and_down_move_between_lines(cx: &mut TestAppContext) {
        let (area, cx) = open(cx);
        cx.simulate_input("first line");
        cx.simulate_keystrokes("enter");
        cx.simulate_input("second");
        cx.run_until_parked();
        cx.simulate_keystrokes("up");
        area.read_with(cx, |a, _| {
            assert!(a.cursor_offset() <= "first line".len(), "cursor went up: {}", a.cursor_offset())
        });
        cx.simulate_keystrokes("down");
        area.read_with(cx, |a, _| assert!(a.cursor_offset() > "first line".len()));
        cx.simulate_keystrokes("ctrl-a backspace");
        area.read_with(cx, |a, _| assert_eq!(a.text(), ""));
    }
}
