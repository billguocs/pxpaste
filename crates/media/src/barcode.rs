use std::collections::HashSet;

use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::LogicalRect;
use rxing::common::HybridBinarizer;
use rxing::multi::{GenericMultipleBarcodeReader, MultipleBarcodeReader};
use rxing::{
    BarcodeFormat, BinaryBitmap, DecodeHints, Luma8LuminanceSource, MultiFormatReader, RXingResult,
    Reader,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarcodeFormatInfo {
    pub id: &'static str,
    pub label: &'static str,
    pub category: &'static str,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecodedBarcode {
    pub format: String,
    pub text: String,
    pub bounds: LogicalRect,
    pub rotation_deg: u16,
}

/// Compile-time supported barcode format manifest covering M3 QR Code and M6 #12 industrial barcodes.
pub fn supported_barcode_formats() -> Vec<BarcodeFormatInfo> {
    vec![
        BarcodeFormatInfo {
            id: "QR_CODE",
            label: "QR Code",
            category: "2D",
        },
        BarcodeFormatInfo {
            id: "CODE_128",
            label: "Code 128",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "CODE_39",
            label: "Code 39",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "CODE_93",
            label: "Code 93",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "EAN_8",
            label: "EAN-8",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "EAN_13",
            label: "EAN-13",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "UPC_A",
            label: "UPC-A",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "UPC_E",
            label: "UPC-E",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "ITF",
            label: "ITF (Interleaved 2 of 5)",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "CODABAR",
            label: "Codabar",
            category: "1D",
        },
        BarcodeFormatInfo {
            id: "DATA_MATRIX",
            label: "Data Matrix",
            category: "2D",
        },
        BarcodeFormatInfo {
            id: "PDF_417",
            label: "PDF417",
            category: "2D",
        },
        BarcodeFormatInfo {
            id: "AZTEC",
            label: "Aztec",
            category: "2D",
        },
    ]
}

fn default_hints() -> DecodeHints {
    let mut formats = HashSet::new();
    formats.insert(BarcodeFormat::QR_CODE);
    formats.insert(BarcodeFormat::CODE_128);
    formats.insert(BarcodeFormat::CODE_39);
    formats.insert(BarcodeFormat::CODE_93);
    formats.insert(BarcodeFormat::EAN_8);
    formats.insert(BarcodeFormat::EAN_13);
    formats.insert(BarcodeFormat::UPC_A);
    formats.insert(BarcodeFormat::UPC_E);
    formats.insert(BarcodeFormat::ITF);
    formats.insert(BarcodeFormat::CODABAR);
    formats.insert(BarcodeFormat::DATA_MATRIX);
    formats.insert(BarcodeFormat::PDF_417);
    formats.insert(BarcodeFormat::AZTEC);

    DecodeHints {
        TryHarder: Some(true),
        AlsoInverted: Some(true),
        PossibleFormats: Some(formats),
        ..Default::default()
    }
}

fn rgba_to_luma(img: &RgbaImage) -> Vec<u8> {
    let mut luma = Vec::with_capacity((img.width as usize) * (img.height as usize));
    for px in img.pixels.as_chunks::<4>().0 {
        // Standard Rec.601 luminance composited onto white for transparent barcodes
        let a = px[3] as f32 / 255.0;
        let inv = 1.0 - a;
        let r = px[0] as f32 * a + 255.0 * inv;
        let g = px[1] as f32 * a + 255.0 * inv;
        let b = px[2] as f32 * a + 255.0 * inv;
        let y = (0.299 * r + 0.587 * g + 0.114 * b)
            .round()
            .clamp(0.0, 255.0) as u8;
        luma.push(y);
    }
    luma
}

fn rotate_luma_90_cw(luma: &[u8], w: u32, h: u32) -> (Vec<u8>, u32, u32) {
    let nw = h;
    let nh = w;
    let mut out = vec![0u8; luma.len()];
    for y in 0..h {
        for x in 0..w {
            let nx = h - 1 - y;
            let ny = x;
            out[(ny * nw + nx) as usize] = luma[(y * w + x) as usize];
        }
    }
    (out, nw, nh)
}

fn decode_luma_pass(luma: Vec<u8>, w: u32, h: u32, hints: &DecodeHints) -> Vec<RXingResult> {
    if let Ok(source) = Luma8LuminanceSource::new(luma.clone(), w, h) {
        let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
        let mut multi = GenericMultipleBarcodeReader::new(MultiFormatReader::default());
        if let Ok(results) = multi.decode_multiple_with_hints(&mut bitmap, hints) {
            if !results.is_empty() {
                return results;
            }
        }
    }

    // Fallback to single-barcode MultiFormatReader (some 1D/PDF417 codes decode cleanly here)
    if let Ok(source2) = Luma8LuminanceSource::new(luma, w, h) {
        let mut bitmap2 = BinaryBitmap::new(HybridBinarizer::new(source2));
        let mut reader = MultiFormatReader::default();
        if let Ok(single) = reader.decode_with_hints(&mut bitmap2, hints) {
            return vec![single];
        }
    }
    Vec::new()
}

fn map_point_from_rotation(x: f64, y: f64, rot: u16, orig_w: u32, orig_h: u32) -> (f64, f64) {
    match rot {
        90 => (y, (orig_h as f64) - 1.0 - x),
        180 => ((orig_w as f64) - 1.0 - x, (orig_h as f64) - 1.0 - y),
        270 => ((orig_w as f64) - 1.0 - y, x),
        _ => (x, y),
    }
}

fn result_to_decoded(res: &RXingResult, rot: u16, orig_w: u32, orig_h: u32) -> DecodedBarcode {
    let pts = res.getPoints();
    let bounds = if pts.is_empty() {
        LogicalRect::new(0.0, 0.0, orig_w as f64, orig_h as f64)
    } else {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for p in pts {
            let (ox, oy) = map_point_from_rotation(p.x as f64, p.y as f64, rot, orig_w, orig_h);
            min_x = min_x.min(ox);
            min_y = min_y.min(oy);
            max_x = max_x.max(ox);
            max_y = max_y.max(oy);
        }
        LogicalRect::new(
            min_x.max(0.0),
            min_y.max(0.0),
            (max_x - min_x).max(8.0),
            (max_y - min_y).max(8.0),
        )
    };

    DecodedBarcode {
        format: format!("{:?}", res.getBarcodeFormat()),
        text: res.getText().to_string(),
        bounds,
        rotation_deg: rot,
    }
}

/// Decodes one or more QR codes and industrial 1D/2D barcodes from an RGBA image,
/// automatically retrying 90-degree rotation if upright decoding yields no hits.
pub fn decode_barcodes(img: &RgbaImage) -> Vec<DecodedBarcode> {
    if img.width < 8 || img.height < 8 {
        return Vec::new();
    }
    let hints = default_hints();
    let luma0 = rgba_to_luma(img);
    let mut found = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    for res in decode_luma_pass(luma0.clone(), img.width, img.height, &hints) {
        let dec = result_to_decoded(&res, 0, img.width, img.height);
        if seen.insert((dec.format.clone(), dec.text.clone())) {
            found.push(dec);
        }
    }

    // If nothing found upright, check 90-degree rotated orientation (handles vertical 1D barcodes)
    if found.is_empty() {
        let (luma90, w90, h90) = rotate_luma_90_cw(&luma0, img.width, img.height);
        for res in decode_luma_pass(luma90, w90, h90, &hints) {
            let dec = result_to_decoded(&res, 90, img.width, img.height);
            if seen.insert((dec.format.clone(), dec.text.clone())) {
                found.push(dec);
            }
        }
    }

    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use rxing::{MultiFormatWriter, Writer};

    fn render_barcode(format: BarcodeFormat, contents: &str, w: i32, h: i32) -> RgbaImage {
        let writer = MultiFormatWriter;
        let matrix = writer
            .encode(contents, &format, w, h)
            .expect("encode barcode fixture");
        let pad = 24u32;
        let mw = matrix.width();
        let mh = matrix.height();
        let mut img = RgbaImage::new_filled(mw + pad * 2, mh + pad * 2, [255, 255, 255, 255]);
        for y in 0..mh {
            for x in 0..mw {
                if matrix.get(x, y) {
                    img.set_pixel(x + pad, y + pad, [0, 0, 0, 255]);
                }
            }
        }
        img
    }

    #[test]
    fn decodes_qr_code128_ean13_and_datamatrix_with_leading_zeros() {
        let qr = render_barcode(BarcodeFormat::QR_CODE, "https://pxpaste.dev/demo", 240, 240);
        let qr_res = decode_barcodes(&qr);
        assert!(
            qr_res.iter().any(|b| b.text == "https://pxpaste.dev/demo"),
            "QR decode failed: {qr_res:?}"
        );

        let c128 = render_barcode(BarcodeFormat::CODE_128, "001234567890", 360, 120);
        let c128_res = decode_barcodes(&c128);
        assert!(
            c128_res.iter().any(|b| b.text == "001234567890"),
            "Code128 leading-zero decode failed: {c128_res:?}"
        );

        let ean13 = render_barcode(BarcodeFormat::EAN_13, "4006381333931", 320, 120);
        let ean_res = decode_barcodes(&ean13);
        assert!(
            ean_res.iter().any(|b| b.text == "4006381333931"),
            "EAN-13 decode failed: {ean_res:?}"
        );

        let upca = render_barcode(BarcodeFormat::UPC_A, "075678164125", 320, 120);
        let upca_res = decode_barcodes(&upca);
        assert!(
            upca_res.iter().any(|b| b.text == "075678164125"),
            "UPC-A leading-zero decode failed: {upca_res:?}"
        );

        let dm = render_barcode(BarcodeFormat::DATA_MATRIX, "PX-DM-0042", 180, 180);
        let dm_res = decode_barcodes(&dm);
        assert!(
            dm_res.iter().any(|b| b.text == "PX-DM-0042"),
            "DataMatrix decode failed: {dm_res:?}"
        );
    }

    #[test]
    fn decodes_multiple_barcodes_in_one_image() {
        let left = render_barcode(BarcodeFormat::QR_CODE, "ALPHA-001", 200, 200);
        let right = render_barcode(BarcodeFormat::QR_CODE, "BETA-002", 200, 200);
        let mut combined = RgbaImage::new_filled(
            left.width + right.width + 40,
            left.height.max(right.height),
            [255, 255, 255, 255],
        );
        for y in 0..left.height {
            for x in 0..left.width {
                combined.set_pixel(x, y, left.get_pixel(x, y).unwrap());
            }
        }
        let ox = left.width + 40;
        for y in 0..right.height {
            for x in 0..right.width {
                combined.set_pixel(ox + x, y, right.get_pixel(x, y).unwrap());
            }
        }

        let results = decode_barcodes(&combined);
        let texts: Vec<&str> = results.iter().map(|r| r.text.as_str()).collect();
        assert!(
            texts.contains(&"ALPHA-001"),
            "missing ALPHA-001 in {texts:?}"
        );
        assert!(texts.contains(&"BETA-002"), "missing BETA-002 in {texts:?}");
    }
}
