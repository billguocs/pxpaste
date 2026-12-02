use pxpaste_core::geometry::{LogicalRect, PointF64};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWord {
    pub text: String,
    pub bounds: LogicalRect,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    pub text: String,
    pub bounds: LogicalRect,
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub language: String,
    pub engine_name: String,
    pub full_text: String,
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrLanguageInfo {
    pub code: &'static str,
    pub label: &'static str,
}

/// M6 #20: 9 supported OCR languages + auto-detection catalog.
pub fn supported_ocr_languages() -> Vec<OcrLanguageInfo> {
    vec![
        OcrLanguageInfo {
            code: "auto",
            label: "Auto Detect",
        },
        OcrLanguageInfo {
            code: "zh-Hans",
            label: "简体中文 (Simplified Chinese)",
        },
        OcrLanguageInfo {
            code: "zh-Hant",
            label: "繁體中文 (Traditional Chinese)",
        },
        OcrLanguageInfo {
            code: "en",
            label: "English",
        },
        OcrLanguageInfo {
            code: "ja",
            label: "日本語 (Japanese)",
        },
        OcrLanguageInfo {
            code: "ko",
            label: "한국어 (Korean)",
        },
        OcrLanguageInfo {
            code: "fr",
            label: "Français (French)",
        },
        OcrLanguageInfo {
            code: "de",
            label: "Deutsch (German)",
        },
        OcrLanguageInfo {
            code: "es",
            label: "Español (Spanish)",
        },
        OcrLanguageInfo {
            code: "pt",
            label: "Português (Portuguese)",
        },
    ]
}

/// M6 #16: Hit-tests an OCR line in source-image pixel coordinates for right-click quick annotation.
pub fn hit_test_ocr_line(ocr: &OcrResult, px: f64, py: f64) -> Option<&OcrLine> {
    let pt = PointF64::new(px, py);
    ocr.lines
        .iter()
        .find(|line| line.bounds.contains_point_inclusive(pt))
}

/// M3 / M6 #17: Selects OCR words intersecting a drag rectangle or reading range across lines,
/// returning concatenated text and per-line merged highlight boxes in source coordinates.
pub fn select_ocr_words_in_range(
    ocr: &OcrResult,
    start: PointF64,
    end: PointF64,
) -> (String, Vec<LogicalRect>) {
    let drag_rect = LogicalRect::from_points(start, end);
    let mut selected_lines: Vec<String> = Vec::new();
    let mut line_boxes: Vec<LogicalRect> = Vec::new();

    for line in &ocr.lines {
        let mut words_in_line: Vec<&OcrWord> = Vec::new();
        for word in &line.words {
            if word.bounds.intersect(&drag_rect).is_some() {
                words_in_line.push(word);
            }
        }
        if words_in_line.is_empty() && line.bounds.intersect(&drag_rect).is_some() {
            selected_lines.push(line.text.clone());
            line_boxes.push(line.bounds);
            continue;
        }
        if !words_in_line.is_empty() {
            let text = join_ocr_words(&words_in_line);
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for w in &words_in_line {
                min_x = min_x.min(w.bounds.x);
                min_y = min_y.min(w.bounds.y);
                max_x = max_x.max(w.bounds.right());
                max_y = max_y.max(w.bounds.bottom());
            }
            selected_lines.push(text);
            line_boxes.push(LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y));
        }
    }

    (selected_lines.join("\n"), line_boxes)
}

fn join_ocr_words(words: &[&OcrWord]) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_words_across_two_lines_and_hit_tests_accurately() {
        let ocr = OcrResult {
            language: "en".into(),
            engine_name: "test".into(),
            full_text: "Hello World\nPxPaste OCR".into(),
            lines: vec![
                OcrLine {
                    text: "Hello World".into(),
                    bounds: LogicalRect::new(10.0, 10.0, 110.0, 20.0),
                    words: vec![
                        OcrWord {
                            text: "Hello".into(),
                            bounds: LogicalRect::new(10.0, 10.0, 50.0, 20.0),
                            confidence: 0.99,
                        },
                        OcrWord {
                            text: "World".into(),
                            bounds: LogicalRect::new(66.0, 10.0, 54.0, 20.0),
                            confidence: 0.99,
                        },
                    ],
                },
                OcrLine {
                    text: "PxPaste OCR".into(),
                    bounds: LogicalRect::new(10.0, 40.0, 120.0, 20.0),
                    words: vec![
                        OcrWord {
                            text: "PxPaste".into(),
                            bounds: LogicalRect::new(10.0, 40.0, 70.0, 20.0),
                            confidence: 0.99,
                        },
                        OcrWord {
                            text: "OCR".into(),
                            bounds: LogicalRect::new(86.0, 40.0, 44.0, 20.0),
                            confidence: 0.99,
                        },
                    ],
                },
            ],
        };

        assert_eq!(
            hit_test_ocr_line(&ocr, 30.0, 18.0).unwrap().text,
            "Hello World"
        );
        assert!(hit_test_ocr_line(&ocr, 300.0, 300.0).is_none());

        let (text, boxes) =
            select_ocr_words_in_range(&ocr, PointF64::new(60.0, 15.0), PointF64::new(100.0, 50.0));
        assert_eq!(text, "World\nPxPaste OCR");
        assert_eq!(boxes.len(), 2);
    }
}
