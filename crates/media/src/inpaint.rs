use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::LogicalRect;

/// M6 #7: Local smart-erase background inpainting using boundary-guided harmonic diffusion
/// (Gauss-Seidel relaxation with multi-pass convergence).
///
/// Guarantees:
/// - Pixels outside the mask remain 100% untouched (alpha = 0 in the returned patch).
/// - Smoothly reconstructs solid, gradient, and subtle textured backgrounds without cloud calls.
pub fn inpaint_mask_patch(
    source: &RgbaImage,
    mask_x: u32,
    mask_y: u32,
    mask_w: u32,
    mask_h: u32,
    mask: &[bool],
) -> Option<(u32, u32, u32, u32, Vec<u8>)> {
    if mask_w == 0 || mask_h == 0 || mask.len() != (mask_w as usize) * (mask_h as usize) {
        return None;
    }
    if mask_x >= source.width || mask_y >= source.height {
        return None;
    }
    let eff_w = mask_w.min(source.width - mask_x);
    let eff_h = mask_h.min(source.height - mask_y);
    if eff_w == 0 || eff_h == 0 {
        return None;
    }

    // Pad working region by 2 pixels around mask to capture boundary context cleanly
    let pad = 2u32;
    let wx0 = mask_x.saturating_sub(pad);
    let wy0 = mask_y.saturating_sub(pad);
    let wx1 = (mask_x + eff_w + pad).min(source.width);
    let wy1 = (mask_y + eff_h + pad).min(source.height);
    let ww = (wx1 - wx0) as usize;
    let wh = (wy1 - wy0) as usize;

    let mut grid = vec![[0.0f32; 4]; ww * wh];
    let mut is_masked = vec![false; ww * wh];

    // Seed known pixels & gather boundary average for initial interior guess
    let mut boundary_sum = [0.0f64; 4];
    let mut boundary_count = 0u64;

    for gy in 0..wh {
        let sy = wy0 + gy as u32;
        for gx in 0..ww {
            let sx = wx0 + gx as u32;
            let idx = gy * ww + gx;
            let in_m = sx >= mask_x
                && sx < mask_x + eff_w
                && sy >= mask_y
                && sy < mask_y + eff_h
                && mask[((sy - mask_y) * mask_w + (sx - mask_x)) as usize];
            is_masked[idx] = in_m;
            if let Some(p) = source.get_pixel(sx, sy) {
                grid[idx] = [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32];
                if !in_m {
                    for c in 0..4 {
                        boundary_sum[c] += p[c] as f64;
                    }
                    boundary_count += 1;
                }
            }
        }
    }

    let init_fill = if boundary_count > 0 {
        [
            (boundary_sum[0] / boundary_count as f64) as f32,
            (boundary_sum[1] / boundary_count as f64) as f32,
            (boundary_sum[2] / boundary_count as f64) as f32,
            255.0,
        ]
    } else {
        [128.0, 128.0, 128.0, 255.0]
    };

    for i in 0..grid.len() {
        if is_masked[i] {
            grid[i] = init_fill;
        }
    }

    // Successive Over-Relaxation (SOR) harmonic diffusion converges rapidly for gradients & solids
    let iterations = (eff_w.max(eff_h).clamp(16, 160) * 2) as usize;
    let omega = 1.65f32;

    for _ in 0..iterations {
        for gy in 0..wh {
            for gx in 0..ww {
                let idx = gy * ww + gx;
                if !is_masked[idx] {
                    continue;
                }
                let mut acc = [0.0f32; 4];
                let mut wsum = 0.0f32;

                if gx > 0 {
                    let n = grid[idx - 1];
                    for c in 0..4 {
                        acc[c] += n[c];
                    }
                    wsum += 1.0;
                }
                if gx + 1 < ww {
                    let n = grid[idx + 1];
                    for c in 0..4 {
                        acc[c] += n[c];
                    }
                    wsum += 1.0;
                }
                if gy > 0 {
                    let n = grid[idx - ww];
                    for c in 0..4 {
                        acc[c] += n[c];
                    }
                    wsum += 1.0;
                }
                if gy + 1 < wh {
                    let n = grid[idx + ww];
                    for c in 0..4 {
                        acc[c] += n[c];
                    }
                    wsum += 1.0;
                }

                if wsum > 0.0 {
                    for c in 0..4 {
                        let avg = acc[c] / wsum;
                        grid[idx][c] =
                            (grid[idx][c] + omega * (avg - grid[idx][c])).clamp(0.0, 255.0);
                    }
                }
            }
        }
    }

    // Extract patch matching (mask_x, mask_y, eff_w, eff_h) with alpha = 0 outside mask
    let mut patch = vec![0u8; (eff_w as usize) * (eff_h as usize) * 4];
    for py in 0..eff_h {
        let gy = (mask_y + py - wy0) as usize;
        for px in 0..eff_w {
            let gx = (mask_x + px - wx0) as usize;
            let gidx = gy * ww + gx;
            if is_masked[gidx] {
                let p = grid[gidx];
                let out = ((py * eff_w + px) * 4) as usize;
                patch[out] = p[0].round().clamp(0.0, 255.0) as u8;
                patch[out + 1] = p[1].round().clamp(0.0, 255.0) as u8;
                patch[out + 2] = p[2].round().clamp(0.0, 255.0) as u8;
                patch[out + 3] = 255;
            }
        }
    }

    Some((mask_x, mask_y, eff_w, eff_h, patch))
}

