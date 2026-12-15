use std::sync::OnceLock;

use fontdue::{Font, FontSettings};

use crate::annotation::{AnnotationKind, AnnotationObject, TextMarkStyle};
use crate::document::{ImageDocument, RgbaImage};
use crate::geometry::PointF64;

/// Composes an `ImageDocument`'s immutable source image with all visible annotations.
/// Export, clipboard copy, and future OCR share this exact Rust compositor so all visible
/// occlusions (mosaic, highlighter, strokes, text) are guaranteed consistent.
pub fn composite_document(doc: &ImageDocument) -> RgbaImage {
    composite_with_annotations(&doc.source, doc.annotations.objects())
}

pub fn composite_with_annotations(
    source: &RgbaImage,
    annotations: &[AnnotationObject],
) -> RgbaImage {
    let mut canvas = source.clone();
    for obj in annotations {
        if !obj.visible || obj.opacity <= 0.0 {
            continue;
        }
        render_annotation(&mut canvas, obj);
    }
    canvas
}

fn render_annotation(canvas: &mut RgbaImage, obj: &AnnotationObject) {
    let rgba = obj.color.with_opacity(obj.opacity);
    match &obj.kind {
        AnnotationKind::Rect {
            x,
            y,
            width,
            height,
            filled,
        } => {
            if *filled {
                fill_rect(canvas, *x, *y, *width, *height, rgba);
            } else {
                stroke_rect(canvas, *x, *y, *width, *height, obj.stroke_width, rgba);
            }
        }
        AnnotationKind::Ellipse {
            x,
            y,
            width,
            height,
            filled,
        } => {
            draw_ellipse(
                canvas,
                *x,
                *y,
                *width,
                *height,
                obj.stroke_width,
                *filled,
                rgba,
            );
        }
        AnnotationKind::Line { x1, y1, x2, y2 } => {
            draw_thick_segment(canvas, *x1, *y1, *x2, *y2, obj.stroke_width, rgba);
        }
        AnnotationKind::Arrow {
            x1,
            y1,
            x2,
            y2,
            label,
        } => {
            draw_arrow(canvas, *x1, *y1, *x2, *y2, obj.stroke_width, rgba);
            if let Some(text) = label {
                if !text.trim().is_empty() {
                    let mid_x = (*x1 + *x2) * 0.5;
                    let mid_y = (*y1 + *y2) * 0.5 - 16.0;
                    draw_text(canvas, mid_x, mid_y, text, 16.0, rgba);
                }
            }
        }
        AnnotationKind::Freehand {
            points,
            highlighter,
        } => {
            let color = if *highlighter {
                let a = ((rgba[3] as f64) * 0.42).round().clamp(1.0, 255.0) as u8;
                [rgba[0], rgba[1], rgba[2], a]
            } else {
                rgba
            };
            let width = obj.stroke_width;
            draw_polyline(canvas, points, width, color, *highlighter);
        }
        AnnotationKind::Mosaic {
            x,
            y,
            width,
            height,
            block_size,
        } => {
            apply_mosaic(canvas, *x, *y, *width, *height, (*block_size).max(2));
        }
        AnnotationKind::MosaicGroup {
            regions,
            block_size,
            ..
        } => {
            for r in regions {
                apply_mosaic(canvas, r.x, r.y, r.width, r.height, (*block_size).max(2));
            }
        }
        AnnotationKind::Blur {
            x,
            y,
            width,
            height,
            radius,
        } => {
            apply_box_blur(canvas, *x, *y, *width, *height, (*radius).clamp(1, 32));
        }
        AnnotationKind::Spotlight {
            x,
            y,
            width,
            height,
            ellipse,
            dim_opacity,
        } => {
            apply_spotlight(canvas, *x, *y, *width, *height, *ellipse, *dim_opacity);
        }
        AnnotationKind::Magnifier {
            src_x,
            src_y,
            dst_x,
            dst_y,
            radius,
            zoom,
        } => {
            apply_magnifier(canvas, *src_x, *src_y, *dst_x, *dst_y, *radius, *zoom, rgba);
        }
        AnnotationKind::Watermark {
            text,
            font_size,
            angle_deg,
            tile,
        } => {
            apply_watermark(canvas, text, *font_size, *angle_deg, *tile, rgba);
        }
        AnnotationKind::TextMark {
            x,
            y,
            width,
            height,
            style,
        } => {
            apply_text_mark(
                canvas,
                *x,
                *y,
                *width,
                *height,
                *style,
                obj.stroke_width,
                rgba,
            );
        }
        AnnotationKind::InpaintPatch {
            x,
            y,
            width,
            height,
            pixels,
        } => {
            blit_inpaint_patch(canvas, *x, *y, *width, *height, pixels);
        }
        AnnotationKind::StepNumber {
            x,
            y,
            number,
            radius,
        } => {
            let r = radius.max(10.0);
            fill_circle(canvas, *x, *y, r, rgba);
            stroke_circle(canvas, *x, *y, r, 1.5, [255, 255, 255, 230]);
            let label = number.to_string();
            let font_size = (r * 1.25).clamp(11.0, 48.0);
            draw_centered_text(canvas, *x, *y, &label, font_size, [255, 255, 255, 255]);
        }
        AnnotationKind::Text {
            x,
            y,
            content,
            font_size,
        } => {
            draw_text(canvas, *x, *y, content, font_size.max(1.0), rgba);
        }
    }
}

