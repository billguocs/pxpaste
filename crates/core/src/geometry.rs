use serde::{Deserialize, Serialize};

use crate::document::{MonitorSnapshot, RgbaImage};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointF64 {
    pub x: f64,
    pub y: f64,
}

impl PointF64 {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width: width.max(0.0),
            height: height.max(0.0),
        }
    }

    pub fn from_points(a: PointF64, b: PointF64) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    pub fn contains_point(&self, pt: PointF64) -> bool {
        pt.x >= self.x && pt.x < self.right() && pt.y >= self.y && pt.y < self.bottom()
    }

    pub fn contains_point_inclusive(&self, pt: PointF64) -> bool {
        pt.x >= self.x && pt.x <= self.right() && pt.y >= self.y && pt.y <= self.bottom()
    }

    pub fn intersect(&self, other: &LogicalRect) -> Option<LogicalRect> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self.right().min(other.right());
        let y2 = self.bottom().min(other.bottom());
        if x2 > x1 && y2 > y1 {
            Some(LogicalRect {
                x: x1,
                y: y1,
                width: x2 - x1,
                height: y2 - y1,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PhysicalRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum MonitorRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: String,
    pub name: String,
    /// Monitor bounds in global logical desktop coordinates (may have negative x/y).
    pub logical_bounds: LogicalRect,
    /// Monitor origin in platform physical coordinates.
    pub physical_x: i32,
    pub physical_y: i32,
    /// Native captured image dimensions in pixels.
    pub physical_width: u32,
    pub physical_height: u32,
    /// Ratio of physical pixels to logical pixels (e.g. 1.0, 1.25, 1.5, 2.0).
    pub scale_factor: f64,
    pub rotation: MonitorRotation,
    pub is_primary: bool,
}

impl MonitorInfo {
    /// Maps a logical rectangle (already clipped to this monitor's logical bounds)
    /// into native pixel coordinates inside `[0..physical_width, 0..physical_height]`.
    pub fn logical_to_source_pixels(&self, rect: LogicalRect) -> Option<PhysicalRect> {
        let clipped = rect.intersect(&self.logical_bounds)?;
        let rel_left = (clipped.x - self.logical_bounds.x) / self.logical_bounds.width;
        let rel_top = (clipped.y - self.logical_bounds.y) / self.logical_bounds.height;
        let rel_right = (clipped.right() - self.logical_bounds.x) / self.logical_bounds.width;
        let rel_bottom = (clipped.bottom() - self.logical_bounds.y) / self.logical_bounds.height;

        let px_left = (rel_left * self.physical_width as f64)
            .round()
            .clamp(0.0, self.physical_width as f64) as u32;
        let px_top = (rel_top * self.physical_height as f64)
            .round()
            .clamp(0.0, self.physical_height as f64) as u32;
        let px_right = (rel_right * self.physical_width as f64)
            .round()
            .clamp(0.0, self.physical_width as f64) as u32;
        let px_bottom = (rel_bottom * self.physical_height as f64)
            .round()
            .clamp(0.0, self.physical_height as f64) as u32;

        let width = px_right.saturating_sub(px_left).max(1);
        let height = px_bottom.saturating_sub(px_top).max(1);
        let clamped_x = px_left.min(self.physical_width.saturating_sub(1));
        let clamped_y = px_top.min(self.physical_height.saturating_sub(1));
        let clamped_w = width.min(self.physical_width.saturating_sub(clamped_x));
        let clamped_h = height.min(self.physical_height.saturating_sub(clamped_y));

        if clamped_w == 0 || clamped_h == 0 {
            return None;
        }

        Some(PhysicalRect::new(
            clamped_x as i32,
            clamped_y as i32,
            clamped_w,
            clamped_h,
        ))
    }

    /// Maps a global logical point into native pixel coordinates inside this monitor.
    pub fn logical_point_to_pixel(&self, pt: PointF64) -> Option<(u32, u32)> {
        if !self.logical_bounds.contains_point(pt) {
            return None;
        }
        let rel_x = (pt.x - self.logical_bounds.x) / self.logical_bounds.width;
        let rel_y = (pt.y - self.logical_bounds.y) / self.logical_bounds.height;
        let px = (rel_x * self.physical_width as f64).floor() as i64;
        let py = (rel_y * self.physical_height as f64).floor() as i64;
        Some((
            px.clamp(0, self.physical_width.saturating_sub(1) as i64) as u32,
            py.clamp(0, self.physical_height.saturating_sub(1) as i64) as u32,
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorSlice {
    pub monitor_id: String,
    pub logical_intersection: LogicalRect,
    pub source_pixel_rect: PhysicalRect,
    pub dest_pixel_rect: PhysicalRect,
    pub source_scale_factor: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectionMapping {
    pub logical_selection: LogicalRect,
    pub canvas_width: u32,
    pub canvas_height: u32,
    pub canvas_scale_factor: f64,
    pub slices: Vec<MonitorSlice>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SampledColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub physical_x: u32,
    pub physical_y: u32,
}

impl SampledColor {
    pub fn to_hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn to_rgb_string(&self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }
}

/// Computes the bounding box covering all connected monitors in logical desktop coordinates.
pub fn virtual_desktop_bounds(monitors: &[MonitorInfo]) -> LogicalRect {
    if monitors.is_empty() {
        return LogicalRect::new(0.0, 0.0, 0.0, 0.0);
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for m in monitors {
        min_x = min_x.min(m.logical_bounds.x);
        min_y = min_y.min(m.logical_bounds.y);
        max_x = max_x.max(m.logical_bounds.right());
        max_y = max_y.max(m.logical_bounds.bottom());
    }

    LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y)
}

/// Pixel-aligned desktop extent of the actual output bitmap. On Windows all
/// monitor bounds are normalized to the primary DPI, even when native DPIs differ.
#[derive(Debug, Clone, Copy)]
pub struct SelectionCanvas {
    pub bounds: LogicalRect,
    pub width: u32,
    pub height: u32,
}

impl SelectionCanvas {
    pub fn to_pixel(self, p: PointF64) -> PointF64 {
        PointF64::new(
            (p.x - self.bounds.x) * self.width as f64 / self.bounds.width,
            (p.y - self.bounds.y) * self.height as f64 / self.bounds.height,
        )
    }
    pub fn scale(self) -> f64 {
        self.width as f64 / self.bounds.width
    }
}

fn selection_hits<'a>(
    monitors: impl Iterator<Item = &'a MonitorInfo>,
    selection: LogicalRect,
) -> impl Iterator<Item = (&'a MonitorInfo, LogicalRect, PhysicalRect)> {
    monitors.filter_map(move |m| {
        let intersection = selection.intersect(&m.logical_bounds)?;
        Some((m, intersection, m.logical_to_source_pixels(intersection)?))
    })
}

fn selection_scale<'a>(
    mut monitors: impl Iterator<Item = &'a MonitorInfo>,
    start: PointF64,
    first: &MonitorInfo,
) -> f64 {
    monitors
        .find(|m| m.logical_bounds.contains_point_inclusive(start))
        .unwrap_or(first)
        .scale_factor
}

pub fn selection_canvas<'a>(
    monitors: impl Iterator<Item = &'a MonitorInfo> + Clone,
    selection: LogicalRect,
    start: PointF64,
) -> Option<SelectionCanvas> {
    let mut hits = selection_hits(monitors.clone(), selection);
    let (first, _, src) = hits.next()?;
    if hits.next().is_none() {
        let b = first.logical_bounds;
        let dx = b.width / first.physical_width as f64;
        let dy = b.height / first.physical_height as f64;
        return Some(SelectionCanvas {
            bounds: LogicalRect::new(
                b.x + src.x as f64 * dx,
                b.y + src.y as f64 * dy,
                src.width as f64 * dx,
                src.height as f64 * dy,
            ),
            width: src.width,
            height: src.height,
        });
    }
    let scale = selection_scale(monitors, start, first);
    let width = (selection.width * scale).round().max(1.0) as u32;
    let height = (selection.height * scale).round().max(1.0) as u32;
    Some(SelectionCanvas {
        bounds: LogicalRect::new(
            selection.x,
            selection.y,
            width as f64 / scale,
            height as f64 / scale,
        ),
        width,
        height,
    })
}

/// Maps a logical selection rectangle across one or more monitors following the PxPaste spec:
/// - Intersect selection with each monitor's logical bounds, then map to native pixels.
/// - Single-monitor selection preserves exact native source pixel resolution.
/// - Multi-monitor mixed-DPI selection builds the canvas using the scale factor of the monitor
///   containing `start_point`, placing each monitor's slice flush against adjacent boundaries.
pub fn map_selection_across_monitors(
    monitors: &[MonitorInfo],
    selection: LogicalRect,
    start_point: PointF64,
) -> Option<SelectionMapping> {
    if selection.is_empty() || monitors.is_empty() {
        return None;
    }

    let hits: Vec<_> = selection_hits(monitors.iter(), selection).collect();
    if hits.is_empty() {
        return None;
    }

    // Single-monitor path: preserve exact native pixel resolution without resampling.
    if hits.len() == 1 {
        let (monitor, intersection, src_px) = hits[0];
        let dest_px = PhysicalRect::new(0, 0, src_px.width, src_px.height);
        return Some(SelectionMapping {
            logical_selection: intersection,
            canvas_width: src_px.width,
            canvas_height: src_px.height,
            canvas_scale_factor: monitor.scale_factor,
            slices: vec![MonitorSlice {
                monitor_id: monitor.id.clone(),
                logical_intersection: intersection,
                source_pixel_rect: src_px,
                dest_pixel_rect: dest_px,
                source_scale_factor: monitor.scale_factor,
            }],
        });
    }

    // Multi-monitor path: determine canvas scale from monitor containing start_point.
    let anchor_scale = selection_scale(monitors.iter(), start_point, hits[0].0);

    let canvas_width = (selection.width * anchor_scale).round().max(1.0) as u32;
    let canvas_height = (selection.height * anchor_scale).round().max(1.0) as u32;

    let mut slices = Vec::with_capacity(hits.len());
    for (monitor, intersection, src_px) in hits {
        let dest_left = ((intersection.x - selection.x) * anchor_scale)
            .round()
            .clamp(0.0, canvas_width as f64) as u32;
        let dest_top = ((intersection.y - selection.y) * anchor_scale)
            .round()
            .clamp(0.0, canvas_height as f64) as u32;
        let dest_right = ((intersection.right() - selection.x) * anchor_scale)
            .round()
            .clamp(0.0, canvas_width as f64) as u32;
        let dest_bottom = ((intersection.bottom() - selection.y) * anchor_scale)
            .round()
            .clamp(0.0, canvas_height as f64) as u32;

        let dest_w = dest_right.saturating_sub(dest_left);
        let dest_h = dest_bottom.saturating_sub(dest_top);
        if dest_w == 0 || dest_h == 0 {
            continue;
        }

        slices.push(MonitorSlice {
            monitor_id: monitor.id.clone(),
            logical_intersection: intersection,
            source_pixel_rect: src_px,
            dest_pixel_rect: PhysicalRect::new(dest_left as i32, dest_top as i32, dest_w, dest_h),
            source_scale_factor: monitor.scale_factor,
        });
    }

    if slices.is_empty() {
        return None;
    }

    Some(SelectionMapping {
        logical_selection: selection,
        canvas_width,
        canvas_height,
        canvas_scale_factor: anchor_scale,
        slices,
    })
}

/// Composes the final RGBA image for a logical selection from per-monitor snapshots.
pub fn compose_selection_image(
    snapshots: &[MonitorSnapshot],
    selection: LogicalRect,
    start_point: PointF64,
) -> Option<(RgbaImage, SelectionMapping)> {
    let monitors: Vec<MonitorInfo> = snapshots.iter().map(|s| s.monitor.clone()).collect();
    let mapping = map_selection_across_monitors(&monitors, selection, start_point)?;

    let mut canvas = RgbaImage::new_transparent(mapping.canvas_width, mapping.canvas_height);

    for slice in &mapping.slices {
        let Some(snapshot) = snapshots.iter().find(|s| s.monitor.id == slice.monitor_id) else {
            continue;
        };
        blit_slice_bilinear(
            &snapshot.image,
            slice.source_pixel_rect,
            &mut canvas,
            slice.dest_pixel_rect,
        );
    }

    Some((canvas, mapping))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum SelectionShape {
    Rect { rect: LogicalRect },
    MultiRect { rects: Vec<LogicalRect> },
    Polygon { points: Vec<PointF64> },
}

impl SelectionShape {
    pub fn bounding_rect(&self) -> Option<LogicalRect> {
        match self {
            SelectionShape::Rect { rect } => (!rect.is_empty()).then_some(*rect),
            SelectionShape::MultiRect { rects } => {
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                let mut any = false;
                for r in rects {
                    if !r.is_empty() {
                        any = true;
                        min_x = min_x.min(r.x);
                        min_y = min_y.min(r.y);
                        max_x = max_x.max(r.right());
                        max_y = max_y.max(r.bottom());
                    }
                }
                any.then(|| LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }
            SelectionShape::Polygon { points } => {
                if points.len() < 3 {
                    return None;
                }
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
                let r = LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y);
                (!r.is_empty()).then_some(r)
            }
        }
    }

    pub fn contains_logical_point(&self, pt: PointF64) -> bool {
        match self {
            SelectionShape::Rect { rect } => rect.contains_point_inclusive(pt),
            SelectionShape::MultiRect { rects } => {
                rects.iter().any(|r| r.contains_point_inclusive(pt))
            }
            SelectionShape::Polygon { points } => point_in_polygon(pt, points),
        }
    }
}

pub fn point_in_polygon(pt: PointF64, polygon: &[PointF64]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let pi = polygon[i];
        let pj = polygon[j];
        let intersects = ((pi.y > pt.y) != (pj.y > pt.y))
            && (pt.x < (pj.x - pi.x) * (pt.y - pi.y) / ((pj.y - pi.y) + 1e-12) + pi.x);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Composes a rectangular, multi-region, or freeform polygon selection, preserving
/// full transparency (`alpha = 0`) outside the selected shapes/between disjoint regions.
pub fn compose_shaped_selection_image(
    snapshots: &[MonitorSnapshot],
    shape: &SelectionShape,
    start_point: PointF64,
) -> Option<(RgbaImage, SelectionMapping)> {
    let bounds = shape.bounding_rect()?;
    let (mut img, mapping) = compose_selection_image(snapshots, bounds, start_point)?;

    if matches!(shape, SelectionShape::Rect { .. }) {
        return Some((img, mapping));
    }

    let canvas = selection_canvas(snapshots.iter().map(|s| &s.monitor), bounds, start_point)?;
    let dx = canvas.bounds.width / img.width as f64;
    let dy = canvas.bounds.height / img.height as f64;
    for py in 0..img.height {
        let ly = canvas.bounds.y + (py as f64 + 0.5) * dy;
        for px in 0..img.width {
            let lx = canvas.bounds.x + (px as f64 + 0.5) * dx;
            if !shape.contains_logical_point(PointF64::new(lx, ly)) {
                img.set_pixel(px, py, [0, 0, 0, 0]);
            }
        }
    }
    Some((img, mapping))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegionHistoryEntry {
    pub id: String,
    pub bounds: LogicalRect,
    pub label: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Samples a pixel color at a global logical desktop coordinate from frozen snapshots.
pub fn sample_pixel_at_logical_point(
    snapshots: &[MonitorSnapshot],
    point: PointF64,
) -> Option<SampledColor> {
    for snapshot in snapshots {
        if let Some((px, py)) = snapshot.monitor.logical_point_to_pixel(point) {
            if let Some([r, g, b, a]) = snapshot.image.get_pixel(px, py) {
                return Some(SampledColor {
                    r,
                    g,
                    b,
                    a,
                    physical_x: px,
                    physical_y: py,
                });
            }
        }
    }
    None
}

fn blit_slice_bilinear(
    src: &RgbaImage,
    src_rect: PhysicalRect,
    dst: &mut RgbaImage,
    dst_rect: PhysicalRect,
) {
    if src_rect.width == 0 || src_rect.height == 0 || dst_rect.width == 0 || dst_rect.height == 0 {
        return;
    }

    let sx0 = src_rect.x.max(0) as u32;
    let sy0 = src_rect.y.max(0) as u32;
    let dx0 = dst_rect.x.max(0) as u32;
    let dy0 = dst_rect.y.max(0) as u32;

    // Fast path: 1:1 native pixel copy when dimensions match (single monitor or equal DPI).
    if src_rect.width == dst_rect.width && src_rect.height == dst_rect.height {
        let copy_w = src_rect
            .width
            .min(src.width.saturating_sub(sx0))
            .min(dst.width.saturating_sub(dx0));
        let copy_h = src_rect
            .height
            .min(src.height.saturating_sub(sy0))
            .min(dst.height.saturating_sub(dy0));

        for row in 0..copy_h {
            let src_start = (((sy0 + row) * src.width + sx0) * 4) as usize;
            let dst_start = (((dy0 + row) * dst.width + dx0) * 4) as usize;
            let len = (copy_w * 4) as usize;
            dst.pixels[dst_start..dst_start + len]
                .copy_from_slice(&src.pixels[src_start..src_start + len]);
        }
        return;
    }

    // Resampling path for mixed-DPI cross-monitor slices (bilinear interpolation).
    let max_sx = (sx0 + src_rect.width).min(src.width).saturating_sub(1);
    let max_sy = (sy0 + src_rect.height).min(src.height).saturating_sub(1);

    for dy in 0..dst_rect.height {
        let out_y = dy0 + dy;
        if out_y >= dst.height {
            break;
        }
        let fy = sy0 as f64 + ((dy as f64 + 0.5) * src_rect.height as f64 / dst_rect.height as f64)
            - 0.5;
        let fy_clamped = fy.clamp(sy0 as f64, max_sy as f64);
        let y0 = fy_clamped.floor() as u32;
        let y1 = (y0 + 1).min(max_sy);
        let wy = fy_clamped - y0 as f64;

        for dx in 0..dst_rect.width {
            let out_x = dx0 + dx;
            if out_x >= dst.width {
                break;
            }
            let fx = sx0 as f64
                + ((dx as f64 + 0.5) * src_rect.width as f64 / dst_rect.width as f64)
                - 0.5;
            let fx_clamped = fx.clamp(sx0 as f64, max_sx as f64);
            let x0 = fx_clamped.floor() as u32;
            let x1 = (x0 + 1).min(max_sx);
            let wx = fx_clamped - x0 as f64;

            let c00 = src.get_pixel(x0, y0).unwrap_or([0, 0, 0, 255]);
            let c10 = src.get_pixel(x1, y0).unwrap_or(c00);
            let c01 = src.get_pixel(x0, y1).unwrap_or(c00);
            let c11 = src.get_pixel(x1, y1).unwrap_or(c00);

            let mut out = [0u8; 4];
            for ch in 0..4 {
                let top = c00[ch] as f64 * (1.0 - wx) + c10[ch] as f64 * wx;
                let bot = c01[ch] as f64 * (1.0 - wx) + c11[ch] as f64 * wx;
                out[ch] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
            dst.set_pixel(out_x, out_y, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_monitor(
        id: &str,
        lx: f64,
        ly: f64,
        lw: f64,
        lh: f64,
        scale: f64,
        is_primary: bool,
    ) -> MonitorInfo {
        MonitorInfo {
            id: id.to_string(),
            name: id.to_string(),
            logical_bounds: LogicalRect::new(lx, ly, lw, lh),
            physical_x: (lx * scale).round() as i32,
            physical_y: (ly * scale).round() as i32,
            physical_width: (lw * scale).round() as u32,
            physical_height: (lh * scale).round() as u32,
            scale_factor: scale,
            rotation: MonitorRotation::Deg0,
            is_primary,
        }
    }

    #[test]
    fn annotation_pixels_track_the_clipped_native_crop_on_a_mixed_dpi_desktop() {
        // Windows normalizes the secondary monitor's logical bounds to the
        // primary's 125% scale, despite its own 200% DPI setting.
        let mut m = make_monitor("secondary", -800.0, 0.0, 800.0, 600.0, 1.25, false);
        m.scale_factor = 2.0;
        let monitors = [m];
        let start = PointF64::new(-810.0, -8.0);
        let selection = LogicalRect::new(start.x, start.y, 410.2, 208.2);
        let doc = selection_canvas(monitors.iter(), selection, start).unwrap();
        let mapping = map_selection_across_monitors(&monitors, selection, start).unwrap();
        assert_eq!(
            (doc.width, doc.height),
            (mapping.canvas_width, mapping.canvas_height)
        );
        assert_eq!(
            doc.to_pixel(PointF64::new(-800.0, 0.0)),
            PointF64::new(0.0, 0.0)
        );
        assert_eq!(
            doc.to_pixel(PointF64::new(-404.0, 196.0)),
            PointF64::new(495.0, 245.0)
        );
        assert_eq!(
            doc.to_pixel(PointF64::new(-400.0, 200.0)),
            PointF64::new(500.0, 250.0)
        );
    }

    #[test]
    fn single_monitor_preserves_native_resolution() {
        let m1 = make_monitor("primary", 0.0, 0.0, 1280.0, 720.0, 1.5, true);
        let sel = LogicalRect::new(100.0, 100.0, 200.0, 100.0);
        let mapping = map_selection_across_monitors(&[m1], sel, PointF64::new(100.0, 100.0))
            .expect("mapping");

        assert_eq!(mapping.canvas_scale_factor, 1.5);
        assert_eq!(mapping.canvas_width, 300);
        assert_eq!(mapping.canvas_height, 150);
        assert_eq!(mapping.slices.len(), 1);
        assert_eq!(
            mapping.slices[0].source_pixel_rect,
            PhysicalRect::new(150, 150, 300, 150)
        );
        assert_eq!(
            mapping.slices[0].dest_pixel_rect,
            PhysicalRect::new(0, 0, 300, 150)
        );
    }

    #[test]
    fn mixed_dpi_cross_monitor_uses_start_point_scale_and_no_seam() {
        // Left secondary monitor at negative x, 100% DPI (1920x1080)
        // Right primary monitor at x=0, 150% DPI (logical 1280x720 -> physical 1920x1080)
        let left = make_monitor("left", -1920.0, 0.0, 1920.0, 1080.0, 1.0, false);
        let right = make_monitor("right", 0.0, 0.0, 1280.0, 720.0, 1.5, true);
        let monitors = vec![left, right];

        // Selection starts on right monitor (150% DPI) and drags into left monitor (100% DPI)
        let sel = LogicalRect::new(-100.0, 100.0, 300.0, 200.0);
        let start_on_right = PointF64::new(200.0, 100.0);
        let mapping = map_selection_across_monitors(&monitors, sel, start_on_right).unwrap();

        assert_eq!(mapping.canvas_scale_factor, 1.5);
        assert_eq!(mapping.canvas_width, 450);
        assert_eq!(mapping.canvas_height, 300);
        assert_eq!(mapping.slices.len(), 2);

        let s_left = mapping
            .slices
            .iter()
            .find(|s| s.monitor_id == "left")
            .unwrap();
        let s_right = mapping
            .slices
            .iter()
            .find(|s| s.monitor_id == "right")
            .unwrap();

        // Adjacent boundaries meet with zero gap or overlap
        assert_eq!(s_left.dest_pixel_rect.x, 0);
        assert_eq!(s_left.dest_pixel_rect.width, 150);
        assert_eq!(s_right.dest_pixel_rect.x, 150);
        assert_eq!(s_right.dest_pixel_rect.width, 300);
        assert_eq!(
            s_left.dest_pixel_rect.width + s_right.dest_pixel_rect.width,
            mapping.canvas_width
        );

        // If selection starts on left monitor (100% DPI), canvas uses 1.0 scale
        let start_on_left = PointF64::new(-100.0, 100.0);
        let mapping_left = map_selection_across_monitors(&monitors, sel, start_on_left).unwrap();
        assert_eq!(mapping_left.canvas_scale_factor, 1.0);
        assert_eq!(mapping_left.canvas_width, 300);
        assert_eq!(mapping_left.canvas_height, 200);
    }

    #[test]
    fn compose_selection_across_negative_monitor_blits_distinct_colors() {
        let left_m = make_monitor("left", -100.0, 0.0, 100.0, 100.0, 1.0, false);
        let right_m = make_monitor("right", 0.0, 0.0, 100.0, 100.0, 2.0, true);

        let left_img = RgbaImage::new_filled(100, 100, [255, 0, 0, 255]);
        let right_img = RgbaImage::new_filled(200, 200, [0, 0, 255, 255]);

        let snapshots = vec![
            MonitorSnapshot {
                monitor: left_m,
                image: left_img,
            },
            MonitorSnapshot {
                monitor: right_m,
                image: right_img,
            },
        ];

        let sel = LogicalRect::new(-50.0, 10.0, 100.0, 40.0);
        let (composed, mapping) =
            compose_selection_image(&snapshots, sel, PointF64::new(20.0, 20.0)).unwrap();

        assert_eq!(mapping.canvas_scale_factor, 2.0);
        assert_eq!(composed.width, 200);
        assert_eq!(composed.height, 80);
        // Left half should be red, right half should be blue
        assert_eq!(composed.get_pixel(10, 10), Some([255, 0, 0, 255]));
        assert_eq!(composed.get_pixel(99, 10), Some([255, 0, 0, 255]));
        assert_eq!(composed.get_pixel(100, 10), Some([0, 0, 255, 255]));
        assert_eq!(composed.get_pixel(190, 10), Some([0, 0, 255, 255]));
    }

    #[test]
    fn multi_rect_and_polygon_selection_preserve_transparent_gaps() {
        let mon = make_monitor("m1", 0.0, 0.0, 100.0, 100.0, 1.0, true);
        let img = RgbaImage::new_filled(100, 100, [40, 160, 220, 255]);
        let snaps = vec![MonitorSnapshot {
            monitor: mon,
            image: img,
        }];

        // Two disjoint rectangles with a transparent gap in the middle
        let shape = SelectionShape::MultiRect {
            rects: vec![
                LogicalRect::new(10.0, 10.0, 20.0, 20.0),
                LogicalRect::new(50.0, 10.0, 20.0, 20.0),
            ],
        };
        let (out, _) = compose_shaped_selection_image(&snaps, &shape, PointF64::new(10.0, 10.0))
            .expect("multi-rect compose");
        assert_eq!(out.width, 60);
        assert_eq!(out.height, 20);
        assert_eq!(out.get_pixel(5, 5), Some([40, 160, 220, 255]));
        assert_eq!(out.get_pixel(30, 10), Some([0, 0, 0, 0])); // Transparent gap preserved!
        assert_eq!(out.get_pixel(50, 5), Some([40, 160, 220, 255]));

        // Triangle polygon
        let poly = SelectionShape::Polygon {
            points: vec![
                PointF64::new(20.0, 10.0),
                PointF64::new(60.0, 50.0),
                PointF64::new(20.0, 50.0),
            ],
        };
        let (pout, _) = compose_shaped_selection_image(&snaps, &poly, PointF64::new(20.0, 10.0))
            .expect("polygon compose");
        // Bottom-left inside triangle -> opaque; top-right outside triangle -> transparent
        assert_eq!(pout.get_pixel(5, 35), Some([40, 160, 220, 255]));
        assert_eq!(pout.get_pixel(35, 5), Some([0, 0, 0, 0]));
    }
}
