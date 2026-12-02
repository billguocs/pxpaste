use base64::Engine as _;
use pxpaste_core::ai_tasks::AiTaskKind;
use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::LogicalRect;
use pxpaste_core::settings::AiProviderConfig;
use pxpaste_media::exporters::{
    convert_formula, DocNode, StructuredDocument, TableCell, TableDocument, TranslationBlock,
    TranslationDocument,
};
use pxpaste_media::ocr::OcrResult;
use serde_json::json;

/// Executes an AI recognition or translation task using either:
/// - `"offline_local"`: deterministic local OCR-backed structuring (verifies full edit & export pipeline offline)
/// - `"openai_compatible"`: OpenAI-compatible Vision/Chat HTTP API using the composited image
pub fn execute_ai_task(
    kind: AiTaskKind,
    composited_img: &RgbaImage,
    ocr_fallback: Option<&OcrResult>,
    target_lang: &str,
    provider: &AiProviderConfig,
) -> Result<serde_json::Value, String> {
    if provider.mode == "openai_compatible" && !provider.api_key.trim().is_empty() {
        return execute_openai_compatible(kind, composited_img, target_lang, provider);
    }
    Ok(execute_offline_local(kind, ocr_fallback, target_lang))
}

fn execute_offline_local(
    kind: AiTaskKind,
    ocr: Option<&OcrResult>,
    target_lang: &str,
) -> serde_json::Value {
    match kind {
        AiTaskKind::Translate => {
            let blocks: Vec<TranslationBlock> = match ocr {
                Some(res) if !res.lines.is_empty() => res
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(i, line)| TranslationBlock {
                        id: format!("blk-{i}"),
                        bounds: line.bounds,
                        source_text: line.text.clone(),
                        translated_text: format!("[{target_lang}] {}", line.text),
                        is_rtl: target_lang.starts_with("ar") || target_lang.starts_with("he"),
                        overflow_warning: false,
                    })
                    .collect(),
                _ => vec![TranslationBlock {
                    id: "blk-0".to_string(),
                    bounds: LogicalRect::new(16.0, 16.0, 220.0, 32.0),
                    source_text: "Sample text (configure AI provider for live translation)"
                        .to_string(),
                    translated_text: format!("[{target_lang}] Sample translated output"),
                    is_rtl: false,
                    overflow_warning: false,
                }],
            };
            let doc = TranslationDocument {
                source_lang: ocr
                    .map(|o| o.language.clone())
                    .unwrap_or_else(|| "auto".into()),
                target_lang: target_lang.to_string(),
                blocks,
            };
            serde_json::to_value(doc).unwrap_or_default()
        }
        AiTaskKind::Table => {
            let mut cells = Vec::new();
            let mut rows = 0usize;
            let mut cols = 2usize;
            if let Some(res) = ocr {
                for (r_idx, line) in res.lines.iter().enumerate() {
                    let parts: Vec<String> = if line.words.len() >= 2 {
                        line.words.iter().map(|w| w.text.clone()).collect()
                    } else {
                        line.text
                            .split_whitespace()
                            .map(|s| s.to_string())
                            .collect()
                    };
                    cols = cols.max(parts.len());
                    for (c_idx, val) in parts.into_iter().enumerate() {
                        cells.push(TableCell {
                            row: r_idx,
                            col: c_idx,
                            row_span: 1,
                            col_span: 1,
                            is_header: r_idx == 0,
                            value: val,
                        });
                    }
                    rows += 1;
                }
            }
            if rows == 0 {
                rows = 2;
                cols = 3;
                cells = vec![
                    TableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        value: "ID".into(),
                    },
                    TableCell {
                        row: 0,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        value: "Item".into(),
                    },
                    TableCell {
                        row: 0,
                        col: 2,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        value: "Value".into(),
                    },
                    TableCell {
                        row: 1,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        value: "001".into(),
                    },
                    TableCell {
                        row: 1,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        value: "Sample Row".into(),
                    },
                    TableCell {
                        row: 1,
                        col: 2,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        value: "100.00".into(),
                    },
                ];
            }
            serde_json::to_value(TableDocument { rows, cols, cells }).unwrap_or_default()
        }
        AiTaskKind::Document => {
            let mut nodes = Vec::new();
            if let Some(res) = ocr {
                for (idx, line) in res.lines.iter().enumerate() {
                    if idx == 0 {
                        nodes.push(DocNode::Heading {
                            level: 1,
                            text: line.text.clone(),
                            bounds: Some(line.bounds),
                        });
                    } else {
                        nodes.push(DocNode::Paragraph {
                            text: line.text.clone(),
                            bounds: Some(line.bounds),
                        });
                    }
                }
            }
            if nodes.is_empty() {
                nodes.push(DocNode::Heading {
                    level: 1,
                    text: "Recognized Document".into(),
                    bounds: None,
                });
                nodes.push(DocNode::Paragraph {
                    text: "Edit nodes here and export to Markdown, LaTeX, or DOCX.".into(),
                    bounds: None,
                });
            }
            serde_json::to_value(StructuredDocument {
                title: "PxPaste Document".into(),
                nodes,
            })
            .unwrap_or_default()
        }
        AiTaskKind::Formula => {
            let latex = ocr
                .and_then(|o| {
                    (!o.full_text.trim().is_empty()).then(|| o.full_text.trim().to_string())
                })
                .unwrap_or_else(|| r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}".to_string());
            serde_json::to_value(convert_formula(&latex)).unwrap_or_default()
        }
    }
}