fn fill_rect(canvas: &mut RgbaImage, x: f64, y: f64, w: f64, h: f64, rgba: [u8; 4]) {
    let x0 = x.min(x + w).floor().max(0.0) as u32;
    let y0 = y.min(y + h).floor().max(0.0) as u32;
    let x1 = x.max(x + w).ceil().clamp(0.0, canvas.width as f64) as u32;
    let y1 = y.max(y + h).ceil().clamp(0.0, canvas.height as f64) as u32;
    for py in y0..y1 {
        for px in x0..x1 {
            canvas.blend_pixel(px, py, rgba);
        }
    }
}

fn stroke_rect(
    canvas: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    stroke_width: f64,
    rgba: [u8; 4],
) {
    let left = x.min(x + w);
    let top = y.min(y + h);
    let right = x.max(x + w);
    let bottom = y.max(y + h);
    let half = (stroke_width * 0.5).max(0.5);

    let outer_x0 = (left - half).floor().max(0.0) as u32;
    let outer_y0 = (top - half).floor().max(0.0) as u32;
    let outer_x1 = (right + half).ceil().clamp(0.0, canvas.width as f64) as u32;
    let outer_y1 = (bottom + half).ceil().clamp(0.0, canvas.height as f64) as u32;

    let inner_left = left + half;
    let inner_top = top + half;
    let inner_right = right - half;
    let inner_bottom = bottom - half;

    // Pixel coverage of the outer box minus its hole. Clip only the iteration
    // bounds, so a stroke centered on an image edge retains its visible half.
    let overlap = |p: f64, lo: f64, hi: f64| ((p + 1.0).min(hi) - p.max(lo)).max(0.0);
    for py in outer_y0..outer_y1 {
        let outer_y = overlap(py as f64, top - half, bottom + half);
        let inner_y = overlap(py as f64, inner_top, inner_bottom);
        let mut px = outer_x0;
        while px < outer_x1 {
            let x = px as f64;
            if inner_y == 1.0 && x >= inner_left && x + 1.0 <= inner_right {
                px = inner_right.floor() as u32;
                continue;
            }
            let coverage = outer_y * overlap(x, left - half, right + half)
                - inner_y * overlap(x, inner_left, inner_right);
            let alpha = (rgba[3] as f64 * coverage).round() as u8;
            if alpha > 0 {
                canvas.blend_pixel(px, py, [rgba[0], rgba[1], rgba[2], alpha]);
            }
            px += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_ellipse(
    canvas: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    stroke_width: f64,
    filled: bool,
    rgba: [u8; 4],
) {
    let rx = (w.abs() * 0.5).max(0.5);
    let ry = (h.abs() * 0.5).max(0.5);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let half_s = (stroke_width * 0.5).max(0.5);

    let x0 = (cx - rx - half_s - 1.0).floor().max(0.0) as u32;
    let y0 = (cy - ry - half_s - 1.0).floor().max(0.0) as u32;
    let x1 = (cx + rx + half_s + 1.0)
        .ceil()
        .clamp(0.0, canvas.width as f64) as u32;
    let y1 = (cy + ry + half_s + 1.0)
        .ceil()
        .clamp(0.0, canvas.height as f64) as u32;

    for py in y0..y1 {
        let dy = (py as f64 + 0.5) - cy;
        for px in x0..x1 {
            let dx = (px as f64 + 0.5) - cx;
            // Approximate Euclidean distance to ellipse perimeter via gradient magnitude
            let nx = dx / rx;
            let ny = dy / ry;
            let f = (nx * nx + ny * ny).sqrt() - 1.0;
            let grad = ((dx / (rx * rx)).powi(2) + (dy / (ry * ry)).powi(2)).sqrt();
            let dist = if grad > 1e-6 {
                f / grad * (nx * nx + ny * ny).sqrt().max(1e-6)
            } else {
                -rx.min(ry)
            };

            let cov = if filled {
                (0.5 - dist).clamp(0.0, 1.0)
            } else {
                (half_s + 0.5 - dist.abs()).clamp(0.0, 1.0)
            };
            if cov > 0.0 {
                let a = (rgba[3] as f64 * cov).round() as u8;
                canvas.blend_pixel(px, py, [rgba[0], rgba[1], rgba[2], a]);
            }
        }
    }
}

fn fill_circle(canvas: &mut RgbaImage, cx: f64, cy: f64, radius: f64, rgba: [u8; 4]) {
    let x0 = (cx - radius - 1.0).floor().max(0.0) as u32;
    let y0 = (cy - radius - 1.0).floor().max(0.0) as u32;
    let x1 = (cx + radius + 1.0).ceil().clamp(0.0, canvas.width as f64) as u32;
    let y1 = (cy + radius + 1.0).ceil().clamp(0.0, canvas.height as f64) as u32;

    for py in y0..y1 {
        let dy = (py as f64 + 0.5) - cy;
        for px in x0..x1 {
            let dx = (px as f64 + 0.5) - cx;
            let dist = (dx * dx + dy * dy).sqrt() - radius;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (rgba[3] as f64 * cov).round() as u8;
                canvas.blend_pixel(px, py, [rgba[0], rgba[1], rgba[2], a]);
            }
        }
    }
}

fn stroke_circle(
    canvas: &mut RgbaImage,
    cx: f64,
    cy: f64,
    radius: f64,
    stroke_width: f64,
    rgba: [u8; 4],
) {
    let half = (stroke_width * 0.5).max(0.5);
    let x0 = (cx - radius - half - 1.0).floor().max(0.0) as u32;
    let y0 = (cy - radius - half - 1.0).floor().max(0.0) as u32;
    let x1 = (cx + radius + half + 1.0)
        .ceil()
        .clamp(0.0, canvas.width as f64) as u32;
    let y1 = (cy + radius + half + 1.0)
        .ceil()
        .clamp(0.0, canvas.height as f64) as u32;

    for py in y0..y1 {
        let dy = (py as f64 + 0.5) - cy;
        for px in x0..x1 {
            let dx = (px as f64 + 0.5) - cx;
            let dist = ((dx * dx + dy * dy).sqrt() - radius).abs();
            let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (rgba[3] as f64 * cov).round() as u8;
                canvas.blend_pixel(px, py, [rgba[0], rgba[1], rgba[2], a]);
            }
        }
    }
}

fn draw_thick_segment(
    canvas: &mut RgbaImage,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    thickness: f64,
    rgba: [u8; 4],
) {
    let radius = (thickness * 0.5).max(0.5);
    let min_x = (x1.min(x2) - radius - 1.0).floor().max(0.0) as u32;
    let min_y = (y1.min(y2) - radius - 1.0).floor().max(0.0) as u32;
    let max_x = (x1.max(x2) + radius + 1.0)
        .ceil()
        .clamp(0.0, canvas.width as f64) as u32;
    let max_y = (y1.max(y2) + radius + 1.0)
        .ceil()
        .clamp(0.0, canvas.height as f64) as u32;

    let vx = x2 - x1;
    let vy = y2 - y1;
    let len_sq = vx * vx + vy * vy;

    for py in min_y..max_y {
        let cy = py as f64 + 0.5;
        for px in min_x..max_x {
            let cx = px as f64 + 0.5;
            let dist = point_segment_distance(cx, cy, x1, y1, vx, vy, len_sq);
            let cov = (radius + 0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (rgba[3] as f64 * cov).round() as u8;
                canvas.blend_pixel(px, py, [rgba[0], rgba[1], rgba[2], a]);
            }
        }
    }
}

/// Renders a freehand polyline into a single stroke mask first so translucent highlighter
/// segments do not double-blend at joints.
fn draw_polyline(
    canvas: &mut RgbaImage,
    points: &[PointF64],
    thickness: f64,
    rgba: [u8; 4],
    deduplicate_alpha: bool,
) {
    if points.is_empty() {
        return;
    }
    if points.len() == 1 {
        fill_circle(
            canvas,
            points[0].x,
            points[0].y,
            (thickness * 0.5).max(0.5),
            rgba,
        );
        return;
    }
    if !deduplicate_alpha && rgba[3] == 255 {
        for pair in points.windows(2) {
            draw_thick_segment(
                canvas, pair[0].x, pair[0].y, pair[1].x, pair[1].y, thickness, rgba,
            );
        }
        return;
    }

    let radius = (thickness * 0.5).max(0.5);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }

    let bx0 = (min_x - radius - 1.0).floor().max(0.0) as u32;
    let by0 = (min_y - radius - 1.0).floor().max(0.0) as u32;
    let bx1 = (max_x + radius + 1.0)
        .ceil()
        .clamp(0.0, canvas.width as f64) as u32;
    let by1 = (max_y + radius + 1.0)
        .ceil()
        .clamp(0.0, canvas.height as f64) as u32;

    if bx1 <= bx0 || by1 <= by0 {
        return;
    }
    let bw = (bx1 - bx0) as usize;
    let bh = (by1 - by0) as usize;
    let mut mask = vec![0.0f32; bw * bh];

    for pair in points.windows(2) {
        let (x1, y1) = (pair[0].x, pair[0].y);
        let (x2, y2) = (pair[1].x, pair[1].y);
        let vx = x2 - x1;
        let vy = y2 - y1;
        let len_sq = vx * vx + vy * vy;

        let sx0 = (x1.min(x2) - radius - 1.0).floor().max(bx0 as f64) as u32;
        let sy0 = (y1.min(y2) - radius - 1.0).floor().max(by0 as f64) as u32;
        let sx1 = (x1.max(x2) + radius + 1.0).ceil().min(bx1 as f64) as u32;
        let sy1 = (y1.max(y2) + radius + 1.0).ceil().min(by1 as f64) as u32;

        for py in sy0..sy1 {
            let cy = py as f64 + 0.5;
            let row = (py - by0) as usize * bw;
            for px in sx0..sx1 {
                let cx = px as f64 + 0.5;
                let dist = point_segment_distance(cx, cy, x1, y1, vx, vy, len_sq);
                let cov = (radius + 0.5 - dist).clamp(0.0, 1.0) as f32;
                let idx = row + (px - bx0) as usize;
                if cov > mask[idx] {
                    mask[idx] = cov;
                }
            }
        }
    }

    for py in by0..by1 {
        let row = (py - by0) as usize * bw;
        for px in bx0..bx1 {
            let cov = mask[row + (px - bx0) as usize];
            if cov > 0.0 {
                let a = (rgba[3] as f32 * cov).round() as u8;
                canvas.blend_pixel(px, py, [rgba[0], rgba[1], rgba[2], a]);
            }
        }
    }
}

