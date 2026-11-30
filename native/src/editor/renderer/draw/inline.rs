//! Inline content — paragraphs, headings, list items, quotes, and the
//! images, equations and checkboxes among their spans — plus block math and
//! horizontal rules.

use iced::alignment::{Horizontal, Vertical};
use iced::{Border, Color, Point, Rectangle, Size};

use super::super::flow::{Flow, ItemKind};
use super::super::measure::{bold_font, centered_text_top, measure_width};
use super::super::metrics::*;
use super::super::spans::{math_source, span_is_editing};
use super::super::{Editor, MathRender, Measure, Paint};
use super::captions::{block_ordinal, figure_number, paint_equation_number};
use super::primitives::{TextRun, clip_viewport, fill, rounded};
use super::{Counters, Frame, LineBox};
use crate::editor::highlight::StyledSpan;
use crate::editor::renderer::measure::mono_font;

pub(in crate::editor::renderer) const IMAGE_TOP: f32 = 5.0;
const FIGURE_CAPTION_SIZE: f32 = 13.0;
/// A strikethrough sits this fraction of the font size above the baseline,
/// about half the x-height.
const STRIKE_RISE: f32 = 0.27;
const STRIKE_THICKNESS: f32 = 1.0;

impl<Message> Editor<'_, Message> {
    pub(super) fn paint_rule<R: Measure>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
    ) {
        let bounds = frame.bounds;
        fill(
            renderer,
            Rectangle {
                x: bounds.x + text_left(bounds.width),
                y: row.y + row.height / 2.0,
                width: (bounds.width - text_left(bounds.width) - 20.0 * page_scale(bounds.width))
                    .max(0.0),
                height: 2.0,
            },
            rounded(1.0),
            crate::design::tokens().border_control,
        );
    }

    /// Paint a line laid out by its [`Flow`].
    pub(super) fn paint_flow<R: Paint>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
        flow: &Flow<'_>,
        counters: &mut Counters,
    ) {
        let (bounds, line) = (frame.bounds, row.line);
        let left = bounds.x + text_left(bounds.width);
        let right = left + text_column_width(bounds.width);

        for (span_idx, span) in line.spans.iter().enumerate() {
            if span.is_image && !span_is_editing(line, span_idx, row.is_editing, row.active_col) {
                counters.images += 1;
                self.paint_image(renderer, frame, row, span, counters.images);
            }
        }

        for item in &flow.items {
            let x = left + item.x;
            match &item.kind {
                ItemKind::Text(part) => {
                    // Each piece is drawn where layout put it: shaped runs
                    // don't add up across pieces once kerning is involved.
                    let span = &line.spans[item.span_idx];
                    let text = &span.visible_text(part.revealed)[part.bytes.clone()];
                    let size = item.font_size;
                    TextRun::new(
                        text,
                        size,
                        Size::new((right - x).max(1.0), size * LINE_BOX_FACTOR),
                    )
                    .font(part.font)
                    .draw(
                        renderer,
                        Point::new(
                            x,
                            self.snap_px(row.y + flow.text_top(item.row, size, part.font)),
                        ),
                        span.color,
                        frame.viewport,
                    );
                    if span.strikethrough && !text.trim().is_empty() {
                        // Through the middle of the lower-case letters, and
                        // on across a trailing space to join the next word.
                        let width = measure_width::<R>(text, size, part.font);
                        let y = row.y + flow.baseline(item.row) - size * STRIKE_RISE;
                        fill(
                            renderer,
                            Rectangle {
                                x,
                                y: self.snap_px(y),
                                width,
                                height: STRIKE_THICKNESS,
                            },
                            Border::default(),
                            span.color,
                        );
                    }
                }
                ItemKind::Checkbox { checked } => {
                    paint_checkbox(renderer, frame, *checked, x, row.y + flow.axis(item.row));
                }
                ItemKind::Math { width, height } => {
                    let tex = math_source(&line.spans[item.span_idx]);
                    if let Some(math) = self.math_cache.get(&(tex.to_string(), false)) {
                        let top = row.y + flow.axis(item.row) - height / 2.0;
                        self.paint_math_bitmap(
                            renderer,
                            &math.handle,
                            Rectangle {
                                x,
                                y: top,
                                width: *width,
                                height: *height,
                            },
                            frame.viewport,
                        );
                    }
                }
                ItemKind::Hidden => {}
            }
        }
    }

    /// Where a loaded image is drawn on its line, relative to the content
    /// bounds' left edge and the line's body top: centered in the text
    /// column, shrunk to fit it. Painting and hit testing both use this.
    pub(in crate::editor::renderer) fn image_box(
        &self,
        span: &StyledSpan,
        content_width: f32,
    ) -> Option<(&iced::widget::image::Handle, Rectangle)> {
        let (handle, w, h) = span
            .image_path
            .as_ref()
            .and_then(|p| self.image_cache.get(p))?;
        let available_w = text_column_width(content_width);
        let scale = if *w > available_w && *w > 0.0 {
            available_w / w
        } else {
            1.0
        };
        let (draw_w, draw_h) = (w * scale, h * scale);
        Some((
            handle,
            Rectangle {
                x: text_left(content_width) + (available_w - draw_w) / 2.0,
                y: IMAGE_TOP,
                width: draw_w,
                height: draw_h,
            },
        ))
    }

    /// A loaded image, centered in the text column, with its figure caption.
    fn paint_image<R: Paint>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
        span: &StyledSpan,
        running_number: usize,
    ) {
        let Some((handle, image_box)) = self.image_box(span, frame.bounds.width) else {
            if span
                .image_path
                .as_deref()
                .is_some_and(|p| p.starts_with("pdf://"))
            {
                self.paint_pending_crop_shimmer(renderer, frame, row);
            }
            return;
        };
        let (draw_w, draw_h) = (image_box.width, image_box.height);
        let draw_x = frame.bounds.x + image_box.x;
        let img_rect = Rectangle {
            x: draw_x,
            y: row.y + IMAGE_TOP,
            width: draw_w,
            height: draw_h,
        };

        if span
            .image_path
            .as_deref()
            .is_some_and(may_have_transparency)
        {
            paint_checkerboard(renderer, img_rect);
        }

        renderer.draw_image(
            iced::advanced::image::Image::new(handle.clone()),
            img_rect,
            frame.viewport,
        );

        if span
            .image_path
            .as_deref()
            .is_some_and(|k| self.drifted_crops.is_some_and(|set| set.contains(k)))
        {
            let t = crate::design::tokens();
            let badge_w = 104.0;
            let badge_h = 20.0;
            let badge_x = (draw_x + draw_w - badge_w - 8.0).max(draw_x + 4.0);
            let badge_y = row.y + IMAGE_TOP + 8.0;
            fill(
                renderer,
                Rectangle {
                    x: badge_x,
                    y: badge_y,
                    width: badge_w,
                    height: badge_h,
                },
                Border {
                    color: t.status_warning,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                crate::design::fade(t.bg_raised, 0.92),
            );
            TextRun::new("Drift · re-crop", 11.0, Size::new(badge_w, badge_h))
                .align(Horizontal::Center, Vertical::Center)
                .draw(
                    renderer,
                    Point::new(badge_x + badge_w / 2.0, badge_y + badge_h / 2.0),
                    t.status_warning,
                    frame.viewport,
                );
        }

        let caption = format!(
            "Figure {}: {}",
            figure_number(span).unwrap_or(running_number),
            span.image_alt.as_deref().unwrap_or("")
        );
        TextRun::new(caption, FIGURE_CAPTION_SIZE, Size::new(draw_w, 20.0))
            .align(Horizontal::Center, Vertical::Top)
            .wrapping(iced::advanced::text::Wrapping::WordOrGlyph)
            .draw(
                renderer,
                Point::new(draw_x + draw_w / 2.0, row.y + draw_h + 12.0),
                crate::design::tokens().doc_syntax,
                frame.viewport,
            );
    }

    /// Subtle skeleton shimmer while a `pdf://...&crop=` figure renders.
    fn paint_pending_crop_shimmer<R: Measure>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
    ) {
        let t = crate::design::tokens();
        let avail_w = text_column_width(frame.bounds.width);
        let box_w = avail_w.clamp(160.0, 360.0);
        let box_h = 96.0;
        let x = frame.bounds.x + text_left(frame.bounds.width) + (avail_w - box_w) / 2.0;
        let y = row.y + IMAGE_TOP;
        fill(
            renderer,
            Rectangle {
                x,
                y,
                width: box_w,
                height: box_h,
            },
            Border {
                color: t.border_subtle,
                width: 1.0,
                radius: 6.0.into(),
            },
            t.bg_raised,
        );
        let bar_color = crate::design::fade(t.fg_tertiary, 0.14);
        for (idx, frac) in [0.72_f32, 0.88, 0.56].iter().enumerate() {
            fill(
                renderer,
                Rectangle {
                    x: x + 16.0,
                    y: y + 18.0 + idx as f32 * 18.0,
                    width: (box_w - 32.0) * *frac,
                    height: 9.0,
                },
                rounded(4.0),
                bar_color,
            );
        }
        TextRun::new("Rendering PDF figure…", 11.0, Size::new(box_w, 16.0))
            .align(Horizontal::Center, Vertical::Center)
            .draw(
                renderer,
                Point::new(x + box_w / 2.0, y + box_h - 14.0),
                t.fg_tertiary,
                frame.viewport,
            );
    }

    /// Block math that isn't being edited: the rendered equation, or its TeX
    /// source until it has rendered.
    pub(super) fn paint_block_math<R: Paint>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
        counters: &mut Counters,
    ) {
        for span in &row.line.spans {
            let tex = math_source(span);
            if tex.is_empty() || span.is_syntax {
                continue;
            }
            counters.equations += 1;
            match self.math_cache.get(&(tex.to_string(), true)) {
                Some(math) => self.paint_rendered_block_math(renderer, frame, row, math, counters),
                None => self.paint_math_source(renderer, frame, row, tex, counters),
            }
        }
    }

    /// `y` snapped to the device-pixel grid, so text baselines and edges land
    /// on whole pixels instead of smearing across two.
    pub(super) fn snap_px(&self, y: f32) -> f32 {
        let sf = self.scale_factor;
        (y * sf).round() / sf
    }

    /// Draw an equation bitmap snapped to the device-pixel grid. Centering
    /// yields fractional positions with a different sub-pixel phase per axis,
    /// which makes horizontal and vertical strokes of the same glyph sample
    /// differently (one crisp, one split across two dim pixels).
    fn paint_math_bitmap<R: Paint>(
        &self,
        renderer: &mut R,
        handle: &iced::widget::image::Handle,
        bounds: Rectangle,
        clip: Rectangle,
    ) {
        let sf = self.scale_factor;
        let snap = |v: f32| (v * sf).round() / sf;
        renderer.draw_image(
            iced::advanced::image::Image::new(handle.clone()),
            Rectangle {
                x: snap(bounds.x),
                y: snap(bounds.y),
                width: snap(bounds.width),
                height: snap(bounds.height),
            },
            clip,
        );
    }

    fn paint_rendered_block_math<R: Paint>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
        math: &MathRender,
        counters: &Counters,
    ) {
        let (bounds, line, viewport) = (frame.bounds, row.line, frame.viewport);
        let (extent, scroll_x) = self.row_scroll::<R>(frame, row);
        // The block bitmap is rasterized for exactly this scale (see
        // MathRender).
        let draw_w = math.width;
        let draw_h = math.height;
        let left = bounds.x + text_left(bounds.width);
        let draw_x = left
            + if draw_w <= extent.viewport_w {
                (extent.viewport_w - draw_w) / 2.0
            } else {
                -scroll_x
            };
        let draw_y = row.y + (row.height - draw_h) / 2.0;

        let number =
            block_ordinal(self.lines, line.block_id, "equation-").unwrap_or(counters.equations);
        paint_equation_number(
            renderer,
            number,
            left + text_column_width(bounds.width),
            draw_y + draw_h / 2.0,
            draw_h,
            viewport,
        );

        let clip = clip_viewport(
            viewport,
            Rectangle {
                x: left,
                y: row.y,
                width: extent.viewport_w,
                height: row.height,
            },
        );
        let bitmap = Rectangle {
            x: draw_x,
            y: draw_y,
            width: draw_w,
            height: draw_h,
        };
        if draw_w <= extent.viewport_w {
            self.paint_math_bitmap(renderer, &math.handle, bitmap, clip);
        } else {
            // Renderers clip an image only to its layer, never to the clip
            // rectangle drawn with it.
            renderer.with_layer(clip, |renderer| {
                self.paint_math_bitmap(renderer, &math.handle, bitmap, clip);
            });
        }
    }

    /// TeX source of block math that has no rendered bitmap (yet).
    fn paint_math_source<R: Paint>(
        &self,
        renderer: &mut R,
        frame: &Frame<'_>,
        row: &LineBox<'_>,
        tex: &str,
        counters: &Counters,
    ) {
        let (bounds, line, viewport) = (frame.bounds, row.line, frame.viewport);
        let (extent, scroll_x) = self.row_scroll::<R>(frame, row);
        let left = bounds.x + text_left(bounds.width);

        let clip = clip_viewport(
            viewport,
            Rectangle {
                x: left,
                y: row.y,
                width: extent.viewport_w,
                height: row.height,
            },
        );

        let source_row = row_height(math_source_font_size());
        let text_offset = centered_text_top(source_row, math_source_font_size(), mono_font());
        let paint_source = |renderer: &mut R| {
            let mut row_top = row.y + MATH_BLOCK_PADDING / 2.0;
            for source_line in tex.lines() {
                TextRun::new(
                    source_line,
                    math_source_font_size(),
                    Size::new(
                        extent.content_w.max(1.0),
                        math_source_font_size() * LINE_BOX_FACTOR,
                    ),
                )
                .font(mono_font())
                .draw(
                    renderer,
                    Point::new(left - scroll_x, row_top + text_offset),
                    crate::design::tokens().doc_math_source,
                    viewport,
                );
                row_top += source_row;
            }
        };
        // Only source that doesn't fit needs clipping — and only a layer clips
        // text in every renderer.
        if scroll_x > 0.0 || extent.overflows() {
            renderer.with_layer(clip, paint_source);
        } else {
            paint_source(renderer);
        }

        let number =
            block_ordinal(self.lines, line.block_id, "equation-").unwrap_or(counters.equations);
        paint_equation_number(
            renderer,
            number,
            left + text_column_width(bounds.width),
            row.y + row.height / 2.0,
            body_row(),
            viewport,
        );
    }
}

