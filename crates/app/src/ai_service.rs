use base64::Engine as _;
use pxpaste_core::ai_tasks::AiTaskKind;
use pxpaste_core::document::RgbaImage;
use pxpaste_core::settings::AiProviderConfig;
use pxpaste_media::exporters::{
    convert_formula, DocNode, FormulaConversions, StructuredDocument, TableCell, TableDocument,
    TranslationDocument,
};
use pxpaste_media::ocr::OcrResult;
use serde_json::json;

/// Whether a Studio action can run with the saved provider settings.
pub fn check_provider(kind: AiTaskKind, provider: &AiProviderConfig) -> Result<(), String> {
    if provider.mode == "openai_compatible" {
        if provider.api_key.trim().is_empty()
            || provider.endpoint_url.trim().is_empty()
            || provider.model.trim().is_empty()
        {
            return Err("Set the endpoint, model, and API key in Settings.".into());
        }
    } else if matches!(kind, AiTaskKind::Translate | AiTaskKind::Formula) {
        return Err("Image translation and formula recognition require an online provider.".into());
    }
    Ok(())
}

pub fn execute_ai_task(
    kind: AiTaskKind,
    composited_img: &RgbaImage,
    ocr: Option<&OcrResult>,
    target_lang: &str,
    provider: &AiProviderConfig,
) -> Result<serde_json::Value, String> {
    check_provider(kind, provider)?;
    let value = if provider.mode == "openai_compatible" {
        execute_openai_compatible(kind, composited_img, target_lang, provider)?
    } else {
        execute_offline_local(kind, ocr)?
    };
    validate_result(kind, &value)?;
    Ok(value)
}

fn validate_result(kind: AiTaskKind, value: &serde_json::Value) -> Result<(), String> {
    let invalid = |e: serde_json::Error| format!("Invalid recognition result: {e}");
    let has_content = match kind {
        AiTaskKind::Translate => serde_json::from_value::<TranslationDocument>(value.clone())
            .map_err(invalid)?
            .blocks
            .iter()
            .any(|block| !block.translated_text.trim().is_empty()),
        AiTaskKind::Table => {
            let table = serde_json::from_value::<TableDocument>(value.clone()).map_err(invalid)?;
            // Export uses the declared dimensions to allocate a grid.
            if table.rows.saturating_mul(table.cols) > 1_000_000
                || table.cells.iter().any(|cell| {
                    cell.row >= table.rows
                        || cell.col >= table.cols
                        || cell.row_span == 0
                        || cell.col_span == 0
                        || cell.row_span > table.rows - cell.row
                        || cell.col_span > table.cols - cell.col
                })
            {
                return Err("Invalid table dimensions or cell positions.".into());
            }
            !table.cells.is_empty()
        }
        AiTaskKind::Document => !serde_json::from_value::<StructuredDocument>(value.clone())
            .map_err(invalid)?
            .nodes
            .is_empty(),
        AiTaskKind::Formula => !serde_json::from_value::<FormulaConversions>(value.clone())
            .map_err(invalid)?
            .latex
            .trim()
            .is_empty(),
    };
    has_content
        .then_some(())
        .ok_or_else(|| "No content recognized.".into())
}

fn execute_offline_local(
    kind: AiTaskKind,
    ocr: Option<&OcrResult>,
) -> Result<serde_json::Value, String> {
    let lines = ocr
        .into_iter()
        .flat_map(|result| &result.lines)
        .filter(|line| !line.text.trim().is_empty());
    let value = match kind {
        AiTaskKind::Table => {
            let mut cells = Vec::new();
            let mut rows = 0;
            let mut cols = 0;
            for (row, line) in lines.enumerate() {
                let parts: Vec<&str> = if line.words.len() >= 2 {
                    line.words.iter().map(|word| word.text.as_str()).collect()
                } else {
                    line.text.split_whitespace().collect()
                };
                rows = row + 1;
                cols = cols.max(parts.len());
                cells.extend(parts.into_iter().enumerate().map(|(col, value)| TableCell {
                    row,
                    col,
                    row_span: 1,
                    col_span: 1,
                    is_header: false,
                    value: value.to_string(),
                }));
            }
            serde_json::to_value(TableDocument { rows, cols, cells })
        }
        AiTaskKind::Document => serde_json::to_value(StructuredDocument {
            title: "PxPaste Document".into(),
            nodes: lines
                .map(|line| DocNode::Paragraph {
                    text: line.text.clone(),
                    bounds: Some(line.bounds),
                })
                .collect(),
        }),
        _ => return Err("This task requires an online provider.".into()),
    };
    value.map_err(|e| e.to_string())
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
        .post(provider.endpoint_url.trim())
        .header(
            "Authorization",
            &format!("Bearer {}", provider.api_key.trim()),
        )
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
        return serde_json::to_value(convert_formula(cleaned)).map_err(|e| e.to_string());
    }

    let cleaned = content
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    serde_json::from_str(cleaned).map_err(|e| format!("AI provider returned non-JSON payload: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_local_ocr_never_produces_demo_results() {
        let image = RgbaImage::new(1, 1, vec![0; 4]);
        let provider = AiProviderConfig::default();
        for kind in [
            AiTaskKind::Table,
            AiTaskKind::Document,
            AiTaskKind::Translate,
            AiTaskKind::Formula,
        ] {
            assert!(execute_ai_task(kind, &image, None, "en", &provider).is_err());
        }
    }

    #[test]
    fn incomplete_online_settings_do_not_fall_back_to_local() {
        let provider = AiProviderConfig {
            mode: "openai_compatible".into(),
            api_key: " ".into(),
            ..Default::default()
        };
        assert!(check_provider(AiTaskKind::Table, &provider).is_err());
    }

    #[test]
    fn malformed_or_oversized_results_cannot_enter_cache() {
        assert!(validate_result(AiTaskKind::Document, &json!({"wrong": []})).is_err());
        assert!(validate_result(
            AiTaskKind::Table,
            &json!({"rows": 200000, "cols": 100, "cells": []})
        )
        .is_err());
        assert!(validate_result(
            AiTaskKind::Table,
            &json!({"rows": 1, "cols": 1, "cells": [
                {"row": 1, "col": 0, "row_span": 1, "col_span": 1, "value": "out of range"}
            ]})
        )
        .is_err());
    }
}