fn draw_arrow(
    canvas: &mut RgbaImage,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    stroke_width: f64,
    rgba: [u8; 4],
) {
    let Some(points) = crate::annotation::tapered_arrow_points(
        PointF64::new(x1, y1),
        PointF64::new(x2, y2),
        stroke_width,
    ) else {
        return;
    };
    let p = points.map(|point| (point.x, point.y));
    fill_triangle(canvas, p[0], p[1], p[5], rgba);
    fill_triangle(canvas, p[0], p[5], p[6], rgba);
    fill_triangle(canvas, p[2], p[3], p[4], rgba);
}

fn fill_triangle(
    canvas: &mut RgbaImage,
    a: (f64, f64),
    b: (f64, f64),
    c: (f64, f64),
    rgba: [u8; 4],
) {
    let min_x = a.0.min(b.0).min(c.0).floor().max(0.0) as u32;
    let min_y = a.1.min(b.1).min(c.1).floor().max(0.0) as u32;
    let max_x = a.0.max(b.0).max(c.0).ceil().clamp(0.0, canvas.width as f64) as u32;
    let max_y =
        a.1.max(b.1)
            .max(c.1)
            .ceil()
            .clamp(0.0, canvas.height as f64) as u32;

    let edge = |p0: (f64, f64), p1: (f64, f64), pt: (f64, f64)| -> f64 {
        (pt.0 - p0.0) * (p1.1 - p0.1) - (pt.1 - p0.1) * (p1.0 - p0.0)
    };
    let area = edge(a, b, c);
    if area.abs() < 1e-6 {
        return;
    }

    for py in min_y..max_y {
        let y = py as f64 + 0.5;
        for px in min_x..max_x {
            let x = px as f64 + 0.5;
            let w0 = edge(b, c, (x, y));
            let w1 = edge(c, a, (x, y));
            let w2 = edge(a, b, (x, y));
            let inside = if area > 0.0 {
                w0 >= 0.0 && w1 >= 0.0 && w2 >= 0.0
            } else {
                w0 <= 0.0 && w1 <= 0.0 && w2 <= 0.0
            };
            if inside {
                canvas.blend_pixel(px, py, rgba);
            }
        }
    }
}