/// A task-list checkbox with its left edge at `x`, centred on `center_y`.
fn paint_checkbox<R: Measure>(
    renderer: &mut R,
    frame: &Frame<'_>,
    checked: bool,
    x: f32,
    center_y: f32,
) {
    let box_y = center_y - CHECKBOX_SIZE / 2.0;
    let box_rect = Rectangle {
        x,
        y: box_y,
        width: CHECKBOX_SIZE,
        height: CHECKBOX_SIZE,
    };

    if !checked {
        fill(
            renderer,
            box_rect,
            Border {
                color: crate::design::tokens().border_control,
                width: 1.5,
                radius: 4.0.into(),
            },
            Color::TRANSPARENT,
        );
        return;
    }

    fill(
        renderer,
        box_rect,
        rounded(4.0),
        crate::design::tokens().accent,
    );
    let check_size = 13.0;
    let check_w = measure_width::<R>("✓", check_size, bold_font());
    TextRun::new("✓", check_size, Size::new(check_w, CHECKBOX_SIZE))
        .font(bold_font())
        .draw(
            renderer,
            Point::new(
                x + (CHECKBOX_SIZE - check_w) / 2.0,
                box_y + (CHECKBOX_SIZE - check_size) / 2.0 - 0.5,
            ),
            crate::design::tokens().on_accent,
            frame.viewport,
        );
}

