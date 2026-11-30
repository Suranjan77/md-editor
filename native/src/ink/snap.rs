//! Hold-to-snap geometry recognition: converts rough hand-drawn strokes into
//! crisp lines, arrows, rectangles, or ellipses when the pen dwells (~280 ms)
//! at stroke end.

use std::f32::consts::TAU;
use std::time::Duration;

use super::stroke::{InkPoint, Vec2};

/// Minimum dwell duration at stroke end before hold-to-snap triggers.
pub const HOLD_TO_SNAP_DWELL: Duration = Duration::from_millis(280);

/// Maximum pointer drift (in page pixels) allowed during the dwell window.
pub const HOLD_TO_SNAP_MAX_DRIFT: f32 = 4.0;

#[derive(Debug, Clone, PartialEq)]
pub enum SnappedShape {
    Line { start: Vec2, end: Vec2 },
    Arrow { start: Vec2, end: Vec2 },
    Rectangle { min: Vec2, max: Vec2 },
    Ellipse { center: Vec2, rx: f32, ry: f32 },
}

/// Recognize a rough stroke as a clean geometric primitive, or `None` if it
/// looks like freehand writing.
pub fn recognize(points: &[InkPoint]) -> Option<SnappedShape> {
    if points.len() < 4 {
        return None;
    }
    let start = points.first()?.pos;
    let end = points.last()?.pos;
    let total_len = polyline_length(points);
    if total_len < 24.0 {
        return None;
    }

    let (min, max) = bounds(points)?;
    let bbox_w = max.x - min.x;
    let bbox_h = max.y - min.y;
    let diag = (bbox_w * bbox_w + bbox_h * bbox_h).sqrt();
    if diag < 20.0 {
        return None;
    }

    let end_gap = dist(start, end);
    let closed = end_gap <= (total_len * 0.25).max(18.0) && bbox_w >= 14.0 && bbox_h >= 14.0;

    if !closed {
        // 1. Straight line check.
        if end_gap >= 20.0 {
            let max_dev = points
                .iter()
                .map(|p| point_to_segment_dist(p.pos, start, end))
                .fold(0.0f32, f32::max);
            let tol = (end_gap * 0.08).max(6.0);
            if max_dev <= tol && total_len <= end_gap * 1.18 {
                return Some(SnappedShape::Line { start, end });
            }
        }
        // 2. Arrow check: straight shaft from `start` to the farthest point
        //    `tip`, followed by a short barb turning back from `tip` to `end`.
        let (tip_idx, tip) = points.iter().enumerate().max_by(|(_, a), (_, b)| {
            dist(start, a.pos)
                .partial_cmp(&dist(start, b.pos))
                .unwrap_or(std::cmp::Ordering::Equal)
        })?;
        let shaft_len = dist(start, tip.pos);
        let tail_len = polyline_length(&points[tip_idx..]);
        if tip_idx >= 3
            && tip_idx + 2 < points.len()
            && shaft_len >= 32.0
            && tail_len >= 8.0
            && tail_len <= shaft_len * 0.55
        {
            let shaft_dev = points[..=tip_idx]
                .iter()
                .map(|p| point_to_segment_dist(p.pos, start, tip.pos))
                .fold(0.0f32, f32::max);
            if shaft_dev <= (shaft_len * 0.10).max(7.0) && dist(end, start) < shaft_len {
                return Some(SnappedShape::Arrow {
                    start,
                    end: tip.pos,
                });
            }
        }
        return None;
    }

    // Closed shape: distinguish Rectangle vs Ellipse.
    let rect_err = rect_perimeter_error(points, min, max) / diag;
    let ellipse_err = ellipse_radial_error(points, min, max);
    if rect_err <= 0.10 && rect_err <= ellipse_err * 0.75 {
        return Some(SnappedShape::Rectangle { min, max });
    }
    if ellipse_err <= 0.24 {
        return Some(SnappedShape::Ellipse {
            center: Vec2::new((min.x + max.x) * 0.5, (min.y + max.y) * 0.5),
            rx: bbox_w * 0.5,
            ry: bbox_h * 0.5,
        });
    }
    if rect_err <= 0.14 {
        return Some(SnappedShape::Rectangle { min, max });
    }
    None
}

impl SnappedShape {
    /// Sample this primitive into evenly spaced [`InkPoint`]s with uniform
    /// pressure so it renders cleanly through the normal stroke outline pipeline.
    pub fn to_points(&self, pressure: f32) -> Vec<InkPoint> {
        let p = pressure.clamp(0.25, 1.0);
        match *self {
            SnappedShape::Line { start, end } => sample_segment(start, end, 24, p),
            SnappedShape::Arrow { start, end } => {
                let mut pts = sample_segment(start, end, 24, p);
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let len = (dx * dx + dy * dy).sqrt().max(1.0);
                let head = (len * 0.18).clamp(10.0, 22.0);
                let ux = dx / len;
                let uy = dy / len;
                let left = Vec2::new(
                    end.x - head * (ux * 0.85 - uy * 0.5),
                    end.y - head * (uy * 0.85 + ux * 0.5),
                );
                let right = Vec2::new(
                    end.x - head * (ux * 0.85 + uy * 0.5),
                    end.y - head * (uy * 0.85 - ux * 0.5),
                );
                pts.extend(sample_segment(end, left, 6, p).into_iter().skip(1));
                pts.extend(sample_segment(left, end, 6, p).into_iter().skip(1));
                pts.extend(sample_segment(end, right, 6, p).into_iter().skip(1));
                pts
            }
            SnappedShape::Rectangle { min, max } => {
                let c0 = Vec2::new(min.x, min.y);
                let c1 = Vec2::new(max.x, min.y);
                let c2 = Vec2::new(max.x, max.y);
                let c3 = Vec2::new(min.x, max.y);
                let mut pts = sample_segment(c0, c1, 16, p);
                pts.extend(sample_segment(c1, c2, 16, p).into_iter().skip(1));
                pts.extend(sample_segment(c2, c3, 16, p).into_iter().skip(1));
                pts.extend(sample_segment(c3, c0, 16, p).into_iter().skip(1));
                pts
            }
            SnappedShape::Ellipse { center, rx, ry } => {
                const STEPS: usize = 64;
                (0..=STEPS)
                    .map(|i| {
                        let theta = TAU * (i as f32 / STEPS as f32);
                        InkPoint::new(center.x + rx * theta.cos(), center.y + ry * theta.sin(), p)
                    })
                    .collect()
            }
        }
    }
}