fn apply_mosaic(canvas: &mut RgbaImage, x: f64, y: f64, w: f64, h: f64, block_size: u32) {
    let x0 = x.min(x + w).floor().max(0.0) as u32;
    let y0 = y.min(y + h).floor().max(0.0) as u32;
    let x1 = x.max(x + w).ceil().clamp(0.0, canvas.width as f64) as u32;
    let y1 = y.max(y + h).ceil().clamp(0.0, canvas.height as f64) as u32;

    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let step = block_size.max(2);
    let mut by = y0;
    while by < y1 {
        let block_y1 = (by + step).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let block_x1 = (bx + step).min(x1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for py in by..block_y1 {
                for px in bx..block_x1 {
                    if let Some(p) = canvas.get_pixel(px, py) {
                        for c in 0..4 {
                            sum[c] += p[c] as u64;
                        }
                        count += 1;
                    }
                }
            }
            if let Some(r) = sum[0].checked_div(count) {
                let avg = [
                    r as u8,
                    (sum[1].checked_div(count).unwrap_or(0)) as u8,
                    (sum[2].checked_div(count).unwrap_or(0)) as u8,
                    (sum[3].checked_div(count).unwrap_or(0)) as u8,
                ];
                for py in by..block_y1 {
                    for px in bx..block_x1 {
                        canvas.set_pixel(px, py, avg);
                    }
                }
            }
            bx += step;
        }
        by += step;
    }
}

fn apply_box_blur(canvas: &mut RgbaImage, x: f64, y: f64, w: f64, h: f64, radius: u32) {
    let x0 = x.min(x + w).floor().max(0.0) as u32;
    let y0 = y.min(y + h).floor().max(0.0) as u32;
    let x1 = x.max(x + w).ceil().clamp(0.0, canvas.width as f64) as u32;
    let y1 = y.max(y + h).ceil().clamp(0.0, canvas.height as f64) as u32;
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    let r = radius as isize;
    let mut temp = vec![[0u8; 4]; rw * rh];

    // Horizontal pass
    for row in 0..rh {
        let py = y0 + row as u32;
        for col in 0..rw {
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for dx in -r..=r {
                let nx = (col as isize + dx).clamp(0, rw as isize - 1) as u32;
                if let Some(p) = canvas.get_pixel(x0 + nx, py) {
                    for c in 0..4 {
                        sum[c] += p[c] as u64;
                    }
                    count += 1;
                }
            }
            if let Some(avg_r) = sum[0].checked_div(count) {
                temp[row * rw + col] = [
                    avg_r as u8,
                    sum[1].checked_div(count).unwrap_or(0) as u8,
                    sum[2].checked_div(count).unwrap_or(0) as u8,
                    sum[3].checked_div(count).unwrap_or(0) as u8,
                ];
            }
        }
    }

    // Vertical pass
    for row in 0..rh {
        let py = y0 + row as u32;
        for col in 0..rw {
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for dy in -r..=r {
                let ny = (row as isize + dy).clamp(0, rh as isize - 1) as usize;
                let p = temp[ny * rw + col];
                for c in 0..4 {
                    sum[c] += p[c] as u64;
                }
                count += 1;
            }
            if let Some(avg_r) = sum[0].checked_div(count) {
                canvas.set_pixel(
                    x0 + col as u32,
                    py,
                    [
                        avg_r as u8,
                        sum[1].checked_div(count).unwrap_or(0) as u8,
                        sum[2].checked_div(count).unwrap_or(0) as u8,
                        sum[3].checked_div(count).unwrap_or(0) as u8,
                    ],
                );
            }
        }
    }
}