/// Whether an inline image path may carry an alpha channel that benefits from a
/// subtle checkerboard backdrop (excludes `.ink.svg` sketches which intentionally
/// blend into the note paper, and opaque `pdf://` crops).
fn may_have_transparency(path: &str) -> bool {
    if path.starts_with("pdf://") {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".ink.svg") || lower.ends_with(".ink") {
        return false;
    }
    lower.ends_with(".png")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".svg")
}

/// Subtle 8px checkerboard behind transparent images so dark/light logos stay legible.
fn paint_checkerboard<R: Measure>(renderer: &mut R, rect: Rectangle) {
    const TILE: f32 = 8.0;
    let t = crate::design::tokens();
    fill(renderer, rect, Border::default(), t.bg_inset);
    let cols = (rect.width / TILE).ceil() as usize;
    let rows = (rect.height / TILE).ceil() as usize;
    // Cap tile count so huge images stay O(1) to paint.
    if cols.saturating_mul(rows) > 4096 {
        return;
    }
    let alt = crate::design::fade(t.fg_tertiary, 0.08);
    for r in 0..rows {
        for c in 0..cols {
            if (r + c) % 2 == 0 {
                continue;
            }
            let x = rect.x + c as f32 * TILE;
            let y = rect.y + r as f32 * TILE;
            let w = (rect.x + rect.width - x).min(TILE);
            let h = (rect.y + rect.height - y).min(TILE);
            if w > 0.0 && h > 0.0 {
                fill(
                    renderer,
                    Rectangle {
                        x,
                        y,
                        width: w,
                        height: h,
                    },
                    Border::default(),
                    alt,
                );
            }
        }
    }
}
