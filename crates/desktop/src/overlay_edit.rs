use iced::Point;
use pxpaste_core::annotation::{AnnotationKind as Kind, AnnotationObject};
use pxpaste_core::geometry::{LogicalRect, PointF64};

use crate::overlay::{DragMode, InlinePrompt, OverlayTool as Tool, OverlayViewState};
use crate::overlay_draw::PALETTE;

#[derive(Clone, Copy)]
pub enum Grip {
    Move,
    Corner(bool, bool),
    Endpoint(bool),
}

struct Drag {
    start: PointF64,
    original: Kind,
    bounds: LogicalRect,
    grip: Grip,
}

pub struct Edit {
    drag: Option<Drag>,
    pub object: AnnotationObject,
    previous: Tool,
    previous_sample: Option<pxpaste_core::annotation::RgbaColor>,
    previous_color: usize,
    previous_sizes: crate::tool_size::ToolSize,
    pub number_input: Option<String>,
}

fn text_width(content: &str, size: f64) -> f64 {
    content
        .chars()
        .map(|c| if c.is_ascii() { 0.6 } else { 1.0 })
        .sum::<f64>()
        .max(0.6)
        * size
}

fn hit(obj: &AnnotationObject, p: PointF64, scale: f64) -> Option<(Tool, f64)> {
    if !obj.visible {
        return None;
    }
    let stroke = obj.stroke_width;
    let tol = 4.0 * scale + stroke * 0.5;
    let inside = |x, y, w, h| LogicalRect::new(x, y, w, h).contains_point(p);
    let edge = |x: f64, y: f64, w: f64, h: f64| {
        inside(x - tol, y - tol, w + 2.0 * tol, h + 2.0 * tol)
            && (w <= 2.0 * tol
                || h <= 2.0 * tol
                || !inside(x + tol, y + tol, w - 2.0 * tol, h - 2.0 * tol))
    };
    match &obj.kind {
        Kind::Text {
            x,
            y,
            content,
            font_size,
        } if inside(
            *x - 2.0 * scale,
            *y - 2.0 * scale,
            text_width(content, *font_size) + 4.0 * scale,
            font_size * 1.35 + 4.0 * scale,
        ) =>
        {
            Some((Tool::Text, *font_size))
        }
        Kind::StepNumber { x, y, radius, .. }
            if (p.x - x).hypot(p.y - y) <= radius.max(11.0 * scale) + 2.0 * scale =>
        {
            Some((Tool::Step, radius * 2.0))
        }
        Kind::Rect {
            x,
            y,
            width,
            height,
            filled,
        } if edge(*x, *y, *width, *height) || (*filled && inside(*x, *y, *width, *height)) => {
            Some((Tool::Rect, stroke))
        }
        Kind::Ellipse {
            x,
            y,
            width,
            height,
            filled,
        } if *width > 0.0 && *height > 0.0 => {
            let (a, b) = (width / 2.0, height / 2.0);
            let d = ((p.x - x - a) / a).hypot((p.y - y - b) / b);
            ((d - 1.0).abs() * a.min(b) <= tol || (*filled && d <= 1.0))
                .then_some((Tool::Ellipse, stroke))
        }
        Kind::Arrow { x1, y1, x2, y2, .. } => {
            let (dx, dy) = (x2 - x1, y2 - y1);
            let t = (((p.x - x1) * dx + (p.y - y1) * dy) / (dx * dx + dy * dy).max(f64::EPSILON))
                .clamp(0.0, 1.0);
            ((p.x - x1 - t * dx).hypot(p.y - y1 - t * dy) <= tol).then_some((Tool::Arrow, stroke))
        }
        Kind::Mosaic {
            x,
            y,
            width,
            height,
            block_size,
        } if inside(*x, *y, *width, *height) => Some((Tool::Mosaic, *block_size as f64)),
        Kind::Blur {
            x,
            y,
            width,
            height,
            radius,
        } if inside(*x, *y, *width, *height) => Some((Tool::Blur, *radius as f64)),
        Kind::Magnifier {
            dst_x,
            dst_y,
            radius,
            zoom,
            ..
        } if (p.x - dst_x).hypot(p.y - dst_y) <= *radius => Some((Tool::Magnifier, *zoom)),
        _ => None,
    }
}