fn execute_openai_compatible(
    kind: AiTaskKind,
    composited_img: &RgbaImage,
    target_lang: &str,
    provider: &AiProviderConfig,
) -> Result<serde_json::Value, String> {
    let png = composited_img.to_png_bytes()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(png);
    let data_uri = format!("data:image/png;base64,{b64}");

    let prompt = match kind {
        AiTaskKind::Translate => format!(
            "Extract all text from this image and translate it into {target_lang}. Return strict JSON: {{\"source_lang\":\"auto\",\"target_lang\":\"{target_lang}\",\"blocks\":[{{\"id\":\"b0\",\"bounds\":{{\"x\":0,\"y\":0,\"width\":100,\"height\":24}},\"source_text\":\"...\",\"translated_text\":\"...\",\"is_rtl\":false,\"overflow_warning\":false}}]}}."
        ),
        AiTaskKind::Table => {
            "Extract the table in this image into strict JSON: {\"rows\":N,\"cols\":M,\"cells\":[{\"row\":0,\"col\":0,\"row_span\":1,\"col_span\":1,\"is_header\":true,\"value\":\"...\"}]}.".to_string()
        }
        AiTaskKind::Document => {
            "Extract the document structure into strict JSON: {\"title\":\"...\",\"nodes\":[{\"kind\":\"heading\",\"level\":1,\"text\":\"...\",\"bounds\":null},{\"kind\":\"paragraph\",\"text\":\"...\",\"bounds\":null}]}.".to_string()
        }
        AiTaskKind::Formula => {
            "Extract the mathematical formula from this image as pure LaTeX only (no markdown fences).".to_string()
        }
    };

    let body = json!({
        "model": provider.model,
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": prompt },
                    { "type": "image_url", "image_url": { "url": data_uri } }
                ]
            }
        ],
        "temperature": 0.1
    });

    let config = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(
            provider.timeout_secs.clamp(5, 120),
        )))
        .build();
    let agent: ureq::Agent = config.into();

    let payload_str = serde_json::to_string(&body).map_err(|e| e.to_string())?;
    let mut resp = agent
        .post(&provider.endpoint_url)
        .header("Authorization", &format!("Bearer {}", provider.api_key))
        .header("Content-Type", "application/json")
        .send(payload_str)
        .map_err(|e| format!("AI provider request failed: {e}"))?;

    let raw_str = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed to read AI response body: {e}"))?;
    let raw_json: serde_json::Value = serde_json::from_str(&raw_str)
        .map_err(|e| format!("Failed to parse AI response JSON: {e}"))?;

    let content = raw_json
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "AI response missing choices[0].message.content".to_string())?;

    if kind == AiTaskKind::Formula {
        let cleaned = content
            .trim()
            .trim_start_matches("```latex")
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim();
        return Ok(serde_json::to_value(convert_formula(cleaned)).unwrap_or_default());
    }

    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    serde_json::from_str(cleaned).map_err(|e| format!("AI provider returned non-JSON payload: {e}"))
}
