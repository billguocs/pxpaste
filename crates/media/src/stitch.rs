use pxpaste_core::document::RgbaImage;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StitchDirection {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StitchFrameStatus {
    Initialized,
    Appended,
    DuplicateIgnored,
    RolledBack,
    LowConfidencePreserved,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StitchUpdate {
    pub status: StitchFrameStatus,
    pub total_width: u32,
    pub total_height: u32,
    pub frame_count: usize,
    pub confidence: f32,
    pub delta_px: i32,
}

/// M4 & M6 #6: Deterministic vertical and horizontal scrolling screenshot stitcher.
///
/// - Tracks matched intervals, scroll direction, and `visible_end` so rollback auto-trim
///   only rewinds when a backward frame re-localizes with high confidence.
/// - Preserves the last valid stitched image untouched on low-confidence frames.
pub struct LongScreenshotStitcher {
    direction: StitchDirection,
    rollback_enabled: bool,
    frame_width: u32,
    frame_height: u32,
    /// Full RGBA pixels of current stitched result (`width` x `height`).
    canvas: Option<RgbaImage>,
    /// Current logical offset (start row for vertical, start col for horizontal) of the most recent matched frame.
    last_frame_start: usize,
    frame_count: usize,
    min_confidence: f32,
}

impl LongScreenshotStitcher {
    pub fn new(direction: StitchDirection, rollback_enabled: bool) -> Self {
        Self {
            direction,
            rollback_enabled,
            frame_width: 0,
            frame_height: 0,
            canvas: None,
            last_frame_start: 0,
            frame_count: 0,
            min_confidence: 0.88,
        }
    }

    pub fn set_rollback_enabled(&mut self, enabled: bool) {
        self.rollback_enabled = enabled;
    }

    pub fn direction(&self) -> StitchDirection {
        self.direction
    }

    pub fn current_image(&self) -> Option<&RgbaImage> {
        self.canvas.as_ref()
    }

    pub fn push_frame(&mut self, frame: &RgbaImage) -> StitchUpdate {
        if frame.width == 0 || frame.height == 0 {
            return self.make_update(StitchFrameStatus::LowConfidencePreserved, 0.0, 0);
        }

        if self.canvas.is_none() {
            self.frame_width = frame.width;
            self.frame_height = frame.height;
            self.canvas = Some(frame.clone());
            self.last_frame_start = 0;
            self.frame_count = 1;
            return self.make_update(StitchFrameStatus::Initialized, 1.0, 0);
        };

        if frame.width != self.frame_width || frame.height != self.frame_height {
            return self.make_update(StitchFrameStatus::LowConfidencePreserved, 0.0, 0);
        }

        match self.direction {
            StitchDirection::Vertical => self.push_vertical(frame),
            StitchDirection::Horizontal => self.push_horizontal(frame),
        }
    }

    fn push_vertical(&mut self, frame: &RgbaImage) -> StitchUpdate {
        let existing = self.canvas.as_ref().expect("initialized canvas");
        let fw = frame.width as usize;
        let fh = frame.height as usize;
        let ch = existing.height as usize;

        // 1. Check if identical to current tail (duplicate frame)
        let tail_start = ch.saturating_sub(fh);
        let dup_score = vertical_strip_similarity(existing, tail_start, frame, 0, fh);
        if dup_score >= 0.992 {
            return self.make_update(StitchFrameStatus::DuplicateIgnored, dup_score, 0);
        }

        // 2. Forward scroll search: frame[0..overlap] matches existing[ch - overlap..ch]
        let min_overlap = (fh / 6).max(16).min(fh.saturating_sub(1));
        let max_delta = fh.saturating_sub(min_overlap);

        let mut best_delta = 0usize;
        let mut best_score = -1.0f32;

        // Coarse search step 2px then refine ±2px for high speed & exact 1px accuracy
        let mut delta = 2usize;
        while delta <= max_delta {
            let overlap = fh - delta;
            let score = vertical_strip_similarity(existing, ch - overlap, frame, 0, overlap);
            if score > best_score {
                best_score = score;
                best_delta = delta;
            }
            delta += 2;
        }
        if best_delta > 0 {
            let lo = best_delta.saturating_sub(2).max(1);
            let hi = (best_delta + 2).min(max_delta);
            for d in lo..=hi {
                let overlap = fh - d;
                let score = vertical_strip_similarity(existing, ch - overlap, frame, 0, overlap);
                if score > best_score {
                    best_score = score;
                    best_delta = d;
                }
            }
        }

        if best_delta > 0 && best_score >= self.min_confidence {
            let new_h = (ch + best_delta) as u32;
            let mut merged = Vec::with_capacity(fw * (new_h as usize) * 4);
            merged.extend_from_slice(&existing.pixels);
            let src_start_row = fh - best_delta;
            let src_byte_offset = src_start_row * fw * 4;
            merged.extend_from_slice(&frame.pixels[src_byte_offset..]);

            self.canvas = Some(RgbaImage::new(self.frame_width, new_h, merged));
            self.last_frame_start = (new_h as usize).saturating_sub(fh);
            self.frame_count += 1;
            return self.make_update(StitchFrameStatus::Appended, best_score, best_delta as i32);
        }

        // 3. M6 #6 Rollback auto-trim: search earlier canvas positions if scrolling upward
        if self.rollback_enabled && ch > fh {
            let max_pos = ch.saturating_sub(fh + 1);
            let mut best_pos = None;
            let mut best_rb_score = -1.0f32;

            let step = (fh / 32).clamp(2, 8);
            let mut pos = 0usize;
            while pos <= max_pos {
                let score = vertical_strip_similarity(existing, pos, frame, 0, fh);
                if score > best_rb_score {
                    best_rb_score = score;
                    best_pos = Some(pos);
                }
                pos += step;
            }
            if let Some(p) = best_pos {
                let lo = p.saturating_sub(step);
                let hi = (p + step).min(max_pos);
                for cand in lo..=hi {
                    let score = vertical_strip_similarity(existing, cand, frame, 0, fh);
                    if score > best_rb_score {
                        best_rb_score = score;
                        best_pos = Some(cand);
                    }
                }
            }

            if let Some(matched_pos) = best_pos {
                if best_rb_score >= 0.92 {
                    let trimmed_h = (matched_pos + fh) as u32;
                    let delta_trim = trimmed_h as i32 - ch as i32;
                    let trimmed_pixels = existing.pixels[..fw * (trimmed_h as usize) * 4].to_vec();
                    self.canvas = Some(RgbaImage::new(self.frame_width, trimmed_h, trimmed_pixels));
                    self.last_frame_start = matched_pos;
                    self.frame_count += 1;
                    return self.make_update(
                        StitchFrameStatus::RolledBack,
                        best_rb_score,
                        delta_trim,
                    );
                }
            }
        }

        self.make_update(
            StitchFrameStatus::LowConfidencePreserved,
            best_score.max(0.0),
            0,
        )
    }

    fn push_horizontal(&mut self, frame: &RgbaImage) -> StitchUpdate {
        let existing = self.canvas.as_ref().expect("initialized canvas");
        let fw = frame.width as usize;
        let fh = frame.height as usize;
        let cw = existing.width as usize;

        let tail_start = cw.saturating_sub(fw);
        let dup_score = horizontal_strip_similarity(existing, tail_start, frame, 0, fw);
        if dup_score >= 0.992 {
            return self.make_update(StitchFrameStatus::DuplicateIgnored, dup_score, 0);
        }

        let min_overlap = (fw / 6).max(16).min(fw.saturating_sub(1));
        let max_delta = fw.saturating_sub(min_overlap);

        let mut best_delta = 0usize;
        let mut best_score = -1.0f32;

        let mut delta = 2usize;
        while delta <= max_delta {
            let overlap = fw - delta;
            let score = horizontal_strip_similarity(existing, cw - overlap, frame, 0, overlap);
            if score > best_score {
                best_score = score;
                best_delta = delta;
            }
            delta += 2;
        }
        if best_delta > 0 {
            let lo = best_delta.saturating_sub(2).max(1);
            let hi = (best_delta + 2).min(max_delta);
            for d in lo..=hi {
                let overlap = fw - d;
                let score = horizontal_strip_similarity(existing, cw - overlap, frame, 0, overlap);
                if score > best_score {
                    best_score = score;
                    best_delta = d;
                }
            }
        }

        if best_delta > 0 && best_score >= self.min_confidence {
            let new_w = cw + best_delta;
            let mut merged = vec![0u8; new_w * fh * 4];
            let src_start_col = fw - best_delta;
            for y in 0..fh {
                let dst_row = y * new_w * 4;
                let old_row = y * cw * 4;
                merged[dst_row..dst_row + cw * 4]
                    .copy_from_slice(&existing.pixels[old_row..old_row + cw * 4]);
                let new_row = y * fw * 4 + src_start_col * 4;
                merged[dst_row + cw * 4..dst_row + new_w * 4]
                    .copy_from_slice(&frame.pixels[new_row..new_row + best_delta * 4]);
            }
            self.canvas = Some(RgbaImage::new(new_w as u32, self.frame_height, merged));
            self.last_frame_start = new_w.saturating_sub(fw);
            self.frame_count += 1;
            return self.make_update(StitchFrameStatus::Appended, best_score, best_delta as i32);
        }

        // Rollback auto-trim for horizontal wide tables
        if self.rollback_enabled && cw > fw {
            let max_pos = cw.saturating_sub(fw + 1);
            let mut best_pos = None;
            let mut best_rb_score = -1.0f32;
            let step = (fw / 32).clamp(2, 8);
            let mut pos = 0usize;
            while pos <= max_pos {
                let score = horizontal_strip_similarity(existing, pos, frame, 0, fw);
                if score > best_rb_score {
                    best_rb_score = score;
                    best_pos = Some(pos);
                }
                pos += step;
            }
            if let Some(p) = best_pos {
                let lo = p.saturating_sub(step);
                let hi = (p + step).min(max_pos);
                for cand in lo..=hi {
                    let score = horizontal_strip_similarity(existing, cand, frame, 0, fw);
                    if score > best_rb_score {
                        best_rb_score = score;
                        best_pos = Some(cand);
                    }
                }
            }
            if let Some(matched_pos) = best_pos {
                if best_rb_score >= 0.92 {
                    let trimmed_w = matched_pos + fw;
                    let delta_trim = trimmed_w as i32 - cw as i32;
                    let mut trimmed = vec![0u8; trimmed_w * fh * 4];
                    for y in 0..fh {
                        let dst_row = y * trimmed_w * 4;
                        let old_row = y * cw * 4;
                        trimmed[dst_row..dst_row + trimmed_w * 4]
                            .copy_from_slice(&existing.pixels[old_row..old_row + trimmed_w * 4]);
                    }
                    self.canvas =
                        Some(RgbaImage::new(trimmed_w as u32, self.frame_height, trimmed));
                    self.last_frame_start = matched_pos;
                    self.frame_count += 1;
                    return self.make_update(
                        StitchFrameStatus::RolledBack,
                        best_rb_score,
                        delta_trim,
                    );
                }
            }
        }

        self.make_update(
            StitchFrameStatus::LowConfidencePreserved,
            best_score.max(0.0),
            0,
        )
    }

    fn make_update(
        &self,
        status: StitchFrameStatus,
        confidence: f32,
        delta_px: i32,
    ) -> StitchUpdate {
        let (w, h) = self
            .canvas
            .as_ref()
            .map(|c| (c.width, c.height))
            .unwrap_or((0, 0));
        StitchUpdate {
            status,
            total_width: w,
            total_height: h,
            frame_count: self.frame_count,
            confidence,
            delta_px,
        }
    }
}

/// Computes combined similarity `0.0..=1.0` (1.0 = exact match) between vertical strips of
/// `img_a[ay..ay+rows]` and `img_b[by..by+rows]`, skipping narrow outer scrollbar margins.
fn vertical_strip_similarity(
    img_a: &RgbaImage,
    ay: usize,
    img_b: &RgbaImage,
    by: usize,
    rows: usize,
) -> f32 {
    let w = img_a.width as usize;
    if rows == 0 || w == 0 || ay + rows > img_a.height as usize || by + rows > img_b.height as usize
    {
        return 0.0;
    }
    let margin = (w / 18).min(24);
    let x_start = margin;
    let x_end = w.saturating_sub(margin).max(x_start + 1);
    let row_step = (rows / 32).clamp(1, 4);
    let col_step = ((x_end - x_start) / 48).clamp(1, 6);

    let mut sad = 0u64;
    let mut samples = 0u64;
    for r in (0..rows).step_by(row_step) {
        let off_a = (ay + r) * w * 4;
        let off_b = (by + r) * w * 4;
        for c in (x_start..x_end).step_by(col_step) {
            let ia = off_a + c * 4;
            let ib = off_b + c * 4;
            sad += (img_a.pixels[ia] as i32 - img_b.pixels[ib] as i32).unsigned_abs() as u64;
            sad +=
                (img_a.pixels[ia + 1] as i32 - img_b.pixels[ib + 1] as i32).unsigned_abs() as u64;
            sad +=
                (img_a.pixels[ia + 2] as i32 - img_b.pixels[ib + 2] as i32).unsigned_abs() as u64;
            samples += 3;
        }
    }
    if samples == 0 {
        return 0.0;
    }
    let mad = (sad as f64) / (samples as f64 * 255.0);
    (1.0 - mad).clamp(0.0, 1.0) as f32
}

fn horizontal_strip_similarity(
    img_a: &RgbaImage,
    ax: usize,
    img_b: &RgbaImage,
    bx: usize,
    cols: usize,
) -> f32 {
    let h = img_a.height as usize;
    let wa = img_a.width as usize;
    let wb = img_b.width as usize;
    if cols == 0 || h == 0 || ax + cols > wa || bx + cols > wb {
        return 0.0;
    }
    let margin = (h / 18).min(24);
    let y_start = margin;
    let y_end = h.saturating_sub(margin).max(y_start + 1);
    let col_step = (cols / 32).clamp(1, 4);
    let row_step = ((y_end - y_start) / 48).clamp(1, 6);

    let mut sad = 0u64;
    let mut samples = 0u64;
    for r in (y_start..y_end).step_by(row_step) {
        let row_a = r * wa * 4;
        let row_b = r * wb * 4;
        for c in (0..cols).step_by(col_step) {
            let ia = row_a + (ax + c) * 4;
            let ib = row_b + (bx + c) * 4;
            sad += (img_a.pixels[ia] as i32 - img_b.pixels[ib] as i32).unsigned_abs() as u64;
            sad +=
                (img_a.pixels[ia + 1] as i32 - img_b.pixels[ib + 1] as i32).unsigned_abs() as u64;
            sad +=
                (img_a.pixels[ia + 2] as i32 - img_b.pixels[ib + 2] as i32).unsigned_abs() as u64;
            samples += 3;
        }
    }
    if samples == 0 {
        return 0.0;
    }
    let mad = (sad as f64) / (samples as f64 * 255.0);
    (1.0 - mad).clamp(0.0, 1.0) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_line_numbered_page(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new_filled(w, h, [255, 255, 255, 255]);
        // Distinct non-repeating color/pattern stripes every row band so every offset is unique
        for y in 0..h {
            let band = y / 12;
            for x in 0..w {
                let r = ((band * 37 + x * 3) % 251) as u8;
                let g = ((band * 73 + y * 5) % 241) as u8;
                let b = ((band * 113 + x * 7 + y) % 233) as u8;
                img.set_pixel(x, y, [r, g, b, 255]);
            }
        }
        img
    }

    fn crop_vertical(src: &RgbaImage, y0: u32, h: u32) -> RgbaImage {
        let start = (y0 * src.width * 4) as usize;
        let len = (h * src.width * 4) as usize;
        RgbaImage::new(src.width, h, src.pixels[start..start + len].to_vec())
    }

    fn crop_horizontal(src: &RgbaImage, x0: u32, w: u32) -> RgbaImage {
        let mut pixels = vec![0u8; (w * src.height * 4) as usize];
        for y in 0..src.height {
            let src_row = ((y * src.width + x0) * 4) as usize;
            let dst_row = (y * w * 4) as usize;
            pixels[dst_row..dst_row + (w * 4) as usize]
                .copy_from_slice(&src.pixels[src_row..src_row + (w * 4) as usize]);
        }
        RgbaImage::new(w, src.height, pixels)
    }

    #[test]
    fn vertical_stitch_with_rollback_and_resume_has_zero_drift() {
        let ground_truth = make_line_numbered_page(120, 420);
        let mut stitcher = LongScreenshotStitcher::new(StitchDirection::Vertical, true);

        // Forward scroll: 0 -> 80 -> 160 -> 240 (viewport height = 160)
        assert_eq!(
            stitcher
                .push_frame(&crop_vertical(&ground_truth, 0, 160))
                .status,
            StitchFrameStatus::Initialized
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_vertical(&ground_truth, 80, 160))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_vertical(&ground_truth, 160, 160))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_vertical(&ground_truth, 240, 160))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(stitcher.current_image().unwrap().height, 400);

        // Rollback to y=120 -> canvas trims cleanly to 120 + 160 = 280
        let rb = stitcher.push_frame(&crop_vertical(&ground_truth, 120, 160));
        assert_eq!(rb.status, StitchFrameStatus::RolledBack);
        assert_eq!(rb.total_height, 280);

        // Resume forward to y=200 and y=260 -> total height 420, pixel-identical to ground truth!
        assert_eq!(
            stitcher
                .push_frame(&crop_vertical(&ground_truth, 200, 160))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_vertical(&ground_truth, 260, 160))
                .status,
            StitchFrameStatus::Appended
        );

        let final_img = stitcher.current_image().unwrap();
        assert_eq!(final_img.width, ground_truth.width);
        assert_eq!(final_img.height, ground_truth.height);
        assert_eq!(final_img.pixels, ground_truth.pixels);
    }

    #[test]
    fn horizontal_stitch_and_low_confidence_preservation() {
        let wide_table = make_line_numbered_page(380, 120);
        let mut stitcher = LongScreenshotStitcher::new(StitchDirection::Horizontal, true);

        assert_eq!(
            stitcher
                .push_frame(&crop_horizontal(&wide_table, 0, 140))
                .status,
            StitchFrameStatus::Initialized
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_horizontal(&wide_table, 80, 140))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_horizontal(&wide_table, 160, 140))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(
            stitcher
                .push_frame(&crop_horizontal(&wide_table, 240, 140))
                .status,
            StitchFrameStatus::Appended
        );
        assert_eq!(stitcher.current_image().unwrap().width, 380);
        assert_eq!(stitcher.current_image().unwrap().pixels, wide_table.pixels);

        // Unrelated black frame must NOT corrupt existing stitched result
        let junk = RgbaImage::new_filled(140, 120, [0, 0, 0, 255]);
        let upd = stitcher.push_frame(&junk);
        assert_eq!(upd.status, StitchFrameStatus::LowConfidencePreserved);
        assert_eq!(stitcher.current_image().unwrap().width, 380);
    }
}
