use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::LogicalRect;
use pxpaste_media::ocr::{OcrLine, OcrResult, OcrWord};
use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::{PlatformError, PlatformResult};

// Studio OCR runs on a worker thread; pin and CLI callers may already have an apartment.
struct ComApartment(bool);

impl ComApartment {
    fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

pub fn available_ocr_languages() -> Vec<String> {
    let _com = ComApartment::enter();
    let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Ok(len) = langs.Size() {
        for i in 0..len {
            if let Ok(lang) = langs.GetAt(i) {
                if let Ok(tag) = lang.LanguageTag() {
                    out.push(tag.to_string_lossy());
                }
            }
        }
    }
    out
}

pub fn recognize_text_winrt(image: &RgbaImage, language_hint: &str) -> PlatformResult<OcrResult> {
    if image.width == 0 || image.height == 0 {
        return Ok(OcrResult {
            language: language_hint.to_string(),
            engine_name: "Windows.Media.Ocr".to_string(),
            full_text: String::new(),
            lines: Vec::new(),
        });
    }

    let _com = ComApartment::enter();
    let engine = build_ocr_engine(language_hint)?;
    let lang_tag = engine
        .RecognizerLanguage()
        .and_then(|l| l.LanguageTag())
        .map(|s| s.to_string_lossy())
        .unwrap_or_else(|_| language_hint.to_string());

    // Convert RGBA8 -> BGRA8 for WinRT SoftwareBitmap
    let mut bgra = vec![0u8; image.pixels.len()];
    for (dst, src) in bgra
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(image.pixels.as_chunks::<4>().0.iter())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }

    let ibuffer = CryptographicBuffer::CreateFromByteArray(&bgra)
        .map_err(|e| PlatformError::Ocr(format!("CreateFromByteArray: {e}")))?;

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuffer,
        BitmapPixelFormat::Bgra8,
        image.width as i32,
        image.height as i32,
    )
    .map_err(|e| PlatformError::Ocr(format!("CreateCopyFromBuffer: {e}")))?;

    let async_op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| PlatformError::Ocr(format!("RecognizeAsync: {e}")))?;
    let win_res = async_op
        .get()
        .map_err(|e| PlatformError::Ocr(format!("RecognizeAsync::get: {e}")))?;

    let full_text = win_res
        .Text()
        .map(|s| s.to_string_lossy())
        .unwrap_or_default();

    let mut lines = Vec::new();
    if let Ok(win_lines) = win_res.Lines() {
        let count = win_lines.Size().unwrap_or(0);
        for i in 0..count {
            let Ok(line) = win_lines.GetAt(i) else {
                continue;
            };
            let line_text = line.Text().map(|s| s.to_string_lossy()).unwrap_or_default();
            let mut words = Vec::new();
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;

            if let Ok(win_words) = line.Words() {
                let wcount = win_words.Size().unwrap_or(0);
                for j in 0..wcount {
                    let Ok(w) = win_words.GetAt(j) else {
                        continue;
                    };
                    let w_text = w.Text().map(|s| s.to_string_lossy()).unwrap_or_default();
                    let rect = w.BoundingRect().unwrap_or_default();
                    let bounds = LogicalRect::new(
                        rect.X as f64,
                        rect.Y as f64,
                        rect.Width as f64,
                        rect.Height as f64,
                    );
                    min_x = min_x.min(bounds.x);
                    min_y = min_y.min(bounds.y);
                    max_x = max_x.max(bounds.right());
                    max_y = max_y.max(bounds.bottom());
                    words.push(OcrWord {
                        text: w_text,
                        bounds,
                        confidence: 0.95,
                    });
                }
            }

            let line_bounds = if min_x.is_finite() {
                LogicalRect::new(
                    min_x,
                    min_y,
                    (max_x - min_x).max(1.0),
                    (max_y - min_y).max(1.0),
                )
            } else {
                LogicalRect::new(0.0, 0.0, 1.0, 1.0)
            };

            let clean_line_text = if words.is_empty() {
                line_text
            } else {
                join_words_clean(&words)
            };

            lines.push(OcrLine {
                text: clean_line_text,
                bounds: line_bounds,
                words,
            });
        }
    }

    let clean_full_text = if lines.is_empty() {
        full_text
    } else {
        lines
            .iter()
            .map(|l| l.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };

    Ok(OcrResult {
        language: lang_tag,
        engine_name: "Windows.Media.Ocr".to_string(),
        full_text: clean_full_text,
        lines,
    })
}

fn join_words_clean(words: &[OcrWord]) -> String {
    let mut out = String::new();
    for (idx, w) in words.iter().enumerate() {
        if idx > 0 {
            let prev_cjk = out.chars().last().map(is_cjk_char).unwrap_or(false);
            let curr_cjk = w.text.chars().next().map(is_cjk_char).unwrap_or(false);
            if !prev_cjk && !curr_cjk {
                out.push(' ');
            }
        }
        out.push_str(&w.text);
    }
    out
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x30FF | 0xAC00..=0xD7AF
    )
}

fn build_ocr_engine(language_hint: &str) -> PlatformResult<OcrEngine> {
    let hint = language_hint.trim();
    if !hint.is_empty() && !hint.eq_ignore_ascii_case("auto") {
        if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(hint)) {
            if OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
                if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(engine);
                }
            }
        }
        // Match prefix against installed recognizer languages (e.g. "zh-Hans" -> "zh-Hans-CN")
        let lower = hint.to_ascii_lowercase();
        for installed in available_ocr_languages() {
            if installed.to_ascii_lowercase().starts_with(&lower) {
                if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(&installed)) {
                    if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                        return Ok(engine);
                    }
                }
            }
        }
    }

    OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| {
        // Fallback to first available recognizer language
        for installed in available_ocr_languages() {
            if let Ok(lang) = Language::CreateLanguage(&HSTRING::from(&installed)) {
                if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(engine);
                }
            }
        }
        Err(PlatformError::Ocr(
            "No offline Windows OCR language pack installed".into(),
        ))
    })
}
