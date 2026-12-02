pub mod barcode;
pub mod exporters;
pub mod inpaint;
pub mod ocr;
pub mod pdf;
pub mod recorder;
pub mod stitch;

use std::fs::File;
use std::io::{Cursor, Write};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat};
use pxpaste_core::document::RgbaImage;
use pxpaste_core::settings::ExportFormat;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MediaError {
    #[error("encode error: {0}")]
    Encode(String),
    #[error("decode error: {0}")]
    Decode(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type MediaResult<T> = Result<T, MediaError>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ExportOptions {
    pub format: ExportFormat,
    /// JPEG quality in range 1..=100.
    pub jpeg_quality: u8,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            format: ExportFormat::Png,
            jpeg_quality: 92,
        }
    }
}

/// Encodes an `RgbaImage` into the requested file format.
/// For JPEG, alpha pixels are composited onto a white background before encoding.
pub fn encode_image(img: &RgbaImage, options: ExportOptions) -> MediaResult<Vec<u8>> {
    let raw = image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .ok_or_else(|| MediaError::Encode("invalid RGBA buffer dimensions".into()))?;

    match options.format {
        ExportFormat::Png => {
            let mut buf = Cursor::new(Vec::new());
            raw.write_to(&mut buf, ImageFormat::Png)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
            Ok(buf.into_inner())
        }
        ExportFormat::Jpeg => {
            let rgb = flatten_rgba_to_rgb_white(img);
            let mut out = Vec::new();
            let quality = options.jpeg_quality.clamp(1, 100);
            let mut encoder = JpegEncoder::new_with_quality(&mut out, quality);
            encoder
                .encode(&rgb, img.width, img.height, image::ExtendedColorType::Rgb8)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
            Ok(out)
        }
        ExportFormat::Tiff => {
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(raw)
                .write_to(&mut buf, ImageFormat::Tiff)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
            Ok(buf.into_inner())
        }
        ExportFormat::Webp => {
            let mut buf = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(raw)
                .write_to(&mut buf, ImageFormat::WebP)
                .map_err(|e| MediaError::Encode(e.to_string()))?;
            Ok(buf.into_inner())
        }
    }
}

pub fn save_image_to_path(
    img: &RgbaImage,
    path: impl AsRef<Path>,
    options: ExportOptions,
) -> MediaResult<usize> {
    let path = path.as_ref();
    let format = infer_format_from_extension(path).unwrap_or(options.format);
    let bytes = encode_image(
        img,
        ExportOptions {
            format,
            jpeg_quality: options.jpeg_quality,
        },
    )?;
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(bytes.len())
}

pub fn infer_format_from_extension(path: &Path) -> Option<ExportFormat> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some(ExportFormat::Png),
        "jpg" | "jpeg" => Some(ExportFormat::Jpeg),
        "tif" | "tiff" => Some(ExportFormat::Tiff),
        "webp" => Some(ExportFormat::Webp),
        _ => None,
    }
}

/// Packs an `RgbaImage` with an 8-byte little-endian `[width: u32, height: u32]` header
/// followed by raw RGBA8 pixels for zero-decode, zero-base64 IPC transfer to HTML Canvas.
pub fn pack_raw_rgba_frame(img: &RgbaImage) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + img.pixels.len());
    out.extend_from_slice(&img.width.to_le_bytes());
    out.extend_from_slice(&img.height.to_le_bytes());
    out.extend_from_slice(&img.pixels);
    out
}

/// M6 #10: Encodes an image at the requested format, quality, and scale percentage, then
/// decodes the encoded bytes back to RGBA so the UI previews the EXACT compression artifacts
/// and exact output byte size; `encoded_bytes` can be written straight to disk on Save.
pub struct EncodingPreviewResult {
    pub encoded_bytes: Vec<u8>,
    pub decoded_preview: RgbaImage,
    pub output_width: u32,
    pub output_height: u32,
}

pub fn generate_encoding_preview(
    img: &RgbaImage,
    options: ExportOptions,
    scale_percent: u16,
) -> MediaResult<EncodingPreviewResult> {
    let pct = scale_percent.clamp(10, 200);
    let working = if pct == 100 {
        img.clone()
    } else {
        let new_w = ((img.width as f64 * pct as f64 / 100.0).round() as u32).max(1);
        let new_h = ((img.height as f64 * pct as f64 / 100.0).round() as u32).max(1);
        let raw = image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
            .ok_or_else(|| MediaError::Encode("invalid source dims".into()))?;
        let resized =
            image::imageops::resize(&raw, new_w, new_h, image::imageops::FilterType::Lanczos3);
        RgbaImage::new(new_w, new_h, resized.into_raw())
    };

    let encoded_bytes = encode_image(&working, options)?;
    let decoded_dyn =
        image::load_from_memory(&encoded_bytes).map_err(|e| MediaError::Decode(e.to_string()))?;
    let decoded_rgba = decoded_dyn.to_rgba8();
    let (dw, dh) = decoded_rgba.dimensions();
    Ok(EncodingPreviewResult {
        encoded_bytes,
        decoded_preview: RgbaImage::new(dw, dh, decoded_rgba.into_raw()),
        output_width: dw,
        output_height: dh,
    })
}

pub(crate) fn flatten_rgba_to_rgb_white(img: &RgbaImage) -> Vec<u8> {
    let pixel_count = (img.width as usize) * (img.height as usize);
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in img.pixels.as_chunks::<4>().0 {
        let a = px[3] as f32 / 255.0;
        let inv = 1.0 - a;
        let r = (px[0] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let g = (px[1] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        let b = (px[2] as f32 * a + 255.0 * inv).round().clamp(0.0, 255.0) as u8;
        rgb.push(r);
        rgb.push(g);
        rgb.push(b);
    }
    rgb
}

/// Reserved M3 OCR text box model sharing source-image coordinates.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrTextBox {
    pub text: String,
    pub confidence: f32,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Reserved M3 offline OCR engine interface (implemented in M3 with ONNX Runtime CPU).
pub trait OcrEngine: Send + Sync {
    fn recognize(&self, image: &RgbaImage) -> MediaResult<Vec<OcrTextBox>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_png_jpeg_and_raw_frame() {
        let img = RgbaImage::new_filled(16, 10, [30, 144, 255, 255]);

        let png = encode_image(
            &img,
            ExportOptions {
                format: ExportFormat::Png,
                jpeg_quality: 90,
            },
        )
        .unwrap();
        assert_eq!(&png[0..4], &[0x89, b'P', b'N', b'G']);

        let jpg = encode_image(
            &img,
            ExportOptions {
                format: ExportFormat::Jpeg,
                jpeg_quality: 90,
            },
        )
        .unwrap();
        assert_eq!(&jpg[0..2], &[0xFF, 0xD8]);

        let frame = pack_raw_rgba_frame(&img);
        assert_eq!(frame.len(), 8 + 16 * 10 * 4);
        assert_eq!(u32::from_le_bytes(frame[0..4].try_into().unwrap()), 16);
        assert_eq!(u32::from_le_bytes(frame[4..8].try_into().unwrap()), 10);
    }
}
