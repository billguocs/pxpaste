use iced::widget::canvas;
use iced::{Color, Point, Rectangle, Size};
use pxpaste_core::annotation::{AnnotationKind, AnnotationObject, RgbaColor};
use pxpaste_core::document::MonitorSnapshot;
use pxpaste_core::geometry::{sample_pixel_at_logical_point, PointF64, SelectionCanvas};

#[cfg(test)]
mod tests {
    use super::*;
    use pxpaste_core::geometry::LogicalRect;

    #[test]
    fn annotation_preview_uses_selection_origin_at_different_dpi_scales() {
        let renderer = iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(16.0));
        for scale in [1.0, 1.25, 2.0] {
            let mut frame = canvas::Frame::new(&renderer, Size::new(1600.0, 1000.0));
            let selection = LogicalRect::new(-300.0, 100.0, 400.0, 200.0);
            let local = Rectangle::new(Point::new(700.0, 500.0), Size::new(400.0, 200.0));
            let annotation = AnnotationObject::new(
                PALETTE[0],
                2.0,
                1.0,
                AnnotationKind::Rect {
                    x: 20.0 * scale,
                    y: 30.0 * scale,
                    width: 80.0 * scale,
                    height: 60.0 * scale,
                    filled: false,
                },
            );
            draw_annotations_preview(
                &mut frame,
                &[],
                SelectionCanvas {
                    bounds: selection,
                    width: (400.0 * scale) as u32,
                    height: (200.0 * scale) as u32,
                },
                local,
                &[annotation],
            );
            let iced_tiny_skia::geometry::Geometry::Live { primitives, .. } = frame.into_geometry()
            else {
                panic!("expected uncached preview geometry");
            };
            assert_eq!(primitives.len(), 1);
            assert_eq!(
                primitives[0].visible_bounds(),
                Rectangle::new(Point::new(720.0, 530.0), Size::new(80.0, 60.0),)
            );
        }
    }

    #[test]
    fn preview_and_copy_share_the_bottom_right_corner() {
        use pxpaste_core::{compositor::composite_with_annotations, document::RgbaImage};
        let renderer = iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(16.0));
        let doc = SelectionCanvas {
            bounds: LogicalRect::new(-320.0, 24.0, 320.0, 160.0),
            width: 400,
            height: 200,
        };
        let start = doc.to_pixel(PointF64::new(-40.0, 144.0));
        let end = doc.to_pixel(PointF64::new(0.0, 184.0));
        let annotations = [AnnotationObject::new(
            PALETTE[0],
            2.0,
            1.0,
            AnnotationKind::Rect {
                x: start.x,
                y: start.y,
                width: end.x - start.x,
                height: end.y - start.y,
                filled: false,
            },
        )];
        let mut frame = canvas::Frame::new(&renderer, Size::new(800.0, 600.0));
        let local = Rectangle::new(Point::new(80.0, 64.0), Size::new(320.0, 160.0));
        draw_annotations_preview(&mut frame, &[], doc, local, &annotations);
        let iced_tiny_skia::geometry::Geometry::Live { primitives, .. } = frame.into_geometry()
        else {
            panic!("expected preview")
        };
        assert_eq!(
            primitives[0].visible_bounds(),
            Rectangle::new(Point::new(360.0, 184.0), Size::new(40.0, 40.0))
        );
        let copy = composite_with_annotations(
            &RgbaImage::new_transparent(doc.width, doc.height),
            &annotations,
        );
        for (x, y, alpha) in [
            (350, 175, 255),
            (399, 175, 255),
            (398, 175, 0),
            (375, 199, 255),
            (375, 198, 0),
        ] {
            assert_eq!(copy.get_pixel(x, y).unwrap()[3], alpha);
        }
    }

    #[test]
    fn every_toolbar_annotation_draws_inside_an_offset_selection() {
        use crate::overlay::{begin_draft_annotation, update_draft_annotation, OverlayTool};

        let renderer = iced_tiny_skia::Renderer::new(iced::Font::DEFAULT, iced::Pixels(16.0));
        let local = Rectangle::new(Point::new(700.0, 500.0), Size::new(400.0, 200.0));
        let start = PointF64::new(40.0, 40.0);
        let end = PointF64::new(120.0, 100.0);
        let mut annotations = Vec::new();
        for tool in [
            OverlayTool::Rect,
            OverlayTool::Ellipse,
            OverlayTool::Arrow,
            OverlayTool::Highlighter,
            OverlayTool::Mosaic,
            OverlayTool::Blur,
            OverlayTool::Spotlight,
            OverlayTool::Magnifier,
        ] {
            let mut annotation = begin_draft_annotation(tool, start, PALETTE[0], 3.0).unwrap();
            update_draft_annotation(&mut annotation, start, end);
            annotations.push(annotation);
        }
        for kind in [
            AnnotationKind::StepNumber {
                x: 40.0,
                y: 40.0,
                number: 1,
                radius: 15.0,
            },
            AnnotationKind::Text {
                x: 40.0,
                y: 40.0,
                content: "Test".into(),
                font_size: 18.0,
            },
            AnnotationKind::Watermark {
                text: "Test".into(),
                font_size: 22.0,
                angle_deg: -28.0,
                tile: true,
            },
        ] {
            annotations.push(AnnotationObject::new(PALETTE[0], 3.0, 1.0, kind));
        }
        for annotation in annotations {
            let mut frame = canvas::Frame::new(&renderer, Size::new(1600.0, 1000.0));
            draw_annotations_preview(
                &mut frame,
                &[],
                SelectionCanvas {
                    bounds: LogicalRect::new(-300.0, 100.0, 400.0, 200.0),
                    width: 400,
                    height: 200,
                },
                local,
                std::slice::from_ref(&annotation),
            );
            let iced_tiny_skia::geometry::Geometry::Live {
                primitives, text, ..
            } = frame.into_geometry()
            else {
                panic!("expected uncached preview geometry");
            };
            assert!(
                primitives
                    .iter()
                    .any(|p| p.visible_bounds().intersects(&local))
                    || text
                        .iter()
                        .filter_map(|t| t.visible_bounds())
                        .any(|b| b.intersects(&local)),
                "annotation was rendered outside the selection: {:?}",
                annotation.kind
            );
        }
    }
}