impl Edit {
    pub fn bounds(&self) -> LogicalRect {
        match self.object.kind {
            Kind::Rect {
                x,
                y,
                width,
                height,
                ..
            }
            | Kind::Ellipse {
                x,
                y,
                width,
                height,
                ..
            }
            | Kind::Mosaic {
                x,
                y,
                width,
                height,
                ..
            }
            | Kind::Blur {
                x,
                y,
                width,
                height,
                ..
            } => LogicalRect::new(x, y, width, height),
            Kind::Magnifier {
                dst_x: x,
                dst_y: y,
                radius,
                ..
            }
            | Kind::StepNumber { x, y, radius, .. } => {
                LogicalRect::new(x - radius, y - radius, 2.0 * radius, 2.0 * radius)
            }
            Kind::Arrow { x1, y1, x2, y2, .. } => {
                LogicalRect::new(x1.min(x2), y1.min(y2), (x1 - x2).abs(), (y1 - y2).abs())
            }
            Kind::Text {
                x,
                y,
                ref content,
                font_size,
            } => LogicalRect::new(x, y, text_width(content, font_size), font_size * 1.35),
            _ => unreachable!("only editable objects have an edit preview"),
        }
    }

    pub fn handles(&self) -> Vec<(PointF64, Grip)> {
        if let Kind::Arrow { x1, y1, x2, y2, .. } = self.object.kind {
            return vec![
                (PointF64::new(x1, y1), Grip::Endpoint(false)),
                (PointF64::new(x2, y2), Grip::Endpoint(true)),
            ];
        }
        let b = self.bounds();
        [(false, false), (true, false), (false, true), (true, true)]
            .into_iter()
            .map(|(right, bottom)| {
                (
                    PointF64::new(
                        b.x + if right { b.width } else { 0.0 },
                        b.y + if bottom { b.height } else { 0.0 },
                    ),
                    Grip::Corner(right, bottom),
                )
            })
            .collect()
    }

    pub fn grip(&self, p: PointF64, scale: f64) -> Option<Grip> {
        for (pos, grip) in self.handles() {
            if (pos.x - p.x).abs() <= 6.0 * scale && (pos.y - p.y).abs() <= 6.0 * scale {
                return Some(grip);
            }
        }
        if hit(&self.object, p, scale).is_some()
            || (!matches!(self.object.kind, Kind::Arrow { .. }) && self.bounds().contains_point(p))
        {
            Some(Grip::Move)
        } else {
            None
        }
    }

    fn start_drag(&mut self, p: PointF64, grip: Grip) {
        self.drag = Some(Drag {
            start: p,
            original: self.object.kind.clone(),
            bounds: self.bounds(),
            grip,
        });
    }

    fn transform(&mut self, p: PointF64, w: f64, h: f64) {
        let Some(d) = &self.drag else { return };
        let b = d.bounds;
        let (dx, dy) = (p.x - d.start.x, p.y - d.start.y);
        let mut r = b;
        let kind = &mut self.object.kind;
        kind.clone_from(&d.original);
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        match d.grip {
            Grip::Endpoint(end) => {
                if let Kind::Arrow { x1, y1, x2, y2, .. } = kind {
                    let (x, y) = if end { (x2, y2) } else { (x1, y1) };
                    *x = (*x + dx).clamp(0.0, w);
                    *y = (*y + dy).clamp(0.0, h);
                }
                return;
            }
            Grip::Move => {
                let mx = dx.clamp(-b.x, (w - b.x - b.width).max(-b.x));
                let my = dy.clamp(-b.y, (h - b.y - b.height).max(-b.y));
                r.x += mx;
                r.y += my;
                if let Kind::Arrow { x1, y1, x2, y2, .. } = kind {
                    *x1 += mx;
                    *x2 += mx;
                    *y1 += my;
                    *y2 += my;
                    return;
                }
            }
            Grip::Corner(right, bottom) => {
                let max_w = if right { w - b.x } else { b.x + b.width };
                let max_h = if bottom { h - b.y } else { b.y + b.height };
                r.width = (b.width + if right { dx } else { -dx }).clamp(1.0, max_w.max(1.0));
                r.height = (b.height + if bottom { dy } else { -dy }).clamp(1.0, max_h.max(1.0));
                let limits = match kind {
                    Kind::Text { font_size, .. } => Some((1.0 / *font_size, 512.0 / *font_size)),
                    Kind::StepNumber { radius, .. } => Some((11.0 / *radius, 128.0 / *radius)),
                    Kind::Magnifier { radius, .. } => Some((8.0 / *radius, 512.0 / *radius)),
                    _ => None,
                };
                if let Some((min, max)) = limits {
                    let factor = ((r.width * b.width + r.height * b.height)
                        / (b.width * b.width + b.height * b.height))
                        .min(max_w / b.width)
                        .min(max_h / b.height)
                        .clamp(min, max);
                    r.width = b.width * factor;
                    r.height = b.height * factor;
                }
                if !right {
                    r.x = b.x + b.width - r.width;
                }
                if !bottom {
                    r.y = b.y + b.height - r.height;
                }
            }
        }
        match kind {
            Kind::Rect {
                x,
                y,
                width,
                height,
                ..
            }
            | Kind::Ellipse {
                x,
                y,
                width,
                height,
                ..
            }
            | Kind::Blur {
                x,
                y,
                width,
                height,
                ..
            }
            | Kind::Mosaic {
                x,
                y,
                width,
                height,
                ..
            } => {
                (*x, *y, *width, *height) = (r.x, r.y, r.width, r.height);
            }
            Kind::Text {
                x, y, font_size, ..
            } => {
                (*x, *y) = (r.x, r.y);
                *font_size *= r.height / b.height;
            }
            Kind::StepNumber { x, y, radius, .. }
            | Kind::Magnifier {
                dst_x: x,
                dst_y: y,
                radius,
                ..
            } => {
                *radius = r.width / 2.0;
                *x = r.x + *radius;
                *y = r.y + *radius;
            }
            _ => {}
        }
    }

