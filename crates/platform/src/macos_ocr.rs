use objc2::rc::{autoreleasepool, Allocated, Retained};
use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send, sel};
use objc2_core_foundation::CGRect;
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSRange, NSString};

use pxpaste_core::{document::RgbaImage, geometry::LogicalRect};
use pxpaste_media::ocr::{OcrLine, OcrResult, OcrWord};

use crate::{PlatformError, PlatformResult};

// The Vision classes are called directly to keep recognition offline and avoid a helper process.
#[link(name = "Vision", kind = "framework")]
extern "C" {}

pub fn recognize(image: &RgbaImage, language_hint: &str) -> PlatformResult<OcrResult> {
    let png = image.to_png_bytes().map_err(PlatformError::Ocr)?;
    let hint = language_hint.trim();
    let automatic = hint.is_empty() || hint.eq_ignore_ascii_case("auto");
    autoreleasepool(|_| {
        let data = NSData::with_bytes(&png);
        // Types and selectors match VNImageRequestHandler and VNRecognizeTextRequest.
        let request: Retained<AnyObject> =
            unsafe { msg_send![class!(VNRecognizeTextRequest), new] };
        let options = NSDictionary::<AnyObject, AnyObject>::new();
        let handler: Allocated<AnyObject> =
            unsafe { msg_send![class!(VNImageRequestHandler), alloc] };
        let handler: Option<Retained<AnyObject>> =
            unsafe { msg_send![handler, initWithData: &*data, options: &*options] };
        let handler = handler
            .ok_or_else(|| PlatformError::Ocr("Vision could not load this image.".into()))?;
        if !automatic {
            let tags = NSArray::from_retained_slice(&[NSString::from_str(hint)]);
            let _: () = unsafe { msg_send![&*request, setRecognitionLanguages: &*tags] };
        } else {
            let supports_auto: Bool = unsafe {
                msg_send![&*request, respondsToSelector: sel!(setAutomaticallyDetectsLanguage:)]
            };
            if supports_auto.as_bool() {
                let _: () =
                    unsafe { msg_send![&*request, setAutomaticallyDetectsLanguage: Bool::YES] };
            }
        }
        let requests = NSArray::from_retained_slice(std::slice::from_ref(&request));
        let mut error: *mut NSError = std::ptr::null_mut();
        let ok: Bool = unsafe {
            msg_send![&*handler, performRequests: &*requests, error: &mut error as *mut _]
        };
        if !ok.as_bool() {
            let detail = unsafe { error.as_ref() }
                .map(|e| e.localizedDescription().to_string())
                .unwrap_or_else(|| "Vision could not recognize this image.".into());
            return Err(PlatformError::Ocr(detail));
        }
        let observations: Option<Retained<NSArray<AnyObject>>> =
            unsafe { msg_send![&*request, results] };
        let mut lines = Vec::new();
        if let Some(observations) = observations {
            for observation in observations.iter() {
                let candidates: Retained<NSArray<AnyObject>> =
                    unsafe { msg_send![&*observation, topCandidates: 1usize] };
                let Some(candidate) = candidates.firstObject() else {
                    continue;
                };
                let string: Retained<NSString> = unsafe { msg_send![&*candidate, string] };
                let line = string.to_string();
                if line.trim().is_empty() {
                    continue;
                }
                let rect: CGRect = unsafe { msg_send![&*observation, boundingBox] };
                lines.push(OcrLine {
                    bounds: pixel_rect(rect, image),
                    words: recognized_words(&candidate, &line, image),
                    text: line,
                });
            }
        }
        Ok(OcrResult {
            language: if automatic { "auto" } else { hint }.into(),
            engine_name: "macOS Vision".into(),
            full_text: lines
                .iter()
                .map(|line| line.text.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            lines,
        })
    })
}

// Vision uses normalized bottom-left coordinates, while PxPaste uses top-left image pixels.
fn pixel_rect(rect: CGRect, image: &RgbaImage) -> LogicalRect {
    let w = f64::from(image.width);
    let h = f64::from(image.height);
    LogicalRect::new(
        rect.origin.x * w,
        (1.0 - rect.origin.y - rect.size.height) * h,
        rect.size.width * w,
        rect.size.height * h,
    )
}

fn recognized_words(candidate: &AnyObject, line: &str, image: &RgbaImage) -> Vec<OcrWord> {
    let confidence: f32 = unsafe { msg_send![candidate, confidence] };
    let mut byte_cursor = 0;
    let mut utf16_cursor = 0;
    let mut words = Vec::new();
    for token in line.split_whitespace() {
        let Some(offset) = line[byte_cursor..].find(token) else {
            break;
        };
        let start = byte_cursor + offset;
        utf16_cursor += line[byte_cursor..start].encode_utf16().count();
        let length = token.encode_utf16().count();
        let range = NSRange::new(utf16_cursor, length);
        byte_cursor = start + token.len();
        utf16_cursor += length;
        let observation: Option<Retained<AnyObject>> = unsafe {
            msg_send![candidate, boundingBoxForRange: range, error: std::ptr::null_mut::<*mut NSError>()]
        };
        if let Some(observation) = observation {
            let rect: CGRect = unsafe { msg_send![&*observation, boundingBox] };
            words.push(OcrWord {
                text: token.into(),
                bounds: pixel_rect(rect, image),
                confidence,
            });
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_core_foundation::{CGPoint, CGSize};

    #[test]
    fn native_vision_recognizes_multiline_screenshot_text() {
        let image =
            RgbaImage::from_png_bytes(include_bytes!("../tests/fixtures/studio-ocr.png")).unwrap();
        let result = recognize(&image, "en-US").unwrap();
        let text = result.full_text.to_ascii_lowercase();
        assert!(text.contains("hello world"), "{text}");
        assert!(text.contains("second line"), "{text}");
        assert!(result.lines.len() >= 2);
        assert!(result.lines.iter().any(|line| line.words.len() >= 2));
    }

    #[test]
    fn vision_coordinates_map_to_source_pixels() {
        let im = RgbaImage::new(200, 100, vec![0; 200 * 100 * 4]);
        let rect = CGRect::new(CGPoint::new(0.25, 0.5), CGSize::new(0.5, 0.25));
        assert_eq!(
            pixel_rect(rect, &im),
            LogicalRect::new(50.0, 25.0, 100.0, 25.0)
        );
    }
}
