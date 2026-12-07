use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::geometry::{LogicalRect, PointF64};

/// Filled arrow outline shared by the live preview and image compositor.
/// The shaft widens from a narrow tail to the base of a larger arrowhead.
pub fn tapered_arrow_points(start: PointF64, end: PointF64, width: f64) -> Option<[PointF64; 7]> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = dx.hypot(dy);
    if !length.is_finite() || length < 1.0 || !width.is_finite() {
        return None;
    }
    let width = width.max(1.0);
    let ux = dx / length;
    let uy = dy / length;
    let head_length = (width * 5.0).max(10.0).min(length * 0.45);
    let head_half = (width * 2.2).min(head_length * 0.6);
    let neck_half = (width * 0.65).min(head_half * 0.6);
    let tail_half = (width * 0.1).min(neck_half * 0.3);
    let base = PointF64::new(end.x - ux * head_length, end.y - uy * head_length);
    let offset =
        |point: PointF64, half: f64| PointF64::new(point.x - uy * half, point.y + ux * half);
    Some([
        offset(start, tail_half),
        offset(base, neck_half),
        offset(base, head_half),
        end,
        offset(base, -head_half),
        offset(base, -neck_half),
        offset(start, -tail_half),
    ])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextMarkStyle {
    Highlight,
    Underline,
    WavyUnderline,
    Strikethrough,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RgbaColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl RgbaColor {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn with_opacity(self, opacity: f64) -> [u8; 4] {
        let a = ((self.a as f64) * opacity.clamp(0.0, 1.0))
            .round()
            .clamp(0.0, 255.0) as u8;
        [self.r, self.g, self.b, a]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationKind {
    Rect {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        filled: bool,
    },
    Ellipse {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        filled: bool,
    },
    Arrow {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        #[serde(default)]
        label: Option<String>,
    },
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
    },
    Freehand {
        points: Vec<PointF64>,
        #[serde(default)]
        highlighter: bool,
    },
    Mosaic {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        block_size: u32,
    },
    /// M6 #18: Linked auto-mosaic match group (single undo step for linked edits).
    MosaicGroup {
        group_id: String,
        regions: Vec<LogicalRect>,
        block_size: u32,
    },
    Blur {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        radius: u32,
    },
    Spotlight {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        #[serde(default)]
        ellipse: bool,
        #[serde(default = "default_spotlight_dim")]
        dim_opacity: f64,
    },
    Magnifier {
        src_x: f64,
        src_y: f64,
        dst_x: f64,
        dst_y: f64,
        radius: f64,
        zoom: f64,
    },
    Watermark {
        text: String,
        font_size: f64,
        #[serde(default = "default_watermark_angle")]
        angle_deg: f64,
        #[serde(default = "default_true")]
        tile: bool,
    },
    /// M6 #17: Pin text-selection quick mark anchored to source-image coordinates.
    TextMark {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        style: TextMarkStyle,
    },
    /// M6 #7: Local smart-erase inpainting patch (keeps source pixels immutable).
    InpaintPatch {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
    StepNumber {
        x: f64,
        y: f64,
        number: u32,
        radius: f64,
    },
    Text {
        x: f64,
        y: f64,
        content: String,
        font_size: f64,
    },
}

fn default_spotlight_dim() -> f64 {
    0.58
}

fn default_watermark_angle() -> f64 {
    -28.0
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationObject {
    pub id: String,
    pub color: RgbaColor,
    pub stroke_width: f64,
    pub opacity: f64,
    pub visible: bool,
    pub kind: AnnotationKind,
}

impl AnnotationObject {
    pub fn new(color: RgbaColor, stroke_width: f64, opacity: f64, kind: AnnotationKind) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            color,
            stroke_width: stroke_width.max(1.0),
            opacity: opacity.clamp(0.0, 1.0),
            visible: true,
            kind,
        }
    }
}

/// Undo/redo command stack managing annotation objects and document revision numbers.
#[derive(Debug, Clone, Default)]
pub struct AnnotationHistory {
    current: Vec<AnnotationObject>,
    undo_stack: Vec<Vec<AnnotationObject>>,
    redo_stack: Vec<Vec<AnnotationObject>>,
    revision: u64,
}

impl AnnotationHistory {
    pub fn from_objects(objects: Vec<AnnotationObject>) -> Self {
        Self {
            current: objects,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            revision: 1,
        }
    }

    pub fn from_state(objects: Vec<AnnotationObject>, revision: u64) -> Self {
        Self {
            current: objects,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            revision: revision.max(1),
        }
    }

    pub fn objects(&self) -> &[AnnotationObject] {
        &self.current
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    fn snapshot_for_undo(&mut self) {
        const MAX_UNDO_DEPTH: usize = 200;
        if self.undo_stack.len() >= MAX_UNDO_DEPTH {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(self.current.clone());
        self.redo_stack.clear();
        self.revision += 1;
    }

    pub fn push(&mut self, object: AnnotationObject) {
        self.snapshot_for_undo();
        self.current.push(object);
    }

    pub fn replace_all(&mut self, objects: Vec<AnnotationObject>) {
        if self.current == objects {
            return;
        }
        self.snapshot_for_undo();
        self.current = objects;
    }

    pub fn remove(&mut self, id: &str) -> bool {
        if let Some(pos) = self.current.iter().position(|o| o.id == id) {
            self.snapshot_for_undo();
            self.current.remove(pos);
            true
        } else {
            false
        }
    }

    pub fn update_by_id(&mut self, updated: AnnotationObject) -> bool {
        if let Some(pos) = self.current.iter().position(|o| o.id == updated.id) {
            self.snapshot_for_undo();
            self.current[pos] = updated;
            true
        } else {
            false
        }
    }

    pub fn clear(&mut self) {
        if self.current.is_empty() {
            return;
        }
        self.snapshot_for_undo();
        self.current.clear();
    }

    pub fn undo(&mut self) -> bool {
        if let Some(prev) = self.undo_stack.pop() {
            let current = std::mem::replace(&mut self.current, prev);
            self.redo_stack.push(current);
            self.revision += 1;
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some(next) = self.redo_stack.pop() {
            let current = std::mem::replace(&mut self.current, next);
            self.undo_stack.push(current);
            self.revision += 1;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_increments_revision_and_restores_objects() {
        let mut history = AnnotationHistory::from_objects(Vec::new());
        assert_eq!(history.revision(), 1);
        assert!(!history.can_undo());

        let r1 = AnnotationObject::new(
            RgbaColor::rgb(255, 0, 0),
            3.0,
            1.0,
            AnnotationKind::Rect {
                x: 10.0,
                y: 20.0,
                width: 100.0,
                height: 50.0,
                filled: false,
            },
        );
        let r2 = AnnotationObject::new(
            RgbaColor::rgb(0, 255, 0),
            2.0,
            1.0,
            AnnotationKind::StepNumber {
                x: 50.0,
                y: 50.0,
                number: 1,
                radius: 14.0,
            },
        );

        history.push(r1.clone());
        history.push(r2.clone());
        assert_eq!(history.objects().len(), 2);
        assert_eq!(history.revision(), 3);

        assert!(history.undo());
        assert_eq!(history.objects().len(), 1);
        assert_eq!(history.objects()[0], r1);
        assert!(history.can_redo());

        assert!(history.redo());
        assert_eq!(history.objects().len(), 2);
        assert_eq!(history.objects()[1], r2);
    }
}
