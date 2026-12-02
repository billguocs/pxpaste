use std::fs::File;
use std::io::Write;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use pxpaste_core::document::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::{flatten_rgba_to_rgb_white, MediaError, MediaResult};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PdfPagePreset {
    A4,
    Letter,
    FitImage,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PdfExportOptions {
    pub preset: PdfPagePreset,
    /// Page margin in PDF points (1 pt = 1/72 inch).
    pub margin_pt: f64,
    pub jpeg_quality: u8,
}

impl Default for PdfExportOptions {
    fn default() -> Self {
        Self {
            preset: PdfPagePreset::A4,
            margin_pt: 24.0,
            jpeg_quality: 92,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfPageSlice {
    pub page_index: usize,
    pub src_y: u32,
    pub src_height: u32,
    pub page_width_pt: f64,
    pub page_height_pt: f64,
    pub draw_x_pt: f64,
    pub draw_y_pt: f64,
    pub draw_width_pt: f64,
    pub draw_height_pt: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfPaginationPlan {
    pub page_count: usize,
    pub slices: Vec<PdfPageSlice>,
}

/// M6 #11: Shared pagination layout used by both UI page-count preview and PDF export.
/// Guarantees zero duplicate rows and zero dropped rows across page boundaries.
pub fn compute_pdf_pagination(img_w: u32, img_h: u32, opts: PdfExportOptions) -> PdfPaginationPlan {
    if img_w == 0 || img_h == 0 {
        return PdfPaginationPlan {
            page_count: 0,
            slices: Vec::new(),
        };
    }

    let margin = opts.margin_pt.clamp(0.0, 144.0);
    if opts.preset == PdfPagePreset::FitImage {
        let pw = (img_w as f64 * 0.75) + margin * 2.0;
        let ph = (img_h as f64 * 0.75) + margin * 2.0;
        return PdfPaginationPlan {
            page_count: 1,
            slices: vec![PdfPageSlice {
                page_index: 0,
                src_y: 0,
                src_height: img_h,
                page_width_pt: pw,
                page_height_pt: ph,
                draw_x_pt: margin,
                draw_y_pt: margin,
                draw_width_pt: img_w as f64 * 0.75,
                draw_height_pt: img_h as f64 * 0.75,
            }],
        };
    }

    let (page_w, page_h) = match opts.preset {
        PdfPagePreset::A4 => (595.28, 841.89),
        PdfPagePreset::Letter => (612.0, 792.0),
        PdfPagePreset::FitImage => unreachable!(),
    };

    let avail_w = (page_w - margin * 2.0).max(72.0);
    let avail_h = (page_h - margin * 2.0).max(72.0);

    // Fit image width to available page width, then slice vertically into non-overlapping pages
    let scale = avail_w / img_w as f64;
    let max_src_rows_per_page = (avail_h / scale).floor().max(1.0) as u32;

    let mut slices = Vec::new();
    let mut y = 0u32;
    let mut page_index = 0usize;
    while y < img_h {
        let slice_h = max_src_rows_per_page.min(img_h - y);
        let draw_w = img_w as f64 * scale;
        let draw_h = slice_h as f64 * scale;
        // PDF coordinate origin is bottom-left; align slice to top margin
        let draw_y = page_h - margin - draw_h;

        slices.push(PdfPageSlice {
            page_index,
            src_y: y,
            src_height: slice_h,
            page_width_pt: page_w,
            page_height_pt: page_h,
            draw_x_pt: margin,
            draw_y_pt: draw_y,
            draw_width_pt: draw_w,
            draw_height_pt: draw_h,
        });
        y += slice_h;
        page_index += 1;
    }

    PdfPaginationPlan {
        page_count: slices.len(),
        slices,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfExportSummary {
    pub bytes_written: usize,
    pub page_count: usize,
}

/// M6 #11: Pure-Rust PDF 1.4 writer embedding paginated JPEG slices with valid xref & trailer.
pub fn export_image_to_pdf(
    img: &RgbaImage,
    opts: PdfExportOptions,
    out_path: &Path,
) -> MediaResult<PdfExportSummary> {
    let plan = compute_pdf_pagination(img.width, img.height, opts);
    if plan.slices.is_empty() {
        return Err(MediaError::Encode(
            "cannot export empty image to PDF".into(),
        ));
    }

    let mut objects: Vec<Vec<u8>> = Vec::new();
    // Obj 1: Catalog, Obj 2: Pages
    objects.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    objects.push(Vec::new()); // placeholder for Pages dict

    let mut page_obj_ids = Vec::with_capacity(plan.slices.len());

    for slice in &plan.slices {
        // Extract exact non-overlapping vertical slice from flattened white-background RGB
        let row_bytes = (img.width as usize) * 4;
        let start = (slice.src_y as usize) * row_bytes;
        let end = start + (slice.src_height as usize) * row_bytes;
        let sub_rgba = RgbaImage::new(img.width, slice.src_height, img.pixels[start..end].to_vec());
        let rgb = flatten_rgba_to_rgb_white(&sub_rgba);
        let mut jpeg = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut jpeg, opts.jpeg_quality.clamp(40, 100));
        enc.encode(
            &rgb,
            sub_rgba.width,
            sub_rgba.height,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| MediaError::Encode(e.to_string()))?;

        // Image XObject
        let img_obj_id = objects.len() + 1;
        let mut img_obj = format!(
            "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            sub_rgba.width,
            sub_rgba.height,
            jpeg.len()
        )
        .into_bytes();
        img_obj.extend_from_slice(&jpeg);
        img_obj.extend_from_slice(b"\nendstream");
        objects.push(img_obj);

        // Content stream placing image at exact pagination coordinates
        let content_obj_id = objects.len() + 1;
        let stream_str = format!(
            "q {:.2} 0 0 {:.2} {:.2} {:.2} cm /Im0 Do Q\n",
            slice.draw_width_pt, slice.draw_height_pt, slice.draw_x_pt, slice.draw_y_pt
        );
        let content_obj = format!(
            "<< /Length {} >>\nstream\n{}endstream",
            stream_str.len(),
            stream_str
        )
        .into_bytes();
        objects.push(content_obj);

        // Page object
        let page_obj_id = objects.len() + 1;
        let page_obj = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.2} {:.2}] /Resources << /XObject << /Im0 {} 0 R >> >> /Contents {} 0 R >>",
            slice.page_width_pt, slice.page_height_pt, img_obj_id, content_obj_id
        )
        .into_bytes();
        objects.push(page_obj);
        page_obj_ids.push(page_obj_id);
    }

    let kids: String = page_obj_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[1] = format!(
        "<< /Type /Pages /Kids [{}] /Count {} >>",
        kids,
        page_obj_ids.len()
    )
    .into_bytes();

    // Serialize PDF with accurate xref byte offsets
    let mut pdf = Vec::new();
    pdf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    let mut offsets = Vec::with_capacity(objects.len());
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }

    let xref_offset = pdf.len();
    pdf.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for off in offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref_offset
        )
        .as_bytes(),
    );

    let mut f = File::create(out_path)?;
    f.write_all(&pdf)?;
    f.sync_all()?;

    Ok(PdfExportSummary {
        bytes_written: pdf.len(),
        page_count: plan.page_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paginates_narrow_long_screenshot_with_zero_dropped_or_duplicate_rows() {
        let long_img = RgbaImage::new_filled(400, 1800, [240, 244, 250, 255]);
        let opts = PdfExportOptions {
            preset: PdfPagePreset::A4,
            margin_pt: 24.0,
            jpeg_quality: 88,
        };
        let plan = compute_pdf_pagination(long_img.width, long_img.height, opts);
        assert!(plan.page_count >= 3, "expected >=3 pages for 400x1800 A4");

        // Verify contiguous non-overlapping coverage of all 1800 rows
        let mut cursor = 0u32;
        for slice in &plan.slices {
            assert_eq!(slice.src_y, cursor);
            cursor += slice.src_height;
        }
        assert_eq!(cursor, long_img.height);

        let path = std::env::temp_dir().join(format!("pxpaste_pdf_{}.pdf", uuid::Uuid::new_v4()));
        let summary = export_image_to_pdf(&long_img, opts, &path).unwrap();
        assert_eq!(summary.page_count, plan.page_count);
        let raw = std::fs::read(&path).unwrap();
        assert!(raw.starts_with(b"%PDF-1.4"));
        assert!(raw.ends_with(b"%%EOF\n"));
        let _ = std::fs::remove_file(&path);
    }
}