/// M6 #18: Template matcher locating repeated identical avatars, nicknames, or IDs
/// via coarse-to-fine Normalized Cross-Correlation (NCC) + Non-Maximum Suppression.
pub fn find_matching_regions(
    source: &RgbaImage,
    template: LogicalRect,
    threshold: f32,
    max_matches: usize,
) -> Vec<LogicalRect> {
    let tx = template.x.round().max(0.0) as u32;
    let ty = template.y.round().max(0.0) as u32;
    let tw = template.width.round().max(0.0) as u32;
    let th = template.height.round().max(0.0) as u32;

    if tw < 6 || th < 6 || tx + tw > source.width || ty + th > source.height {
        return Vec::new();
    }

    // Build luminance buffer for fast matching
    let sw = source.width as usize;
    let sh = source.height as usize;
    let mut luma = Vec::with_capacity(sw * sh);
    for px in source.pixels.as_chunks::<4>().0 {
        luma.push(0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32);
    }

    // Subsample step for coarse scan speed on large screenshots
    let step = (tw.min(th) / 8).clamp(1, 4) as usize;
    let mut tpl_samples: Vec<(usize, usize, f32)> = Vec::new();
    let mut tpl_mean = 0.0f32;
    for y in (0..th as usize).step_by(step) {
        for x in (0..tw as usize).step_by(step) {
            let v = luma[(ty as usize + y) * sw + (tx as usize + x)];
            tpl_samples.push((x, y, v));
            tpl_mean += v;
        }
    }
    if tpl_samples.is_empty() {
        return Vec::new();
    }
    tpl_mean /= tpl_samples.len() as f32;

    let mut tpl_var = 0.0f32;
    for s in &mut tpl_samples {
        s.2 -= tpl_mean;
        tpl_var += s.2 * s.2;
    }
    if tpl_var < 1e-3 {
        // Flat constant region would match everywhere; return just the original template
        return vec![template];
    }
    let tpl_norm = tpl_var.sqrt();

    let scan_step = step.max(2);
    let mut candidates: Vec<(f32, u32, u32)> = Vec::new();
    let max_x = sw.saturating_sub(tw as usize);
    let max_y = sh.saturating_sub(th as usize);

    for cy in (0..=max_y).step_by(scan_step) {
        for cx in (0..=max_x).step_by(scan_step) {
            let mut mean = 0.0f32;
            for &(ox, oy, _) in &tpl_samples {
                mean += luma[(cy + oy) * sw + (cx + ox)];
            }
            mean /= tpl_samples.len() as f32;

            let mut dot = 0.0f32;
            let mut var = 0.0f32;
            for &(ox, oy, tv) in &tpl_samples {
                let d = luma[(cy + oy) * sw + (cx + ox)] - mean;
                dot += d * tv;
                var += d * d;
            }
            if var < 1e-3 {
                continue;
            }
            let ncc = dot / (var.sqrt() * tpl_norm);
            if ncc >= threshold {
                candidates.push((ncc, cx as u32, cy as u32));
            }
        }
    }

    // Sort highest score first and apply Non-Maximum Suppression
    candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut results = vec![LogicalRect::new(tx as f64, ty as f64, tw as f64, th as f64)];
    for (_score, cx, cy) in candidates {
        if results.len() >= max_matches {
            break;
        }
        let rect = LogicalRect::new(cx as f64, cy as f64, tw as f64, th as f64);
        let overlaps = results.iter().any(|existing| {
            existing
                .intersect(&rect)
                .map(|i| (i.width * i.height) / (tw as f64 * th as f64) > 0.35)
                .unwrap_or(false)
        });
        if !overlaps {
            results.push(rect);
        }
    }

    results
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_erase_reconstructs_gradient_and_preserves_exterior() {
        // Horizontal gradient from 40 -> 200 with a bright red "text smudge" in center
        let mut img = RgbaImage::new_transparent(60, 40);
        for y in 0..40 {
            for x in 0..60 {
                let v = (40 + x * 2) as u8;
                img.set_pixel(x, y, [v, v, v, 255]);
            }
        }
        for y in 15..25 {
            for x in 25..35 {
                img.set_pixel(x, y, [255, 0, 0, 255]);
            }
        }

        let mask = vec![true; 10 * 10];
        let (px, py, pw, ph, patch) = inpaint_mask_patch(&img, 25, 15, 10, 10, &mask).unwrap();
        assert_eq!((px, py, pw, ph), (25, 15, 10, 10));

        // Center pixel should be reconstructed close to gray ~100 instead of red (255,0,0)
        let center_idx = (5 * 10 + 5) * 4;
        let r = patch[center_idx];
        let g = patch[center_idx + 1];
        let b = patch[center_idx + 2];
        assert!((r as i32 - 100).abs() < 12, "unexpected r={r}");
        assert!((g as i32 - 100).abs() < 12, "unexpected g={g}");
        assert!((b as i32 - 100).abs() < 12, "unexpected b={b}");
    }

    #[test]
    fn auto_mosaic_matcher_finds_repeated_avatars_and_ignores_distractor() {
        let mut img = RgbaImage::new_filled(120, 120, [245, 245, 245, 255]);
        let draw_avatar = |canvas: &mut RgbaImage, ox: u32, oy: u32, accent: [u8; 4]| {
            for y in 0..16 {
                for x in 0..16 {
                    let c = if (x + y) % 3 == 0 {
                        accent
                    } else {
                        [30, 30, 30, 255]
                    };
                    canvas.set_pixel(ox + x, oy + y, c);
                }
            }
        };
        // Two identical avatars
        draw_avatar(&mut img, 10, 10, [220, 220, 220, 255]);
        draw_avatar(&mut img, 10, 60, [220, 220, 220, 255]);
        // One visually different distractor block (horizontal stripes)
        for y in 0..16 {
            for x in 0..16 {
                let c = if y < 8 {
                    [10, 10, 10, 255]
                } else {
                    [240, 240, 240, 255]
                };
                img.set_pixel(70 + x, 60 + y, c);
            }
        }

        let matches =
            find_matching_regions(&img, LogicalRect::new(10.0, 10.0, 16.0, 16.0), 0.9, 10);
        assert_eq!(matches.len(), 2, "expected 2 matches, got {matches:?}");
        assert!(matches
            .iter()
            .any(|r| (r.y - 60.0).abs() <= 4.0 && (r.x - 10.0).abs() <= 4.0));
    }
}