fn apply_spotlight(
    canvas: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    ellipse: bool,
    dim_opacity: f64,
) {
    let left = x.min(x + w);
    let top = y.min(y + h);
    let right = x.max(x + w);
    let bottom = y.max(y + h);
    let cx = (left + right) * 0.5;
    let cy = (top + bottom) * 0.5;
    let rx = ((right - left) * 0.5).max(1.0);
    let ry = ((bottom - top) * 0.5).max(1.0);
    let dim_alpha = (dim_opacity.clamp(0.05, 0.92) * 255.0).round() as u8;
    let dim_rgba = [0, 0, 0, dim_alpha];

    for py in 0..canvas.height {
        let fy = py as f64 + 0.5;
        for px in 0..canvas.width {
            let fx = px as f64 + 0.5;
            let inside = if ellipse {
                let nx = (fx - cx) / rx;
                let ny = (fy - cy) / ry;
                nx * nx + ny * ny <= 1.0
            } else {
                fx >= left && fx <= right && fy >= top && fy <= bottom
            };
            if !inside {
                canvas.blend_pixel(px, py, dim_rgba);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_magnifier(
    canvas: &mut RgbaImage,
    src_x: f64,
    src_y: f64,
    dst_x: f64,
    dst_y: f64,
    radius: f64,
    zoom: f64,
    border_rgba: [u8; 4],
) {
    let r = radius.clamp(16.0, 400.0);
    let z = zoom.clamp(1.0, 32.0);
    let snapshot = canvas.clone();

    let x0 = (dst_x - r - 1.0).floor().max(0.0) as u32;
    let y0 = (dst_y - r - 1.0).floor().max(0.0) as u32;
    let x1 = (dst_x + r + 1.0).ceil().clamp(0.0, canvas.width as f64) as u32;
    let y1 = (dst_y + r + 1.0).ceil().clamp(0.0, canvas.height as f64) as u32;

    for py in y0..y1 {
        let dy = (py as f64 + 0.5) - dst_y;
        for px in x0..x1 {
            let dx = (px as f64 + 0.5) - dst_x;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= r {
                let sx = (src_x + dx / z).round() as i64;
                let sy = (src_y + dy / z).round() as i64;
                if sx >= 0
                    && sy >= 0
                    && (sx as u32) < snapshot.width
                    && (sy as u32) < snapshot.height
                {
                    if let Some(p) = snapshot.get_pixel(sx as u32, sy as u32) {
                        canvas.set_pixel(px, py, p);
                    }
                }
            }
        }
    }
    stroke_circle(canvas, dst_x, dst_y, r, 3.0, border_rgba);
    stroke_circle(canvas, dst_x, dst_y, r + 2.0, 1.5, [255, 255, 255, 220]);
}

fn apply_watermark(
    canvas: &mut RgbaImage,
    text: &str,
    font_size: f64,
    angle_deg: f64,
    tile: bool,
    rgba: [u8; 4],
) {
    if text.trim().is_empty() {
        return;
    }
    let size = font_size.clamp(1.0, 512.0);
    let wm_alpha = ((rgba[3] as f64) * 0.35).round().clamp(12.0, 180.0) as u8;
    let color = [rgba[0], rgba[1], rgba[2], wm_alpha];

    if !tile {
        let est_w = (text.chars().count() as f64) * size * 0.65;
        let x = (canvas.width as f64 - est_w - 20.0).max(16.0);
        let y = (canvas.height as f64 - size * 1.5 - 16.0).max(16.0);
        draw_text(canvas, x, y, text, size, color);
        return;
    }

    // Render one text stamp to a small buffer, then blit rotated tiles across the canvas.
    let stamp_w = ((text.chars().count() as f64 * size * 0.85) + size * 2.0)
        .ceil()
        .clamp(64.0, 1024.0) as u32;
    let stamp_h = (size * 2.0).ceil().clamp(28.0, 256.0) as u32;
    let mut stamp = RgbaImage::new_transparent(stamp_w, stamp_h);
    draw_centered_text(
        &mut stamp,
        stamp_w as f64 * 0.5,
        stamp_h as f64 * 0.5,
        text,
        size,
        color,
    );

    let rad = angle_deg.to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let step_x = (stamp_w as f64 * 1.35).max(140.0) as i32;
    let step_y = (stamp_h as f64 * 2.4).max(110.0) as i32;

    let mut cy = 0i32;
    let mut row_idx = 0i32;
    while cy < canvas.height as i32 + step_y {
        let x_offset = if row_idx % 2 == 0 { 0 } else { step_x / 2 };
        let mut cx = -x_offset;
        while cx < canvas.width as i32 + step_x {
            blit_rotated_stamp(canvas, &stamp, cx as f64, cy as f64, cos_a, sin_a);
            cx += step_x;
        }
        cy += step_y;
        row_idx += 1;
    }
}

fn blit_rotated_stamp(
    canvas: &mut RgbaImage,
    stamp: &RgbaImage,
    cx: f64,
    cy: f64,
    cos_a: f64,
    sin_a: f64,
) {
    let hw = stamp.width as f64 * 0.5;
    let hh = stamp.height as f64 * 0.5;
    let bound = (hw * hw + hh * hh).sqrt().ceil();
    let x0 = (cx - bound).floor().max(0.0) as u32;
    let y0 = (cy - bound).floor().max(0.0) as u32;
    let x1 = (cx + bound).ceil().clamp(0.0, canvas.width as f64) as u32;
    let y1 = (cy + bound).ceil().clamp(0.0, canvas.height as f64) as u32;

    for py in y0..y1 {
        let dy = py as f64 - cy;
        for px in x0..x1 {
            let dx = px as f64 - cx;
            let sx = (dx * cos_a + dy * sin_a + hw).round() as i32;
            let sy = (-dx * sin_a + dy * cos_a + hh).round() as i32;
            if sx >= 0 && sy >= 0 && (sx as u32) < stamp.width && (sy as u32) < stamp.height {
                if let Some(p) = stamp.get_pixel(sx as u32, sy as u32) {
                    if p[3] > 0 {
                        canvas.blend_pixel(px, py, p);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_text_mark(
    canvas: &mut RgbaImage,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    style: TextMarkStyle,
    stroke_width: f64,
    rgba: [u8; 4],
) {
    let left = x.min(x + w);
    let top = y.min(y + h);
    let rw = w.abs();
    let rh = h.abs().max(4.0);
    let thickness = stroke_width.max(2.0);

    match style {
        TextMarkStyle::Highlight => {
            let a = ((rgba[3] as f64) * 0.36).round().clamp(16.0, 200.0) as u8;
            fill_rect(canvas, left, top, rw, rh, [rgba[0], rgba[1], rgba[2], a]);
        }
        TextMarkStyle::Underline => {
            let ly = top + rh;
            draw_thick_segment(canvas, left, ly, left + rw, ly, thickness, rgba);
        }
        TextMarkStyle::Strikethrough => {
            let ly = top + rh * 0.5;
            draw_thick_segment(canvas, left, ly, left + rw, ly, thickness, rgba);
        }
        TextMarkStyle::WavyUnderline => {
            let base_y = top + rh;
            let amp = (thickness * 1.1).clamp(2.0, 5.0);
            let period = (amp * 3.2).max(6.0);
            let steps = (rw / 2.0).ceil().max(2.0) as usize;
            let mut pts = Vec::with_capacity(steps + 1);
            for i in 0..=steps {
                let dx = (i as f64 / steps as f64) * rw;
                let wy = base_y + (dx / period * std::f64::consts::TAU).sin() * amp;
                pts.push(PointF64::new(left + dx, wy));
            }
            draw_polyline(canvas, &pts, thickness * 0.85, rgba, false);
        }
    }
}

fn blit_inpaint_patch(canvas: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, pixels: &[u8]) {
    if pixels.len() != (w as usize) * (h as usize) * 4 {
        return;
    }
    for py in 0..h {
        let dy = y + py;
        if dy >= canvas.height {
            break;
        }
        for px in 0..w {
            let dx = x + px;
            if dx >= canvas.width {
                break;
            }
            let idx = ((py * w + px) * 4) as usize;
            let rgba = [
                pixels[idx],
                pixels[idx + 1],
                pixels[idx + 2],
                pixels[idx + 3],
            ];
            if rgba[3] > 0 {
                canvas.blend_pixel(dx, dy, rgba);
            }
        }
    }
}

#[inline]
fn point_segment_distance(
    px: f64,
    py: f64,
    x1: f64,
    y1: f64,
    vx: f64,
    vy: f64,
    len_sq: f64,
) -> f64 {
    if len_sq < 1e-9 {
        return ((px - x1).powi(2) + (py - y1).powi(2)).sqrt();
    }
    let t = (((px - x1) * vx + (py - y1) * vy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x1 + t * vx;
    let proj_y = y1 + t * vy;
    ((px - proj_x).powi(2) + (py - proj_y).powi(2)).sqrt()
}

fn system_font() -> Option<&'static Font> {
    static FONT: OnceLock<Option<Font>> = OnceLock::new();
    FONT.get_or_init(load_system_font).as_ref()
}

fn load_system_font() -> Option<Font> {
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        &[
            r"C:\Windows\Fonts\msyh.ttc",
            r"C:\Windows\Fonts\simhei.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/PingFang.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/Helvetica.ttc",
            "/Library/Fonts/Arial.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        ]
    };

    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                return Some(font);
            }
        }
    }
    None
}

fn draw_centered_text(
    canvas: &mut RgbaImage,
    cx: f64,
    cy: f64,
    text: &str,
    font_size: f64,
    rgba: [u8; 4],
) {
    if let Some(font) = system_font() {
        let px_size = font_size as f32;
        let glyphs: Vec<_> = text.chars().map(|ch| font.rasterize(ch, px_size)).collect();
        let total_w: f32 = glyphs.iter().map(|(m, _)| m.advance_width).sum();
        let max_h = glyphs
            .iter()
            .map(|(m, _)| m.height as f32)
            .fold(0.0f32, f32::max);
        let mut pen_x = cx as f32 - total_w * 0.5;
        let baseline_y = cy as f32 + max_h * 0.42;

        for (metrics, bitmap) in glyphs {
            let gx = (pen_x + metrics.xmin as f32).round() as i32;
            let gy = (baseline_y - metrics.height as f32 - metrics.ymin as f32).round() as i32;
            blit_glyph_alpha(canvas, gx, gy, metrics.width, metrics.height, &bitmap, rgba);
            pen_x += metrics.advance_width;
        }
    } else {
        let scale = (font_size / 8.0).round().max(1.0) as i32;
        let total_w = (text.chars().count() as i32) * (6 * scale);
        let start_x = cx.round() as i32 - total_w / 2;
        let start_y = cy.round() as i32 - (7 * scale) / 2;
        draw_bitmap_ascii(canvas, start_x, start_y, text, scale, rgba);
    }
}

fn draw_text(canvas: &mut RgbaImage, x: f64, y: f64, text: &str, font_size: f64, rgba: [u8; 4]) {
    if let Some(font) = system_font() {
        let px_size = font_size as f32;
        let line_height = px_size * 1.28;
        let mut cursor_y = y as f32 + px_size;

        for line in text.lines() {
            let mut pen_x = x as f32;
            for ch in line.chars() {
                let (metrics, bitmap) = font.rasterize(ch, px_size);
                let gx = (pen_x + metrics.xmin as f32).round() as i32;
                let gy = (cursor_y - metrics.height as f32 - metrics.ymin as f32).round() as i32;
                blit_glyph_alpha(canvas, gx, gy, metrics.width, metrics.height, &bitmap, rgba);
                pen_x += metrics.advance_width;
            }
            cursor_y += line_height;
        }
    } else {
        let scale = (font_size / 8.0).round().max(1.0) as i32;
        draw_bitmap_ascii(
            canvas,
            x.round() as i32,
            y.round() as i32,
            text,
            scale,
            rgba,
        );
    }
}

fn blit_glyph_alpha(
    canvas: &mut RgbaImage,
    gx: i32,
    gy: i32,
    w: usize,
    h: usize,
    bitmap: &[u8],
    rgba: [u8; 4],
) {
    for row in 0..h {
        let py = gy + row as i32;
        if py < 0 || py >= canvas.height as i32 {
            continue;
        }
        for col in 0..w {
            let px = gx + col as i32;
            if px < 0 || px >= canvas.width as i32 {
                continue;
            }
            let cov = bitmap[row * w + col];
            if cov > 0 {
                let a = ((rgba[3] as u16 * cov as u16) / 255) as u8;
                canvas.blend_pixel(px as u32, py as u32, [rgba[0], rgba[1], rgba[2], a]);
            }
        }
    }
}

/// Fallback 5x7 bitmap renderer used only when no system font file can be opened.
fn draw_bitmap_ascii(
    canvas: &mut RgbaImage,
    start_x: i32,
    start_y: i32,
    text: &str,
    scale: i32,
    rgba: [u8; 4],
) {
    let mut cx = start_x;
    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            let px = cx + rx * scale + sx;
                            let py = start_y + (ry as i32) * scale + sy;
                            if px >= 0
                                && py >= 0
                                && (px as u32) < canvas.width
                                && (py as u32) < canvas.height
                            {
                                canvas.blend_pixel(px as u32, py as u32, rgba);
                            }
                        }
                    }
                }
            }
        }
        cx += 6 * scale;
    }
}

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        ' ' => [0; 7],
        _ => [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F],
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rectangle_strokes_are_clipped_without_shifting_any_edge() {
        let mut image = RgbaImage::new_transparent(20, 12);
        stroke_rect(&mut image, 0.0, 0.0, 20.0, 12.0, 3.0, [255, 0, 0, 255]);
        for y in 0..12 {
            for x in 0..20 {
                let dx = x.min(19 - x);
                let dy = y.min(11 - y);
                let expected = match (dx, dy) {
                    (0, _) | (_, 0) => 255,
                    (1, 1) => 191,
                    (1, _) | (_, 1) => 128,
                    _ => 0,
                };
                assert_eq!(image.get_pixel(x, y).unwrap()[3], expected, "({x},{y})");
            }
        }
    }

    #[test]
    fn tapered_arrows_widen_towards_the_head_and_render_short_drags() {
        let mut image = super::RgbaImage::new_transparent(240, 100);
        super::draw_arrow(&mut image, 20.0, 50.0, 220.0, 50.0, 10.0, [255, 0, 0, 255]);
        let thickness = |x| {
            (0..100)
                .filter(|y| image.get_pixel(x, *y).unwrap()[3] > 0)
                .count()
        };
        assert!(thickness(180) > thickness(140));
        assert!(thickness(140) > thickness(30));
        for length in [0.0, 0.5, 2.0, 10.0, 20.0] {
            super::draw_arrow(
                &mut image,
                20.0,
                20.0,
                20.0 + length,
                20.0,
                100.0,
                [255, 0, 0, 255],
            );
        }
    }

    #[test]
    fn magnifier_export_uses_the_requested_zoom_including_above_eight() {
        let mut source = super::RgbaImage::new_transparent(200, 100);
        for y in 0..100 {
            for x in 0..200 {
                source.set_pixel(x, y, [x as u8, y as u8, 0, 255]);
            }
        }
        for zoom in [1.0, 2.0, 4.0, 16.0, 32.0] {
            let mut image = source.clone();
            super::apply_magnifier(
                &mut image,
                50.0,
                50.0,
                150.0,
                50.0,
                25.0,
                zoom,
                [255, 0, 0, 255],
            );
            let sample_x = (50.0 + 12.5 / zoom).round() as u32;
            let sample_y = (50.0 + 0.5 / zoom).round() as u32;
            assert_eq!(
                image.get_pixel(162, 50),
                source.get_pixel(sample_x, sample_y)
            );
        }
    }

    use super::*;
    use crate::annotation::RgbaColor;
    use crate::geometry::LogicalRect;

    #[test]
    fn compositor_preserves_immutable_source_and_applies_mosaic_and_rect() {
        let mut src = RgbaImage::new_filled(40, 40, [255, 255, 255, 255]);
        // Paint checkerboard in top-left 10x10
        for y in 0..10 {
            for x in 0..10 {
                let c = if (x + y) % 2 == 0 {
                    [0, 0, 0, 255]
                } else {
                    [200, 200, 200, 255]
                };
                src.set_pixel(x, y, c);
            }
        }
        let doc = ImageDocument::new(
            src.clone(),
            LogicalRect::new(0.0, 0.0, 40.0, 40.0),
            1.0,
            vec![
                AnnotationObject::new(
                    RgbaColor::rgb(0, 0, 0),
                    1.0,
                    1.0,
                    AnnotationKind::Mosaic {
                        x: 0.0,
                        y: 0.0,
                        width: 10.0,
                        height: 10.0,
                        block_size: 10,
                    },
                ),
                AnnotationObject::new(
                    RgbaColor::rgb(255, 0, 0),
                    2.0,
                    1.0,
                    AnnotationKind::Rect {
                        x: 20.0,
                        y: 20.0,
                        width: 12.0,
                        height: 12.0,
                        filled: true,
                    },
                ),
            ],
        );

        let out = composite_document(&doc);
        // Original source pixels remain immutable
        assert_eq!(doc.source.get_pixel(0, 0), Some([0, 0, 0, 255]));
        // Mosaic averaged black (0) & gray (200) -> ~100
        assert_eq!(out.get_pixel(0, 0), Some([100, 100, 100, 255]));
        assert_eq!(out.get_pixel(9, 9), Some([100, 100, 100, 255]));
        // Filled red rect
        assert_eq!(out.get_pixel(25, 25), Some([255, 0, 0, 255]));
        // Untouched white background
        assert_eq!(out.get_pixel(39, 39), Some([255, 255, 255, 255]));
    }

    #[test]
    fn compositor_renders_spotlight_blur_text_mark_and_inpaint_patch() {
        let src = RgbaImage::new_filled(60, 60, [200, 200, 200, 255]);
        let patch_pixels = RgbaImage::new_filled(8, 8, [10, 220, 40, 255]).pixels;
        let doc = ImageDocument::new(
            src,
            LogicalRect::new(0.0, 0.0, 60.0, 60.0),
            1.0,
            vec![
                AnnotationObject::new(
                    RgbaColor::rgb(0, 0, 0),
                    1.0,
                    1.0,
                    AnnotationKind::Spotlight {
                        x: 20.0,
                        y: 20.0,
                        width: 20.0,
                        height: 20.0,
                        ellipse: false,
                        dim_opacity: 0.5,
                    },
                ),
                AnnotationObject::new(
                    RgbaColor::rgb(255, 220, 0),
                    2.0,
                    1.0,
                    AnnotationKind::TextMark {
                        x: 22.0,
                        y: 22.0,
                        width: 14.0,
                        height: 8.0,
                        style: TextMarkStyle::Highlight,
                    },
                ),
                AnnotationObject::new(
                    RgbaColor::rgb(0, 0, 0),
                    1.0,
                    1.0,
                    AnnotationKind::InpaintPatch {
                        x: 45,
                        y: 45,
                        width: 8,
                        height: 8,
                        pixels: patch_pixels,
                    },
                ),
            ],
        );

        let out = composite_document(&doc);
        // Outside spotlight is dimmed (~100 instead of 200)
        assert!(out.get_pixel(2, 2).unwrap()[0] < 120);
        // Inside spotlight outside text mark stays full 200
        assert_eq!(out.get_pixel(38, 38), Some([200, 200, 200, 255]));
        // Inpaint patch applied at (48, 48)
        assert_eq!(out.get_pixel(48, 48), Some([10, 220, 40, 255]));
    }
}