pub const PALETTE: [RgbaColor; 8] = [
    RgbaColor::rgb(239, 68, 68),   // Red
    RgbaColor::rgb(245, 158, 11),  // Amber
    RgbaColor::rgb(34, 197, 94),   // Green
    RgbaColor::rgb(59, 130, 246),  // Blue
    RgbaColor::rgb(168, 85, 247),  // Purple
    RgbaColor::rgb(236, 72, 153),  // Pink
    RgbaColor::rgb(255, 255, 255), // White
    RgbaColor::rgb(17, 24, 39),    // Charcoal
];

pub fn rgba_to_iced(c: RgbaColor, opacity: f64) -> Color {
    let a = ((c.a as f64 / 255.0) * opacity.clamp(0.0, 1.0)) as f32;
    Color::from_rgba8(c.r, c.g, c.b, a)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleId {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

pub fn selection_handles(local_sel: Rectangle) -> [(HandleId, Point); 8] {
    let x = local_sel.x;
    let y = local_sel.y;
    let w = local_sel.width;
    let h = local_sel.height;
    [
        (HandleId::Nw, Point::new(x, y)),
        (HandleId::N, Point::new(x + w * 0.5, y)),
        (HandleId::Ne, Point::new(x + w, y)),
        (HandleId::E, Point::new(x + w, y + h * 0.5)),
        (HandleId::Se, Point::new(x + w, y + h)),
        (HandleId::S, Point::new(x + w * 0.5, y + h)),
        (HandleId::Sw, Point::new(x, y + h)),
        (HandleId::W, Point::new(x, y + h * 0.5)),
    ]
}

pub fn hit_test_handle(local_sel: Rectangle, pos: Point) -> Option<HandleId> {
    for (id, pt) in selection_handles(local_sel) {
        if (pos.x - pt.x).hypot(pos.y - pt.y) <= 8.5 {
            return Some(id);
        }
    }
    None
}

pub fn draw_selection_handles(frame: &mut canvas::Frame, local_sel: Rectangle) {
    let stroke = canvas::Stroke::default()
        .with_color(Color::from_rgb8(37, 99, 235))
        .with_width(1.6);
    for (_, pt) in selection_handles(local_sel) {
        let circle = canvas::Path::circle(pt, 4.5);
        frame.fill(&circle, Color::WHITE);
        frame.stroke(&circle, stroke);
    }
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> canvas::Path {
    const SEGMENTS: usize = 48;
    canvas::Path::new(|b| {
        for i in 0..=SEGMENTS {
            let theta = (i as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
            let px = cx + rx * theta.cos();
            let py = cy + ry * theta.sin();
            if i == 0 {
                b.move_to(Point::new(px, py));
            } else {
                b.line_to(Point::new(px, py));
            }
        }
        b.close();
    })
}

/// Renders committed + draft annotations clipped inside the local selection rectangle.
pub fn draw_annotations_preview<'a, Renderer: iced::advanced::graphics::geometry::Renderer>(
    frame: &mut canvas::Frame<Renderer>,
    snapshots: &[MonitorSnapshot],
    doc: SelectionCanvas,
    local_sel: Rectangle,
    annotations: impl IntoIterator<Item = &'a AnnotationObject>,
) {
    if local_sel.width < 1.0 || local_sel.height < 1.0 {
        return;
    }

    let doc_w = doc.width as f64;
    let doc_h = doc.height as f64;
    let sx = local_sel.width as f64 / doc_w;
    let sy = local_sel.height as f64 / doc_h;
    let s_avg = (sx + sy) * 0.5;

    let doc_to_local =
        |dx: f64, dy: f64| -> Point { Point::new((dx * sx) as f32, (dy * sy) as f32) };
    let doc_to_logical = |dx: f64, dy: f64| -> PointF64 {
        PointF64::new(
            doc.bounds.x + dx * doc.bounds.width / doc_w,
            doc.bounds.y + dy * doc.bounds.height / doc_h,
        )
    };

    frame.with_clip(local_sel, |clipped| {
        // Clipping sets the clip rectangle in canvas coordinates; it does not
        // move the drawing origin. Annotation coordinates are selection-local.
        clipped.translate(iced::Vector::new(local_sel.x, local_sel.y));
        for obj in annotations {
            if !obj.visible {
                continue;
            }
            let color = rgba_to_iced(obj.color, obj.opacity);
            let sw = (obj.stroke_width.max(1.0) * s_avg) as f32;

            match &obj.kind {
                AnnotationKind::Rect {
                    x,
                    y,
                    width,
                    height,
                    filled,
                } => {
                    let tl = doc_to_local(*x, *y);
                    let sz = Size::new(
                        (*width * sx).max(1.0) as f32,
                        (*height * sy).max(1.0) as f32,
                    );
                    if *filled {
                        clipped.fill_rectangle(tl, sz, color);
                    } else {
                        clipped.stroke_rectangle(
                            tl,
                            sz,
                            canvas::Stroke::default().with_color(color).with_width(sw),
                        );
                    }
                }
                AnnotationKind::Ellipse {
                    x,
                    y,
                    width,
                    height,
                    filled,
                } => {
                    let cx = ((*x + *width * 0.5) * sx) as f32;
                    let cy = ((*y + *height * 0.5) * sy) as f32;
                    let rx = ((*width * 0.5).abs() * sx).max(1.0) as f32;
                    let ry = ((*height * 0.5).abs() * sy).max(1.0) as f32;
                    let path = ellipse_path(cx, cy, rx, ry);
                    if *filled {
                        clipped.fill(&path, color);
                    } else {
                        clipped.stroke(
                            &path,
                            canvas::Stroke::default().with_color(color).with_width(sw),
                        );
                    }
                }
                AnnotationKind::Line { x1, y1, x2, y2 } => {
                    let p1 = doc_to_local(*x1, *y1);
                    let p2 = doc_to_local(*x2, *y2);
                    let path = canvas::Path::line(p1, p2);
                    clipped.stroke(
                        &path,
                        canvas::Stroke::default()
                            .with_color(color)
                            .with_width(sw)
                            .with_line_cap(canvas::LineCap::Round),
                    );
                }
                AnnotationKind::Arrow { x1, y1, x2, y2, .. } => {
                    let Some(points) = pxpaste_core::annotation::tapered_arrow_points(
                        PointF64::new(*x1, *y1),
                        PointF64::new(*x2, *y2),
                        obj.stroke_width,
                    ) else {
                        continue;
                    };
                    let arrow = canvas::Path::new(|b| {
                        b.move_to(doc_to_local(points[0].x, points[0].y));
                        for point in &points[1..] {
                            b.line_to(doc_to_local(point.x, point.y));
                        }
                        b.close();
                    });
                    clipped.fill(&arrow, color);
                }
                AnnotationKind::Freehand {
                    points,
                    highlighter,
                } => {
                    if points.len() < 2 {
                        continue;
                    }
                    let stroke_color = if *highlighter {
                        rgba_to_iced(obj.color, obj.opacity * 0.38)
                    } else {
                        color
                    };
                    let path = canvas::Path::new(|b| {
                        for (i, pt) in points.iter().enumerate() {
                            let lp = doc_to_local(pt.x, pt.y);
                            if i == 0 {
                                b.move_to(lp);
                            } else {
                                b.line_to(lp);
                            }
                        }
                    });
                    clipped.stroke(
                        &path,
                        canvas::Stroke::default()
                            .with_color(stroke_color)
                            .with_width(sw)
                            .with_line_cap(canvas::LineCap::Round)
                            .with_line_join(canvas::LineJoin::Round),
                    );
                }
                AnnotationKind::Mosaic {
                    x,
                    y,
                    width,
                    height,
                    block_size,
                } => {
                    let bs = (*block_size as f64).max(2.0);
                    let cols = ((*width / bs).ceil() as usize).clamp(1, 64);
                    let rows = ((*height / bs).ceil() as usize).clamp(1, 64);
                    let step_x = *width / cols as f64;
                    let step_y = *height / rows as f64;
                    for ry in 0..rows {
                        for cx in 0..cols {
                            let sample_doc_x = *x + (cx as f64 + 0.5) * step_x;
                            let sample_doc_y = *y + (ry as f64 + 0.5) * step_y;
                            let log_pt = doc_to_logical(sample_doc_x, sample_doc_y);
                            let fill_col = sample_pixel_at_logical_point(snapshots, log_pt)
                                .map(|p| Color::from_rgb8(p.r, p.g, p.b))
                                .unwrap_or(Color::from_rgb8(96, 108, 128));
                            let cell_tl =
                                doc_to_local(*x + cx as f64 * step_x, *y + ry as f64 * step_y);
                            let cell_sz = Size::new(
                                ((step_x * sx).ceil() as f32).max(1.0),
                                ((step_y * sy).ceil() as f32).max(1.0),
                            );
                            clipped.fill_rectangle(cell_tl, cell_sz, fill_col);
                        }
                    }
                }
                AnnotationKind::Blur {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    // Soft translucent frosted block preview (exact Gaussian blur applied by compositor)
                    let cols = ((*width / 16.0).ceil() as usize).clamp(1, 36);
                    let rows = ((*height / 16.0).ceil() as usize).clamp(1, 36);
                    let step_x = *width / cols as f64;
                    let step_y = *height / rows as f64;
                    for ry in 0..rows {
                        for cx in 0..cols {
                            let log_pt = doc_to_logical(
                                *x + (cx as f64 + 0.5) * step_x,
                                *y + (ry as f64 + 0.5) * step_y,
                            );
                            let fill_col = sample_pixel_at_logical_point(snapshots, log_pt)
                                .map(|p| Color::from_rgba8(p.r, p.g, p.b, 0.85))
                                .unwrap_or(Color::from_rgba8(148, 163, 184, 0.75));
                            let cell_tl =
                                doc_to_local(*x + cx as f64 * step_x, *y + ry as f64 * step_y);
                            let cell_sz = Size::new(
                                ((step_x * sx).ceil() as f32).max(1.0),
                                ((step_y * sy).ceil() as f32).max(1.0),
                            );
                            clipped.fill_rectangle(cell_tl, cell_sz, fill_col);
                        }
                    }
                    let tl = doc_to_local(*x, *y);
                    clipped.stroke_rectangle(
                        tl,
                        Size::new((*width * sx) as f32, (*height * sy) as f32),
                        canvas::Stroke::default()
                            .with_color(Color::from_rgba8(226, 232, 240, 0.45))
                            .with_width(1.0),
                    );
                }
                AnnotationKind::Spotlight {
                    x,
                    y,
                    width,
                    height,
                    dim_opacity,
                    ..
                } => {
                    let dim =
                        Color::from_rgba(0.0, 0.0, 0.0, (*dim_opacity).clamp(0.1, 0.9) as f32);
                    let sl = doc_to_local(*x, *y);
                    let sw_l = (*width * sx).max(0.0) as f32;
                    let sh_l = (*height * sy).max(0.0) as f32;
                    let sx0 = sl.x.clamp(0.0, local_sel.width);
                    let sy0 = sl.y.clamp(0.0, local_sel.height);
                    let sx1 = (sl.x + sw_l).clamp(0.0, local_sel.width);
                    let sy1 = (sl.y + sh_l).clamp(0.0, local_sel.height);

                    if sy0 > 0.0 {
                        clipped.fill_rectangle(Point::ORIGIN, Size::new(local_sel.width, sy0), dim);
                    }
                    if sy1 < local_sel.height {
                        clipped.fill_rectangle(
                            Point::new(0.0, sy1),
                            Size::new(local_sel.width, local_sel.height - sy1),
                            dim,
                        );
                    }
                    if sx0 > 0.0 && sy1 > sy0 {
                        clipped.fill_rectangle(
                            Point::new(0.0, sy0),
                            Size::new(sx0, sy1 - sy0),
                            dim,
                        );
                    }
                    if sx1 < local_sel.width && sy1 > sy0 {
                        clipped.fill_rectangle(
                            Point::new(sx1, sy0),
                            Size::new(local_sel.width - sx1, sy1 - sy0),
                            dim,
                        );
                    }
                    clipped.stroke_rectangle(
                        Point::new(sx0, sy0),
                        Size::new((sx1 - sx0).max(1.0), (sy1 - sy0).max(1.0)),
                        canvas::Stroke::default().with_color(color).with_width(1.5),
                    );
                }
                AnnotationKind::Magnifier {
                    src_x,
                    src_y,
                    dst_x,
                    dst_y,
                    radius,
                    zoom,
                } => {
                    let dst = doc_to_local(*dst_x, *dst_y);
                    let r = ((*radius * s_avg).max(16.0)) as f32;
                    let z = (*zoom).clamp(1.0, 32.0);
                    let circle = canvas::Path::circle(dst, r);
                    clipped.fill(&circle, Color::from_rgba8(15, 23, 42, 0.92));

                    // Sample zoomed pixels inside lens circle
                    let grid = 9i32;
                    let cell = (r * 1.45) / grid as f32;
                    let start = -(grid / 2);
                    for gy in 0..grid {
                        for gx in 0..grid {
                            let ox = (start + gx) as f64;
                            let oy = (start + gy) as f64;
                            let dx = ox * (cell as f64 / s_avg) / z;
                            let dy = oy * (cell as f64 / s_avg) / z;
                            let log_pt = doc_to_logical(*src_x + dx, *src_y + dy);
                            if let Some(p) = sample_pixel_at_logical_point(snapshots, log_pt) {
                                let px = dst.x + (ox as f32 - 0.5) * cell;
                                let py = dst.y + (oy as f32 - 0.5) * cell;
                                if (px + cell * 0.5 - dst.x).hypot(py + cell * 0.5 - dst.y)
                                    <= r - 2.0
                                {
                                    clipped.fill_rectangle(
                                        Point::new(px, py),
                                        Size::new(cell + 0.5, cell + 0.5),
                                        Color::from_rgb8(p.r, p.g, p.b),
                                    );
                                }
                            }
                        }
                    }

                    clipped.stroke(
                        &circle,
                        canvas::Stroke::default().with_color(color).with_width(2.5),
                    );
                }
                AnnotationKind::StepNumber {
                    x,
                    y,
                    number,
                    radius,
                } => {
                    let center = doc_to_local(*x, *y);
                    let r = (*radius * s_avg).max(11.0) as f32;
                    let circle = canvas::Path::circle(center, r);
                    clipped.fill(&circle, color);
                    clipped.stroke(
                        &circle,
                        canvas::Stroke::default()
                            .with_color(Color::WHITE)
                            .with_width(1.6),
                    );
                    let num_str = number.to_string();
                    let char_w = r * 0.55;
                    clipped.fill_text(canvas::Text {
                        content: num_str.clone(),
                        position: Point::new(
                            center.x - (num_str.len() as f32 * char_w * 0.5),
                            center.y - r * 0.58,
                        ),
                        color: Color::WHITE,
                        size: iced::Pixels(r * 1.15),
                        ..canvas::Text::default()
                    });
                }
                AnnotationKind::Text {
                    x,
                    y,
                    content,
                    font_size,
                } => {
                    let pos = doc_to_local(*x, *y);
                    let fs = (*font_size * s_avg).max(1.0) as f32;
                    clipped.fill_text(canvas::Text {
                        content: content.clone(),
                        position: pos,
                        color,
                        size: iced::Pixels(fs),
                        ..canvas::Text::default()
                    });
                }
                AnnotationKind::Watermark {
                    text,
                    font_size,
                    angle_deg,
                    tile,
                } => {
                    let fs = (*font_size * s_avg).max(1.0) as f32;
                    let wm_color = rgba_to_iced(obj.color, obj.opacity * 0.28);
                    let angle_rad = (*angle_deg as f32).to_radians();
                    if *tile {
                        let step_x = (text.chars().count() as f32 * fs * 0.75 + 90.0).max(140.0);
                        let step_y = (fs * 3.8).max(90.0);
                        let mut y = -local_sel.height * 0.3;
                        while y < local_sel.height * 1.3 {
                            let mut x = -local_sel.width * 0.3;
                            while x < local_sel.width * 1.3 {
                                clipped.with_save(|f| {
                                    f.translate(iced::Vector::new(x, y));
                                    f.rotate(angle_rad);
                                    f.fill_text(canvas::Text {
                                        content: text.clone(),
                                        position: Point::ORIGIN,
                                        color: wm_color,
                                        size: iced::Pixels(fs),
                                        ..canvas::Text::default()
                                    });
                                });
                                x += step_x;
                            }
                            y += step_y;
                        }
                    } else {
                        clipped.with_save(|f| {
                            f.translate(iced::Vector::new(
                                local_sel.width * 0.5,
                                local_sel.height * 0.5,
                            ));
                            f.rotate(angle_rad);
                            f.fill_text(canvas::Text {
                                content: text.clone(),
                                position: Point::ORIGIN,
                                color: wm_color,
                                size: iced::Pixels(fs),
                                ..canvas::Text::default()
                            });
                        });
                    }
                }
                AnnotationKind::MosaicGroup { .. }
                | AnnotationKind::TextMark { .. }
                | AnnotationKind::InpaintPatch { .. } => {}
            }
        }
    });
}

/// Draws the 11×9 pixel magnifier + live color picker readout directly from raw monitor pixels.
#[allow(clippy::too_many_arguments)]
pub fn draw_magnifier_hud(
    frame: &mut canvas::Frame,
    snapshots: &[MonitorSnapshot],
    cursor_local: Point,
    cursor_logical: PointF64,
    bounds: Rectangle,
    color_as_rgb: bool,
    copied_feedback: Option<&str>,
    control_snap_enabled: bool,
    is_en: bool,
) {
    let box_w = 166.0_f32;
    let box_h = 158.0_f32;
    let offset_x = if cursor_local.x + 22.0 + box_w > bounds.width - 8.0 {
        (cursor_local.x - box_w - 18.0).max(8.0)
    } else {
        (cursor_local.x + 22.0).max(8.0)
    };
    let offset_y = if cursor_local.y + 22.0 + box_h > bounds.height - 8.0 {
        (cursor_local.y - box_h - 18.0).max(8.0)
    } else {
        (cursor_local.y + 22.0).max(8.0)
    };

    // Card background & border
    frame.fill_rectangle(
        Point::new(offset_x, offset_y),
        Size::new(box_w, box_h),
        Color::from_rgba8(15, 23, 42, 0.94),
    );
    frame.stroke_rectangle(
        Point::new(offset_x, offset_y),
        Size::new(box_w, box_h),
        canvas::Stroke::default()
            .with_color(Color::from_rgba8(148, 163, 184, 0.45))
            .with_width(1.0),
    );

    // Sample 11×9 pixel grid centered at cursor_logical
    let cols = 11i32;
    let rows = 9i32;
    let grid_x = offset_x + 6.0;
    let grid_y = offset_y + 6.0;
    let grid_w = box_w - 12.0;
    let grid_h = 104.0;
    let cell_w = grid_w / cols as f32;
    let cell_h = grid_h / rows as f32;

    let half_c = cols / 2;
    let half_r = rows / 2;
    let mut center_rgb = (0u8, 0u8, 0u8);

    // Find monitor scale under cursor so 1 grid step = 1 physical pixel
    let scale = snapshots
        .iter()
        .find(|s| s.monitor.logical_bounds.contains_point(cursor_logical))
        .map(|s| s.monitor.scale_factor)
        .unwrap_or(1.0)
        .max(0.5);
    let step_log = 1.0 / scale;

    for r in 0..rows {
        for c in 0..cols {
            let pt = PointF64::new(
                cursor_logical.x + (c - half_c) as f64 * step_log,
                cursor_logical.y + (r - half_r) as f64 * step_log,
            );
            let px_col = if let Some(s) = sample_pixel_at_logical_point(snapshots, pt) {
                if r == half_r && c == half_c {
                    center_rgb = (s.r, s.g, s.b);
                }
                Color::from_rgb8(s.r, s.g, s.b)
            } else {
                Color::BLACK
            };
            frame.fill_rectangle(
                Point::new(grid_x + c as f32 * cell_w, grid_y + r as f32 * cell_h),
                Size::new(cell_w + 0.3, cell_h + 0.3),
                px_col,
            );
        }
    }

    // Center pixel crosshair highlight
    frame.stroke_rectangle(
        Point::new(
            grid_x + half_c as f32 * cell_w,
            grid_y + half_r as f32 * cell_h,
        ),
        Size::new(cell_w, cell_h),
        canvas::Stroke::default()
            .with_color(Color::from_rgb8(56, 189, 248))
            .with_width(1.6),
    );

    // Color swatch + value text
    let info_y = grid_y + grid_h + 7.0;
    frame.fill_rectangle(
        Point::new(grid_x, info_y + 2.0),
        Size::new(12.0, 12.0),
        Color::from_rgb8(center_rgb.0, center_rgb.1, center_rgb.2),
    );
    frame.stroke_rectangle(
        Point::new(grid_x, info_y + 2.0),
        Size::new(12.0, 12.0),
        canvas::Stroke::default()
            .with_color(Color::from_rgba8(255, 255, 255, 0.5))
            .with_width(1.0),
    );

    let color_label = if let Some(fb) = copied_feedback {
        fb.to_string()
    } else if color_as_rgb {
        format!("rgb({},{},{})", center_rgb.0, center_rgb.1, center_rgb.2)
    } else {
        format!(
            "#{:02X}{:02X}{:02X}",
            center_rgb.0, center_rgb.1, center_rgb.2
        )
    };
    frame.fill_text(canvas::Text {
        content: color_label,
        position: Point::new(grid_x + 18.0, info_y),
        color: Color::from_rgb8(241, 245, 249),
        size: iced::Pixels(12.0),
        ..canvas::Text::default()
    });

    let hint = if is_en {
        if control_snap_enabled {
            "C:Copy · Shift:FMT · Tab:Ctrl"
        } else {
            "C:Copy · Shift:FMT · Tab:Win"
        }
    } else if control_snap_enabled {
        "C复制 · Shift切换 · Tab控件"
    } else {
        "C复制 · Shift切换 · Tab窗口"
    };
    frame.fill_text(canvas::Text {
        content: hint.to_string(),
        position: Point::new(grid_x, info_y + 18.0),
        color: Color::from_rgb8(148, 163, 184),
        size: iced::Pixels(10.5),
        ..canvas::Text::default()
    });
}
