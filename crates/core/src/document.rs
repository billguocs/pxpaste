use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::annotation::{AnnotationHistory, AnnotationObject};
use crate::geometry::{LogicalRect, MonitorInfo};

/// Immutable RGBA8 pixel buffer (4 bytes per pixel: R, G, B, A).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Self {
        assert_eq!(
            pixels.len(),
            (width as usize) * (height as usize) * 4,
            "RGBA pixel buffer length must equal width * height * 4"
        );
        Self {
            width,
            height,
            pixels,
        }
    }

    pub fn new_transparent(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; (width as usize) * (height as usize) * 4],
        }
    }

    pub fn new_filled(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        let count = (width as usize) * (height as usize);
        let mut pixels = Vec::with_capacity(count * 4);
        for _ in 0..count {
            pixels.extend_from_slice(&rgba);
        }
        Self {
            width,
            height,
            pixels,
        }
    }

    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y * self.width + x) * 4) as usize;
        Some([
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ])
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        if x >= self.width || y >= self.height {
            return;
        }
        let idx = ((y * self.width + x) * 4) as usize;
        self.pixels[idx..idx + 4].copy_from_slice(&rgba);
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: u32, y: u32, src: [u8; 4]) {
        if x >= self.width || y >= self.height || src[3] == 0 {
            return;
        }
        if src[3] == 255 {
            self.set_pixel(x, y, src);
            return;
        }
        let idx = ((y * self.width + x) * 4) as usize;
        let sa = src[3] as f32 / 255.0;
        let da = self.pixels[idx + 3] as f32 / 255.0;
        let out_a = sa + da * (1.0 - sa);
        if out_a <= 0.0 {
            return;
        }
        for c in 0..3 {
            let sc = src[c] as f32 / 255.0;
            let dc = self.pixels[idx + c] as f32 / 255.0;
            let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
            self.pixels[idx + c] = (out_c * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        self.pixels[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    pub fn to_png_bytes(&self) -> Result<Vec<u8>, String> {
        let img = image::RgbaImage::from_raw(self.width, self.height, self.pixels.clone())
            .ok_or_else(|| "invalid RGBA buffer dimensions".to_string())?;
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        Ok(buf.into_inner())
    }

    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self, String> {
        let dyn_img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        let rgba = dyn_img.to_rgba8();
        let (width, height) = rgba.dimensions();
        Ok(Self::new(width, height, rgba.into_raw()))
    }
}

#[derive(Debug, Clone)]
pub struct MonitorSnapshot {
    pub monitor: MonitorInfo,
    pub image: RgbaImage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowCandidate {
    pub id: u64,
    pub title: String,
    pub process_name: String,
    pub logical_bounds: LogicalRect,
    pub z_order: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureMetrics {
    pub snapshot_ms: u64,
    pub window_enum_ms: u64,
    pub total_ms: u64,
    #[serde(default)]
    pub window_ready_ms: Option<u64>,
    #[serde(default)]
    pub first_frame_ms: Option<u64>,
    #[serde(default)]
    pub copy_done_ms: Option<u64>,
    pub monitor_count: usize,
    pub captured_at: DateTime<Utc>,
}

/// Active screen capture session holding frozen per-monitor snapshots captured before
/// showing any overlay window.
#[derive(Debug, Clone)]
pub struct CaptureSession {
    pub id: String,
    pub snapshots: Vec<MonitorSnapshot>,
    pub virtual_bounds: LogicalRect,
    pub windows: Vec<WindowCandidate>,
    pub metrics: CaptureMetrics,
    pub previous_foreground_window: Option<u64>,
}

impl CaptureSession {
    pub fn new(
        snapshots: Vec<MonitorSnapshot>,
        virtual_bounds: LogicalRect,
        windows: Vec<WindowCandidate>,
        metrics: CaptureMetrics,
        previous_foreground_window: Option<u64>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            snapshots,
            virtual_bounds,
            windows,
            metrics,
            previous_foreground_window,
        }
    }

    /// Returns the topmost visible window containing the logical cursor position.
    pub fn hit_test_window(&self, x: f64, y: f64) -> Option<&WindowCandidate> {
        let pt = crate::geometry::PointF64::new(x, y);
        self.windows
            .iter()
            .filter(|w| w.logical_bounds.contains_point(pt))
            .min_by_key(|w| w.z_order)
    }
}

/// Image document backed by immutable source pixels and editable source-coordinate annotations.
#[derive(Debug, Clone)]
pub struct ImageDocument {
    pub id: String,
    pub source: Arc<RgbaImage>,
    pub logical_bounds: LogicalRect,
    pub scale_factor: f64,
    pub annotations: AnnotationHistory,
    pub created_at: DateTime<Utc>,
}

impl ImageDocument {
    pub fn new(
        source: RgbaImage,
        logical_bounds: LogicalRect,
        scale_factor: f64,
        initial_annotations: Vec<AnnotationObject>,
    ) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            source: Arc::new(source),
            logical_bounds,
            scale_factor,
            annotations: AnnotationHistory::from_objects(initial_annotations),
            created_at: Utc::now(),
        }
    }

    pub fn with_id(
        id: String,
        source: RgbaImage,
        logical_bounds: LogicalRect,
        scale_factor: f64,
        annotations: Vec<AnnotationObject>,
        revision: u64,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            source: Arc::new(source),
            logical_bounds,
            scale_factor,
            annotations: AnnotationHistory::from_state(annotations, revision),
            created_at,
        }
    }

    pub fn revision(&self) -> u64 {
        self.annotations.revision()
    }

    pub fn metadata(&self) -> DocumentMetadata {
        DocumentMetadata {
            id: self.id.clone(),
            revision: self.revision(),
            width: self.source.width,
            height: self.source.height,
            logical_bounds: self.logical_bounds,
            scale_factor: self.scale_factor,
            annotation_count: self.annotations.objects().len(),
            can_undo: self.annotations.can_undo(),
            can_redo: self.annotations.can_redo(),
            created_at: self.created_at,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentMetadata {
    pub id: String,
    pub revision: u64,
    pub width: u32,
    pub height: u32,
    pub logical_bounds: LogicalRect,
    pub scale_factor: f64,
    pub annotation_count: usize,
    pub can_undo: bool,
    pub can_redo: bool,
    pub created_at: DateTime<Utc>,
}
