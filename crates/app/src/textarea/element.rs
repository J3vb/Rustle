//! Layout, text shaping, and painting element for [`TextArea`].

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    App, AvailableSpace, Bounds, ElementId, ElementInputHandler, Entity, FontStyle, FontWeight, GlobalElementId,
    LayoutId, PaintQuad, Pixels, Point, SharedString, Size, Style, TextRun, UnderlineStyle, Window, WrappedLine, fill,
    point, px, relative, size,
};

use super::{TextArea, line_ranges, metrics, spell};
use crate::theme::Theme;
use rustle_protocol::rich::Marks;

pub(super) struct AreaElement {
    pub(super) input: Entity<TextArea>,
}

pub(super) struct AreaPrepaint {
    lines: Vec<(WrappedLine, Pixels)>,
    line_height: Pixels,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

/// Lay out the text. `pieces` are (length, marks) for the whole text, in order.
fn shape(
    text: &SharedString,
    pieces: &[(usize, Marks)],
    misspelled: &[Range<usize>],
    width: Pixels,
    color: gpui::Hsla,
    font_size: Pixels,
    window: &mut Window,
) -> Vec<WrappedLine> {
    let base = window.text_style().font();
    let runs: Vec<TextRun> = spell::split(pieces, misspelled)
        .iter()
        .map(|(len, marks, wrong)| TextRun {
            len: *len,
            font: gpui::Font {
                weight: if marks.bold { FontWeight::BOLD } else { base.weight },
                style: if marks.italic { FontStyle::Italic } else { base.style },
                ..base.clone()
            },
            color,
            background_color: None,
            underline: if *wrong {
                Some(UnderlineStyle { thickness: px(1.), color: Some(Theme::error()), wavy: true })
            } else {
                marks.underline.then_some(UnderlineStyle { thickness: px(1.), color: Some(color), wavy: false })
            },
            strikethrough: None,
        })
        .collect();
    window
        .text_system()
        .shape_text(text.clone(), font_size, &runs, Some(width), None)
        .map(|v| v.into_vec())
        .unwrap_or_default()
}

impl Element for AreaElement {
    type RequestLayoutState = std::rc::Rc<std::cell::RefCell<Option<(Pixels, Vec<WrappedLine>)>>>;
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
        let input = self.input.read(cx);
        let empty = input.content.is_empty();
        let (text, color) =
            if empty { (input.placeholder.clone(), Theme::muted()) } else { (input.content.clone(), Theme::text()) };
        let pieces = if empty { vec![(text.len(), Marks::default())] } else { input.spans.runs(text.len()) };
        let misspelled = if empty { Vec::new() } else { input.misspelled() };
        let line_px = input.line_px;
        let cache = Self::RequestLayoutState::default();
        let cache_for_measure = cache.clone();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.unwrap_or(match available.width {
                AvailableSpace::Definite(w) => w,
                _ => px(600.),
            });
            let (font_size, lh) = metrics(line_px, window);
            let lines = shape(&text, &pieces, &misspelled, width, color, font_size, window);
            let rows: f32 = if empty { 1. } else { lines.iter().map(|l| (l.size(lh).height / lh).max(1.)).sum() };
            *cache_for_measure.borrow_mut() = Some((width, lines));
            Size { width, height: lh * rows.max(1.) }
        });
        (id, cache)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let (font_size, lh) = metrics(input.line_px, window);
        let empty = input.content.is_empty();
        let selected = input.selected_range.clone();
        let cursor_at = input.cursor_offset();
        let content = input.content.clone();

        let cached = layout_state.borrow_mut().take().filter(|(w, _)| *w == bounds.size.width).map(|(_, lines)| lines);
        let shaped = match cached {
            Some(lines) => lines,
            None => {
                let (text, color) = if empty {
                    (input.placeholder.clone(), Theme::muted())
                } else {
                    (input.content.clone(), Theme::text())
                };
                let pieces = if empty { vec![(text.len(), Marks::default())] } else { input.spans.runs(text.len()) };
                let misspelled = if empty { Vec::new() } else { input.misspelled() };
                shape(&text, &pieces, &misspelled, bounds.size.width, color, font_size, window)
            }
        };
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
        self.input.update(cx, |input, _| {
            let empty = input.content.is_empty();
            input.last_lines = if empty { Vec::new() } else { lines };
            input.last_layout_text = input.content.clone();
            input.last_bounds = Some(bounds);
            input.last_lh = lh;
        });
    }
}