    pub fn set_number(&mut self, value: String) {
        if let Kind::StepNumber { number, .. } = &mut self.object.kind {
            if value.is_empty() {
                self.number_input = Some(value);
            } else if let Ok(n) = value.parse::<u32>() {
                *number = n;
                self.number_input = Some(value);
            }
        }
    }
}

impl OverlayViewState {
    pub fn grab_edit(&mut self, p: PointF64) -> bool {
        let scale = self.anchor_scale();
        let Some(edit) = &mut self.edit else {
            return false;
        };
        let Some(grip) = edit.grip(p, scale) else {
            return false;
        };
        edit.start_drag(p, grip);
        self.drag_mode = DragMode::EditingAnnotation;
        true
    }

    pub fn drag_edit(&mut self, logical: PointF64) {
        let p = self.logical_to_doc_pixel(logical);
        let scale = self.anchor_scale();
        let (Some(sel), Some(edit)) = (self.selection, &mut self.edit) else {
            return;
        };
        edit.transform(p, sel.width * scale, sel.height * scale);
        match edit.object.kind {
            Kind::StepNumber { radius, .. } => self.tool_size.step = radius * 2.0,
            Kind::Text { font_size, .. } => self.tool_size.text = font_size,
            _ => return,
        }
        self.tool_size.input = format!("{:.1}", self.tool_size.value(self.active_tool));
    }

    pub fn begin_edit(&mut self, local: Point, p: PointF64) -> bool {
        let scale = self.anchor_scale();
        let previous = self.active_tool;
        let Some((obj, tool, size)) = self.annotations.objects().iter().rev().find_map(|obj| {
            let (tool, size) = hit(obj, p, scale)?;
            (previous == Tool::Select || previous == tool).then_some((obj, tool, size))
        }) else {
            return false;
        };
        let previous_color = self.active_color_idx;
        let previous_sample = self.sampled;
        self.sampled = (!PALETTE.contains(&obj.color)).then_some(obj.color);
        let previous_sizes = self.tool_size.clone();
        self.active_tool = tool;
        self.active_color_idx = PALETTE.iter().position(|&c| c == obj.color).unwrap_or(0);
        self.tool_size.edit(tool, size.to_string());
        if let Kind::Text { x, y, content, .. } = &obj.kind {
            self.inline_prompt = Some(InlinePrompt {
                value: content.clone(),
                local_pos: Point::new(
                    local.x,
                    if local.y > 65.0 {
                        local.y - 60.0
                    } else {
                        local.y + 30.0
                    },
                ),
                doc_pos: PointF64::new(*x, *y),
                is_watermark: false,
            });
        }
        self.edit = Some(Edit {
            drag: None,
            object: obj.clone(),
            previous,
            previous_sample,
            previous_color,
            previous_sizes,
            number_input: match obj.kind {
                Kind::StepNumber { number, .. } => Some(number.to_string()),
                _ => None,
            },
        });
        self.edit.as_mut().unwrap().start_drag(p, Grip::Move);
        self.drag_mode = DragMode::EditingAnnotation;
        self.drag_anchor = None;
        true
    }

    pub fn sync_edit(&mut self) {
        let color = self.active_color();
        let Some(edit) = &mut self.edit else { return };
        let obj = &mut edit.object;
        let sizes = &self.tool_size;
        match &mut obj.kind {
            Kind::Mosaic { block_size, .. } => *block_size = sizes.mosaic as u32,
            Kind::Blur { radius, .. } => *radius = sizes.blur as u32,
            Kind::Magnifier { zoom, .. } => *zoom = sizes.zoom,
            Kind::StepNumber { radius, .. } => *radius = sizes.step / 2.0,
            Kind::Text {
                font_size, content, ..
            } => {
                *font_size = sizes.text;
                if let Some(prompt) = &self.inline_prompt {
                    *content = prompt.value.clone();
                }
            }
            _ => obj.stroke_width = sizes.stroke,
        }
        if !matches!(obj.kind, Kind::Mosaic { .. } | Kind::Blur { .. }) {
            obj.color = color;
        }
    }