fn sample_segment(a: Vec2, b: Vec2, steps: usize, pressure: f32) -> Vec<InkPoint> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps.max(1) as f32;
            InkPoint::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t, pressure)
        })
        .collect()
}

fn dist(a: Vec2, b: Vec2) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    (dx * dx + dy * dy).sqrt()
}

fn polyline_length(points: &[InkPoint]) -> f32 {
    points.windows(2).map(|w| dist(w[0].pos, w[1].pos)).sum()
}

fn bounds(points: &[InkPoint]) -> Option<(Vec2, Vec2)> {
    let first = points.first()?.pos;
    let (mut min, mut max) = (first, first);
    for p in &points[1..] {
        min.x = min.x.min(p.pos.x);
        min.y = min.y.min(p.pos.y);
        max.x = max.x.max(p.pos.x);
        max.y = max.y.max(p.pos.y);
    }
    Some((min, max))
}

fn point_to_segment_dist(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let vx = b.x - a.x;
    let vy = b.y - a.y;
    let len_sq = vx * vx + vy * vy;
    if len_sq <= 1e-6 {
        return dist(p, a);
    }
    let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len_sq).clamp(0.0, 1.0);
    dist(p, Vec2::new(a.x + vx * t, a.y + vy * t))
}

fn rect_perimeter_error(points: &[InkPoint], min: Vec2, max: Vec2) -> f32 {
    let sum: f32 = points
        .iter()
        .map(|p| {
            let dl = (p.pos.x - min.x).abs();
            let dr = (p.pos.x - max.x).abs();
            let dt = (p.pos.y - min.y).abs();
            let db = (p.pos.y - max.y).abs();
            dl.min(dr).min(dt).min(db)
        })
        .sum();
    sum / points.len().max(1) as f32
}

fn ellipse_radial_error(points: &[InkPoint], min: Vec2, max: Vec2) -> f32 {
    let cx = (min.x + max.x) * 0.5;
    let cy = (min.y + max.y) * 0.5;
    let rx = ((max.x - min.x) * 0.5).max(1.0);
    let ry = ((max.y - min.y) * 0.5).max(1.0);
    let sum: f32 = points
        .iter()
        .map(|p| {
            let nx = (p.pos.x - cx) / rx;
            let ny = (p.pos.y - cy) / ry;
            ((nx * nx + ny * ny).sqrt() - 1.0).abs()
        })
        .sum();
    sum / points.len().max(1) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_line_rectangle_ellipse_and_arrow() {
        let line: Vec<InkPoint> = (0..=20)
            .map(|i| InkPoint::new(10.0 + i as f32 * 5.0, 20.0 + (i % 2) as f32, 0.6))
            .collect();
        assert!(matches!(recognize(&line), Some(SnappedShape::Line { .. })));

        let circle: Vec<InkPoint> = (0..=40)
            .map(|i| {
                let t = TAU * (i as f32 / 40.0);
                InkPoint::new(100.0 + 40.0 * t.cos(), 100.0 + 30.0 * t.sin(), 0.6)
            })
            .collect();
        assert!(matches!(
            recognize(&circle),
            Some(SnappedShape::Ellipse { .. })
        ));

        let mut rect = Vec::new();
        for i in 0..=10 {
            rect.push(InkPoint::new(i as f32 * 10.0, 0.0, 0.6));
        }
        for i in 1..=10 {
            rect.push(InkPoint::new(100.0, i as f32 * 8.0, 0.6));
        }
        for i in 1..=10 {
            rect.push(InkPoint::new(100.0 - i as f32 * 10.0, 80.0, 0.6));
        }
        for i in 1..=10 {
            rect.push(InkPoint::new(0.0, 80.0 - i as f32 * 8.0, 0.6));
        }
        assert!(matches!(
            recognize(&rect),
            Some(SnappedShape::Rectangle { .. })
        ));

        let mut arrow: Vec<InkPoint> = (0..=20)
            .map(|i| InkPoint::new(i as f32 * 6.0, 50.0, 0.6))
            .collect();
        // Barb turning back from (120, 50) to (102, 38).
        for i in 1..=6 {
            arrow.push(InkPoint::new(
                120.0 - i as f32 * 3.0,
                50.0 - i as f32 * 2.0,
                0.6,
            ));
        }
        assert!(matches!(
            recognize(&arrow),
            Some(SnappedShape::Arrow { .. })
        ));
    }
}