    pub fn edit_changed(&self) -> bool {
        self.edit.as_ref().is_some_and(|e| {
            self.annotations
                .objects()
                .iter()
                .any(|o| o.id == e.object.id && *o != e.object)
        })
    }

    pub fn finish_edit(&mut self, apply: bool) {
        let changed = apply && self.edit_changed();
        let Some(edit) = self.edit.take() else { return };
        if changed
            && !matches!(&edit.object.kind,Kind::Text{content,..} if content.trim().is_empty())
        {
            self.annotations.update_by_id(edit.object);
        }
        self.inline_prompt = None;
        self.drag_mode = DragMode::None;
        self.active_tool = edit.previous;
        self.tool_size = edit.previous_sizes;
        self.sampled = edit.previous_sample;
        self.active_color_idx = edit.previous_color;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::begin_draft_annotation;

    #[test]
    fn dragging_uses_original_geometry_and_keeps_opposite_corner_fixed() {
        let mut edit = Edit {
            drag: None,
            object: AnnotationObject::new(
                PALETTE[0],
                3.0,
                1.0,
                Kind::Mosaic {
                    x: 10.0,
                    y: 10.0,
                    width: 50.0,
                    height: 30.0,
                    block_size: 12,
                },
            ),
            previous: Tool::Select,
            previous_sample: None,
            previous_color: 0,
            previous_sizes: Default::default(),
            number_input: None,
        };
        edit.start_drag(PointF64::new(15.0, 15.0), Grip::Move);
        edit.transform(PointF64::new(20.0, 20.0), 100.0, 100.0);
        edit.transform(PointF64::new(25.0, 25.0), 100.0, 100.0);
        assert_eq!(edit.bounds(), LogicalRect::new(20.0, 20.0, 50.0, 30.0));
        edit.start_drag(PointF64::new(20.0, 20.0), Grip::Corner(false, false));
        edit.transform(PointF64::new(-10.0, 30.0), 100.0, 100.0);
        assert_eq!(edit.bounds(), LogicalRect::new(0.0, 30.0, 70.0, 20.0));
        assert!(matches!(
            edit.object.kind,
            Kind::Mosaic { block_size: 12, .. }
        ));
    }

    #[test]
    fn number_edits_reuse_id_and_undo_as_one_change() {
        use pxpaste_core::annotation::AnnotationHistory;
        let original = AnnotationObject::new(
            PALETTE[0],
            3.0,
            1.0,
            Kind::StepNumber {
                x: 10.0,
                y: 20.0,
                number: 1,
                radius: 15.0,
            },
        );
        let mut history = AnnotationHistory::from_objects(vec![original.clone()]);
        let mut edit = Edit {
            drag: None,
            object: original.clone(),
            previous: Tool::Select,
            previous_sample: None,
            previous_color: 0,
            previous_sizes: Default::default(),
            number_input: Some("1".into()),
        };
        edit.set_number("2".into());
        edit.set_number("23".into());
        assert!(matches!(
            edit.object.kind,
            Kind::StepNumber { number: 23, .. }
        ));
        assert!(history.update_by_id(edit.object));
        assert_eq!(history.objects().len(), 1);
        history.undo();
        assert_eq!(history.objects(), &[original]);
        assert!(!history.can_undo());
    }

    #[test]
    fn outline_interior_and_brush_are_not_edit_targets() {
        let p = PointF64::new(30.0, 30.0);
        let mut obj = begin_draft_annotation(Tool::Highlighter, p, PALETTE[0], 3.0).unwrap();
        assert_eq!(hit(&obj, p, 1.0), None);
        obj.kind = Kind::Rect {
            x: 0.0,
            y: 0.0,
            width: 60.0,
            height: 60.0,
            filled: false,
        };
        assert_eq!(hit(&obj, p, 1.0), None);
        assert_eq!(
            hit(&obj, PointF64::new(1.0, 30.0), 1.0),
            Some((Tool::Rect, 3.0))
        );
        obj.kind = Kind::Mosaic {
            x: 0.0,
            y: 0.0,
            width: 60.0,
            height: 60.0,
            block_size: 17,
        };
        assert_eq!(hit(&obj, p, 1.0), Some((Tool::Mosaic, 17.0)));
    }
}
