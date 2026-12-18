use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use parking_lot::Mutex;
use pxpaste_core::ai_tasks::{AiTaskKind, AiTaskRecord};
use pxpaste_core::annotation::{AnnotationKind, AnnotationObject, RgbaColor};
use pxpaste_core::compositor::composite_document;
use pxpaste_core::document::{CaptureMetrics, ImageDocument, RgbaImage};
use pxpaste_core::geometry::{LogicalRect, MonitorInfo};
use pxpaste_core::pin::{HistoryEntry, PinContent, PinGroup, PinItem};
use pxpaste_core::settings::{normalize_language, normalize_theme_mode, AppSettings, ExportFormat};
use pxpaste_media::barcode::{decode_barcodes, DecodedBarcode};
use pxpaste_media::exporters::{render_translation_backfill, TranslationDocument};
use pxpaste_media::inpaint::{find_matching_regions, inpaint_mask_patch};
use pxpaste_media::ocr::OcrResult;
use pxpaste_media::pdf::{
    compute_pdf_pagination, export_image_to_pdf, PdfExportOptions, PdfExportSummary, PdfPagePreset,
    PdfPaginationPlan,
};
use pxpaste_media::recorder::{
    composite_recording_overlays, export_segments, InputOverlayConfig, InputOverlayEvent,
    RecordingSegmentManifest, RecordingSegmentStore, TrimRange,
};
use pxpaste_media::stitch::{
    LongScreenshotStitcher, StitchDirection, StitchFrameStatus, StitchUpdate,
};
use pxpaste_media::{generate_encoding_preview, save_image_to_path, ExportOptions};
use pxpaste_platform::{create_platform_backend, ClipboardPayload, PlatformPermissions};
use uuid::Uuid;

use crate::ai_service::execute_ai_task;
use crate::state::{
    ActiveLongShot, ActiveRecording, AppState, CachedEncodingPreview, CompletedRecording,
};

#[derive(Debug, Clone)]
pub struct DiagnosticsSnapshot {
    pub platform: String,
    pub arch: String,
    pub data_dir: String,
    pub orphan_blobs_cleaned: usize,
    pub active_pin_count: usize,
    pub closed_pin_count: usize,
    pub monitors: Vec<MonitorInfo>,
    pub permissions: PlatformPermissions,
    pub last_metrics: Option<CaptureMetrics>,
}

#[derive(Debug, Clone)]
pub struct RecordingSummary {
    pub session_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frame_count: usize,
    pub timestamps: Vec<u64>,
    pub duration_ms: u64,
    pub has_audio: bool,
    pub input_event_count: usize,
    pub input_cfg: InputOverlayConfig,
}

pub fn get_diagnostics(state: &AppState) -> DiagnosticsSnapshot {
    let monitors = state.platform.enumerate_monitors().unwrap_or_default();
    let permissions = state.platform.permissions();
    let last_metrics = state.last_metrics.lock().clone();
    let all_pins = state.storage.lock().list_pins(true).unwrap_or_default();
    let active_pin_count = all_pins.iter().filter(|p| p.is_open()).count();
    let closed_pin_count = all_pins.len().saturating_sub(active_pin_count);

    DiagnosticsSnapshot {
        platform: state.platform.platform_name().to_string(),
        arch: std::env::consts::ARCH.to_string(),
        data_dir: state.data_dir.display().to_string(),
        orphan_blobs_cleaned: state.orphan_blobs_cleaned,
        active_pin_count,
        closed_pin_count,
        monitors,
        permissions,
        last_metrics,
    }
}

pub fn save_settings(state: &AppState, mut settings: AppSettings) -> Result<AppSettings, String> {
    settings.language = normalize_language(&settings.language);
    settings.theme_mode = normalize_theme_mode(&settings.theme_mode);
    let mut storage = state.storage.lock();
    storage
        .save_settings(&settings)
        .map_err(|e| e.to_string())?;
    *state.settings.write() = settings.clone();
    Ok(settings)
}

// ===================== Pins & Groups =====================

pub fn startup_pins_to_restore(state: &AppState) -> Vec<PinItem> {
    let settings = state.settings.read().clone();
    if !settings.restore_pins_on_startup {
        return Vec::new();
    }
    let storage = state.storage.lock();
    let groups = storage.list_pin_groups().unwrap_or_default();
    let pins = storage.list_pins(false).unwrap_or_default();
    drop(storage);

    pins.into_iter()
        .filter(|pin| {
            let group_hidden = groups
                .iter()
                .find(|g| g.id == pin.group_id)
                .map(|g| g.hidden)
                .unwrap_or(false);
            !pin.hidden && !group_hidden
        })
        .collect()
}

pub fn pin_from_clipboard(state: &AppState) -> Result<PinItem, String> {
    let payload = state
        .platform
        .clipboard_read()
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Clipboard does not contain an image, text, or files".to_string())?;

    let settings = state.settings.read().clone();
    let monitors = state.platform.enumerate_monitors().unwrap_or_default();
    let primary = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first());
    let (center_x, center_y, scale, mon_w, mon_h) = primary
        .map(|m| {
            (
                m.logical_bounds.x + m.logical_bounds.width * 0.5,
                m.logical_bounds.y + m.logical_bounds.height * 0.5,
                m.scale_factor,
                m.logical_bounds.width,
                m.logical_bounds.height,
            )
        })
        .unwrap_or((400.0, 300.0, 1.0, 1280.0, 800.0));

    let pin = match payload {
        ClipboardPayload::Image(img) => {
            let w = img.width;
            let h = img.height;
            let logical_w = w as f64 / scale;
            let logical_h = h as f64 / scale;
            let fit_zoom = ((mon_w * 0.8) / logical_w.max(1.0))
                .min((mon_h * 0.8) / logical_h.max(1.0))
                .min(1.0)
                .clamp(0.2, 1.0);
            let disp_w = logical_w * fit_zoom;
            let disp_h = logical_h * fit_zoom;
            let x = (center_x - disp_w * 0.5).max(20.0);
            let y = (center_y - disp_h * 0.5).max(20.0);

            let doc = ImageDocument::new(
                img,
                LogicalRect::new(x, y, logical_w, logical_h),
                scale,
                Vec::new(),
            );
            let doc_id = doc.id.clone();
            state.put_and_persist_document(doc)?;

            let mut pin = PinItem::new_image(
                settings.active_group_id.clone(),
                doc_id,
                w,
                h,
                scale,
                x,
                y,
                settings.default_pin_opacity,
            );
            pin.zoom = fit_zoom;
            pin
        }
        ClipboardPayload::Text(text) => {
            let mut pin = PinItem::new_text(
                settings.active_group_id.clone(),
                text,
                center_x - 160.0,
                center_y - 80.0,
                settings.default_pin_opacity,
            );
            pin.x = (center_x - pin.base_width * 0.5).max(20.0);
            pin.y = (center_y - pin.base_height * 0.5).max(20.0);
            pin
        }
        ClipboardPayload::Files(paths) => {
            let mut pin = PinItem::new_files(
                settings.active_group_id.clone(),
                paths,
                center_x - 190.0,
                center_y - 80.0,
                settings.default_pin_opacity,
            );
            pin.x = (center_x - pin.base_width * 0.5).max(20.0);
            pin.y = (center_y - pin.base_height * 0.5).max(20.0);
            pin
        }
    };

    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn pin_from_document(state: &AppState, doc_id: &str) -> Result<PinItem, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let settings = state.settings.read().clone();
    let pin = PinItem::new_image(
        settings.active_group_id,
        doc.id.clone(),
        doc.source.width,
        doc.source.height,
        doc.scale_factor,
        doc.logical_bounds.x.max(40.0),
        doc.logical_bounds.y.max(40.0),
        settings.default_pin_opacity,
    );
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn pin_color(state: &AppState, r: u8, g: u8, b: u8) -> Result<PinItem, String> {
    let settings = state.settings.read().clone();
    let pin = PinItem::new_color(
        settings.active_group_id,
        r,
        g,
        b,
        140.0,
        140.0,
        settings.default_pin_opacity,
    );
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn pin_formula(state: &AppState, latex: String) -> Result<PinItem, String> {
    let settings = state.settings.read().clone();
    let pin = PinItem::new_formula(
        settings.active_group_id,
        latex,
        200.0,
        160.0,
        settings.default_pin_opacity,
    );
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn pin_live_window(
    state: &AppState,
    window_id: u64,
    title: String,
) -> Result<(PinItem, RgbaImage), String> {
    let frame = state
        .platform
        .capture_window_frame(window_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "target window is not visible or already closed".to_string())?;
    let settings = state.settings.read().clone();
    let mut pin = PinItem::new_live_window(
        settings.active_group_id,
        window_id,
        title,
        0,
        0,
        frame.width,
        frame.height,
        120.0,
        120.0,
        settings.default_pin_opacity,
    );
    // Zero extent denotes the whole window, even after the source grows.
    if let PinContent::LiveWindow { crop_w, crop_h, .. } = &mut pin.content {
        *crop_w = 0;
        *crop_h = 0;
    }
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok((pin, frame))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LiveSource {
    window_id: u64,
    crop_x: i32,
    crop_y: i32,
    crop_w: u32,
    crop_h: u32,
    pub fps: u8,
}

impl LiveSource {
    pub fn from_content(content: &PinContent) -> Option<Self> {
        let PinContent::LiveWindow {
            window_id,
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            fps,
            ..
        } = *content
        else {
            return None;
        };
        Some(Self {
            window_id,
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            fps: fps.clamp(1, 30),
        })
    }
    pub fn capture(
        self,
        backend: &dyn pxpaste_platform::PlatformBackend,
    ) -> Result<Option<RgbaImage>, String> {
        let Self {
            window_id,
            crop_x,
            crop_y,
            crop_w,
            crop_h,
            ..
        } = self;
        let Some(frame) = backend
            .capture_window_frame(window_id)
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };

        let cx = crop_x.max(0) as u32;
        let cy = crop_y.max(0) as u32;
        if cx == 0
            && cy == 0
            && ((crop_w == 0 && crop_h == 0) || (crop_w >= frame.width && crop_h >= frame.height))
        {
            return Ok(Some(frame));
        }
        if cx >= frame.width || cy >= frame.height {
            return Ok(None);
        }
        let cw = crop_w.min(frame.width.saturating_sub(cx)).max(1);
        let ch = crop_h.min(frame.height.saturating_sub(cy)).max(1);
        let mut pixels = vec![0u8; (cw as usize) * (ch as usize) * 4];
        for row in 0..ch {
            let src_off = (((cy + row) * frame.width + cx) * 4) as usize;
            let dst_off = ((row * cw) * 4) as usize;
            let len = (cw * 4) as usize;
            pixels[dst_off..dst_off + len].copy_from_slice(&frame.pixels[src_off..src_off + len]);
        }
        Ok(Some(RgbaImage::new(cw, ch, pixels)))
    }
}

pub fn get_pin_composited_image(state: &AppState, pin_id: &str) -> Result<RgbaImage, String> {
    let pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    match pin.content {
        PinContent::Image { document_id, .. } => {
            let doc = state.get_or_load_document(&document_id)?;
            Ok(composite_document(&doc))
        }
        _ => Err("pin does not contain an image document".into()),
    }
}

pub fn update_pin_geometry(
    state: &AppState,
    pin_id: &str,
    x: Option<f64>,
    y: Option<f64>,
    zoom: Option<f64>,
    opacity: Option<f64>,
) -> Result<PinItem, String> {
    let mut pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    if let Some(nx) = x {
        pin.x = nx;
    }
    if let Some(ny) = y {
        pin.y = ny;
    }
    if let Some(nz) = zoom {
        pin.zoom = nz.clamp(0.15, 6.0);
    }
    if let Some(no) = opacity {
        pin.opacity = no.clamp(0.15, 1.0);
    }
    pin.updated_at = Utc::now();
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn set_pin_click_through(
    state: &AppState,
    pin_id: &str,
    enabled: bool,
) -> Result<PinItem, String> {
    let mut pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    pin.click_through = enabled;
    pin.updated_at = Utc::now();
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn move_pin_to_group(
    state: &AppState,
    pin_id: &str,
    group_id: &str,
) -> Result<PinItem, String> {
    let mut pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    pin.group_id = group_id.to_string();
    pin.updated_at = Utc::now();
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn close_pin_record(state: &AppState, pin_id: &str) -> Result<(), String> {
    let mut pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    pin.closed_at = Some(Utc::now());
    pin.updated_at = Utc::now();
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())
}

pub fn restore_last_closed_pin(
    state: &AppState,
    group_id: Option<&str>,
) -> Result<PinItem, String> {
    let target = group_id
        .map(|s| s.to_string())
        .unwrap_or_else(|| state.settings.read().active_group_id.clone());
    state
        .storage
        .lock()
        .restore_last_closed_pin(&target)
        .map_err(|e| e.to_string())
}

pub fn restore_specific_pin(state: &AppState, pin_id: &str) -> Result<PinItem, String> {
    let mut pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    pin.closed_at = None;
    pin.hidden = false;
    pin.updated_at = Utc::now();
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn toggle_group_visibility(
    state: &AppState,
    group_id: Option<&str>,
) -> Result<(bool, Vec<PinItem>), String> {
    let target_group = group_id
        .map(|s| s.to_string())
        .unwrap_or_else(|| state.settings.read().active_group_id.clone());
    let storage = state.storage.lock();
    let mut groups = storage.list_pin_groups().map_err(|e| e.to_string())?;
    let Some(group) = groups.iter_mut().find(|g| g.id == target_group) else {
        return Err(format!("pin group not found: {target_group}"));
    };
    group.hidden = !group.hidden;
    let new_hidden = group.hidden;
    storage.upsert_pin_group(group).map_err(|e| e.to_string())?;

    let pins = storage.list_pins(false).map_err(|e| e.to_string())?;
    let matching: Vec<PinItem> = pins
        .into_iter()
        .filter(|p| p.group_id == target_group)
        .collect();
    Ok((new_hidden, matching))
}

pub fn create_pin_group(state: &AppState, name: &str) -> Result<PinGroup, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("group name cannot be empty".into());
    }
    let group = PinGroup {
        id: Uuid::new_v4().to_string(),
        name: trimmed.to_string(),
        hidden: false,
        created_at: Utc::now(),
    };
    state
        .storage
        .lock()
        .upsert_pin_group(&group)
        .map_err(|e| e.to_string())?;
    Ok(group)
}

pub fn delete_pin_group(state: &AppState, id: &str) -> Result<(), String> {
    let mut storage = state.storage.lock();
    storage.delete_pin_group(id).map_err(|e| e.to_string())?;
    let mut settings = state.settings.write();
    if settings.active_group_id == id {
        settings.active_group_id = pxpaste_core::pin::DEFAULT_GROUP_ID.into();
    }
    Ok(())
}

pub fn set_active_group(state: &AppState, group_id: &str) -> Result<AppSettings, String> {
    let mut settings = state.settings.read().clone();
    settings.active_group_id = group_id.to_string();
    save_settings(state, settings)
}

pub fn copy_pin_to_clipboard(state: &AppState, pin_id: &str) -> Result<(), String> {
    let pin = state
        .storage
        .lock()
        .get_pin(pin_id)
        .map_err(|e| e.to_string())?;
    match pin.content {
        PinContent::Image { document_id, .. } => copy_document_to_clipboard(state, &document_id),
        PinContent::Text { text, .. } => state
            .platform
            .clipboard_write_text(&text)
            .map_err(|e| e.to_string()),
        PinContent::Color { hex, .. } => state
            .platform
            .clipboard_write_text(&hex)
            .map_err(|e| e.to_string()),
        PinContent::Files { paths } => state
            .platform
            .clipboard_write_text(&paths.join("\n"))
            .map_err(|e| e.to_string()),
        PinContent::Html { plain_fallback, .. } => state
            .platform
            .clipboard_write_text(&plain_fallback)
            .map_err(|e| e.to_string()),
        PinContent::Formula { latex, .. } => state
            .platform
            .clipboard_write_text(&latex)
            .map_err(|e| e.to_string()),
        PinContent::Animated { blob_path, .. } => state
            .platform
            .clipboard_write_text(&blob_path)
            .map_err(|e| e.to_string()),
        PinContent::LiveWindow { window_id, .. } => {
            if let Some(frame) = state
                .platform
                .capture_window_frame(window_id)
                .map_err(|e| e.to_string())?
            {
                state
                    .platform
                    .clipboard_write_image(&frame)
                    .map_err(|e| e.to_string())
            } else {
                Err("source window is closed".into())
            }
        }
    }
}

pub fn copy_document_to_clipboard(state: &AppState, doc_id: &str) -> Result<(), String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    state
        .platform
        .clipboard_write_image(&composited)
        .map_err(|e| e.to_string())
}

pub fn save_document_to_file(
    state: &AppState,
    doc_id: &str,
    path: &Path,
    format: Option<ExportFormat>,
) -> Result<usize, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    let settings = state.settings.read().clone();
    save_image_to_path(
        &composited,
        path,
        ExportOptions {
            format: format.unwrap_or(settings.default_export_format),
            jpeg_quality: settings.jpeg_quality,
        },
    )
    .map_err(|e| e.to_string())
}

// ===================== Document Annotations, Erase, Auto-Mosaic, OCR, Barcode =====================

pub fn add_document_annotation(
    state: &AppState,
    doc_id: &str,
    annotation: AnnotationObject,
) -> Result<(), String> {
    let mut doc = state.get_or_load_document(doc_id)?;
    doc.annotations.push(annotation);
    state.put_and_persist_document(doc)
}

pub fn undo_document_annotation(state: &AppState, doc_id: &str) -> Result<(), String> {
    let mut doc = state.get_or_load_document(doc_id)?;
    doc.annotations.undo();
    state.put_and_persist_document(doc)
}

pub fn redo_document_annotation(state: &AppState, doc_id: &str) -> Result<(), String> {
    let mut doc = state.get_or_load_document(doc_id)?;
    doc.annotations.redo();
    state.put_and_persist_document(doc)
}

pub fn smart_erase_document(
    state: &AppState,
    doc_id: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<(), String> {
    let mut doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    let mask = vec![true; (width as usize).saturating_mul(height as usize)];
    let Some((px, py, pw, ph, pixels)) =
        inpaint_mask_patch(&composited, x, y, width, height, &mask)
    else {
        return Err("smart erase region out of bounds".into());
    };
    let ann = AnnotationObject::new(
        RgbaColor::rgb(255, 255, 255),
        1.0,
        1.0,
        AnnotationKind::InpaintPatch {
            x: px,
            y: py,
            width: pw,
            height: ph,
            pixels,
        },
    );
    doc.annotations.push(ann);
    state.put_and_persist_document(doc)
}

pub fn auto_mosaic_match_document(
    state: &AppState,
    doc_id: &str,
    template: LogicalRect,
    threshold: f64,
    block_size: u32,
) -> Result<usize, String> {
    let mut doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    let matches = find_matching_regions(&composited, template, threshold as f32, 24);
    let count = matches.len();
    let ann = AnnotationObject::new(
        RgbaColor::rgb(0, 0, 0),
        1.0,
        1.0,
        AnnotationKind::MosaicGroup {
            group_id: Uuid::new_v4().to_string(),
            regions: matches,
            block_size: block_size.max(4),
        },
    );
    doc.annotations.push(ann);
    state.put_and_persist_document(doc)?;
    Ok(count)
}

pub fn recognize_document_ocr(
    state: &AppState,
    doc_id: &str,
    language: Option<&str>,
) -> Result<OcrResult, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    let hint = language
        .map(|s| s.to_string())
        .unwrap_or_else(|| state.settings.read().ocr_language.clone());
    state
        .platform
        .recognize_text_offline(&composited, &hint)
        .map_err(|e| e.to_string())
}

pub fn decode_document_barcodes(
    state: &AppState,
    doc_id: &str,
) -> Result<Vec<DecodedBarcode>, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    Ok(decode_barcodes(&composited))
}

// ===================== Studio: AI, Encoding Preview, PDF, Scripts =====================

pub fn run_ai_task(
    state: &AppState,
    kind: AiTaskKind,
    doc_id: &str,
    target_lang: &str,
    provider: &pxpaste_core::settings::AiProviderConfig,
) -> Result<AiTaskRecord, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let rev = doc.revision();
    let language = state.settings.read().ocr_language.clone();
    crate::ai_service::check_provider(kind, provider)?;
    let target_lang = target_lang.trim();
    if kind == AiTaskKind::Translate && target_lang.is_empty() {
        return Err("Choose a target language.".into());
    }
    // Include settings affecting the result, but never put credentials in cache keys.
    let cache_key = serde_json::json!([
        provider.mode,
        provider.endpoint_url,
        provider.model,
        language,
        target_lang
    ])
    .to_string();
    let (task, cache_hit) = state.ai_tasks.lock().start_or_reuse(
        kind,
        doc_id.to_string(),
        rev,
        cache_key.clone(),
        provider.mode.clone(),
    );
    if cache_hit {
        return Ok(task);
    }

    let composited = composite_document(&doc);
    let outcome = if provider.mode == "openai_compatible" {
        execute_ai_task(kind, &composited, None, target_lang, provider)
    } else {
        state
            .platform
            .recognize_text_offline(&composited, &language)
            .map_err(|err| err.to_string())
            .and_then(|ocr| execute_ai_task(kind, &composited, Some(&ocr), target_lang, provider))
    };
    state
        .ai_tasks
        .lock()
        .complete(&task.task_id, cache_key, outcome)
        .ok_or_else(|| "task record missing".to_string())
}

pub fn pin_translation_backfill(
    state: &AppState,
    doc_id: &str,
    mut translation: TranslationDocument,
) -> Result<PinItem, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    let backfilled = render_translation_backfill(&composited, &mut translation);
    let w = backfilled.width;
    let h = backfilled.height;
    let new_doc = ImageDocument::new(backfilled, doc.logical_bounds, doc.scale_factor, Vec::new());
    let new_id = new_doc.id.clone();
    state.put_and_persist_document(new_doc)?;

    let settings = state.settings.read().clone();
    let pin = PinItem::new_image(
        settings.active_group_id,
        new_id,
        w,
        h,
        doc.scale_factor,
        doc.logical_bounds.x + 24.0,
        doc.logical_bounds.y + 24.0,
        settings.default_pin_opacity,
    );
    state
        .storage
        .lock()
        .upsert_pin(&pin)
        .map_err(|e| e.to_string())?;
    Ok(pin)
}

pub fn preview_document_encoding(
    state: &AppState,
    doc_id: &str,
    revision: u64,
    format: ExportFormat,
    jpeg_quality: u8,
    scale_percent: u16,
) -> Result<(usize, RgbaImage), String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    let res = generate_encoding_preview(
        &composited,
        ExportOptions {
            format,
            jpeg_quality,
        },
        scale_percent,
    )
    .map_err(|e| e.to_string())?;

    let byte_size = res.encoded_bytes.len();
    let preview_img = res.decoded_preview.clone();
    let mut cache = state.encoding_preview.lock();
    let should_store = cache
        .as_ref()
        .map(|c| revision >= c.revision)
        .unwrap_or(true);
    if should_store {
        *cache = Some(CachedEncodingPreview {
            revision,
            encoded_bytes: res.encoded_bytes,
            decoded_preview: res.decoded_preview,
        });
    }
    Ok((byte_size, preview_img))
}

pub fn save_cached_encoding_preview(state: &AppState, path: &Path) -> Result<usize, String> {
    let guard = state.encoding_preview.lock();
    let cached = guard
        .as_ref()
        .ok_or_else(|| "no encoding preview cached".to_string())?;
    std::fs::write(path, &cached.encoded_bytes).map_err(|e| e.to_string())?;
    Ok(cached.encoded_bytes.len())
}

pub fn preview_pdf_pagination(
    state: &AppState,
    doc_id: &str,
    preset: PdfPagePreset,
    margin_pt: f64,
) -> Result<PdfPaginationPlan, String> {
    let doc = state.get_or_load_document(doc_id)?;
    Ok(compute_pdf_pagination(
        doc.source.width,
        doc.source.height,
        PdfExportOptions {
            preset,
            margin_pt,
            jpeg_quality: 92,
        },
    ))
}

pub fn export_document_pdf(
    state: &AppState,
    doc_id: &str,
    path: &Path,
    preset: PdfPagePreset,
    margin_pt: f64,
) -> Result<PdfExportSummary, String> {
    let doc = state.get_or_load_document(doc_id)?;
    let composited = composite_document(&doc);
    export_image_to_pdf(
        &composited,
        PdfExportOptions {
            preset,
            margin_pt,
            jpeg_quality: 92,
        },
        path,
    )
    .map_err(|e| e.to_string())
}

pub fn run_script_action(
    state: &AppState,
    action_id: &str,
    doc_id: Option<&str>,
    text: Option<&str>,
) -> Result<String, String> {
    let action = state
        .settings
        .read()
        .script_actions
        .iter()
        .find(|a| a.id == action_id && a.enabled)
        .cloned()
        .ok_or_else(|| format!("script action not found or disabled: {action_id}"))?;

    let mut temp_file: Option<PathBuf> = None;
    if let Some(id) = doc_id {
        let doc = state.get_or_load_document(id)?;
        let comp = composite_document(&doc);
        let p = std::env::temp_dir().join(format!("pxpaste_script_{}.png", Uuid::new_v4()));
        save_image_to_path(&comp, &p, ExportOptions::default()).map_err(|e| e.to_string())?;
        temp_file = Some(p);
    }

    let file_str = temp_file
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    let text_str = text.unwrap_or_default();
    let args: Vec<String> = action
        .args
        .iter()
        .map(|a| a.replace("{file}", &file_str).replace("{text}", text_str))
        .collect();

    let output = Command::new(&action.command)
        .args(&args)
        .output()
        .map_err(|e| format!("failed to run script action: {e}"))?;

    if let Some(p) = temp_file {
        let _ = std::fs::remove_file(p);
    }

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

// ===================== Long Screenshot =====================

pub fn start_long_screenshot(
    state: &AppState,
    session_id: u64,
    region: LogicalRect,
    direction: StitchDirection,
    rollback_enabled: bool,
) -> Result<(StitchUpdate, RgbaImage), String> {
    let first_frame = state
        .platform
        .capture_logical_region(region)
        .map_err(|e| e.to_string())?;
    let mut stitcher = LongScreenshotStitcher::new(direction, rollback_enabled);
    let upd = stitcher.push_frame(&first_frame);
    let preview = stitcher
        .current_image()
        .cloned()
        .unwrap_or_else(|| first_frame.clone());

    *state.long_shot.lock() = Some(ActiveLongShot {
        session_id,
        region,
        scroll_target: state.platform.mouse_scroll_target(
            region.x + region.width * 0.5,
            region.y + region.height * 0.5,
        ),
        stitcher,
        rollback_enabled,
    });
    Ok((upd, preview))
}

pub fn scroll_long_screenshot(state: &AppState, session_id: u64, delta: i32) -> Result<(), String> {
    let (region, target, horizontal) = {
        let guard = state.long_shot.lock();
        let ls = guard
            .as_ref()
            .filter(|ls| ls.session_id == session_id)
            .ok_or_else(|| "no active long screenshot session".to_string())?;
        (
            ls.region,
            ls.scroll_target,
            ls.stitcher.direction() == StitchDirection::Horizontal,
        )
    };
    state
        .platform
        .send_mouse_scroll(
            target,
            region.x + region.width * 0.5,
            region.y + region.height * 0.5,
            delta,
            horizontal,
        )
        .map_err(|err| err.to_string())
}

pub fn capture_long_screenshot_step(
    state: &AppState,
    session_id: u64,
) -> Result<(StitchUpdate, Option<RgbaImage>), String> {
    let region = state
        .long_shot
        .lock()
        .as_ref()
        .filter(|ls| ls.session_id == session_id)
        .map(|ls| ls.region)
        .ok_or_else(|| "long screenshot session ended".to_string())?;

    let frame = state
        .platform
        .capture_logical_region(region)
        .map_err(|e| e.to_string())?;

    let mut guard = state.long_shot.lock();
    let ls = guard
        .as_mut()
        .filter(|ls| ls.session_id == session_id)
        .ok_or_else(|| "long screenshot session ended".to_string())?;
    let upd = ls.stitcher.push_frame(&frame);
    let preview = match upd.status {
        StitchFrameStatus::DuplicateIgnored | StitchFrameStatus::LowConfidencePreserved => None,
        _ => ls.stitcher.current_image().cloned(),
    };
    Ok((upd, preview))
}

pub fn set_long_screenshot_rollback(state: &AppState, enabled: bool) {
    if let Some(ls) = state.long_shot.lock().as_mut() {
        ls.rollback_enabled = enabled;
        ls.stitcher.set_rollback_enabled(enabled);
    }
}

pub fn finish_long_screenshot(
    state: &AppState,
    action: &str,
    save_path: Option<&Path>,
    pdf_preset: Option<PdfPagePreset>,
) -> Result<(String, Option<PinItem>), String> {
    let active = state
        .long_shot
        .lock()
        .take()
        .ok_or_else(|| "no active long screenshot session".to_string())?;

    let img = active
        .stitcher
        .current_image()
        .cloned()
        .ok_or_else(|| "empty stitched image".to_string())?;
    let w = img.width;
    let h = img.height;

    let doc = ImageDocument::new(img.clone(), active.region, 1.0, Vec::new());
    let doc_id = doc.id.clone();
    state.put_and_persist_document(doc)?;

    state.record_capture_history(&HistoryEntry {
        id: Uuid::new_v4().to_string(),
        document_id: doc_id.clone(),
        width: w,
        height: h,
        scale_factor: 1.0,
        action: format!("longshot_{action}"),
        created_at: Utc::now(),
    });

    let mut created_pin = None;
    match action {
        "copy" => {
            state
                .platform
                .clipboard_write_image(&img)
                .map_err(|e| e.to_string())?;
        }
        "pin" => {
            let settings = state.settings.read().clone();
            let pin = PinItem::new_image(
                settings.active_group_id,
                doc_id.clone(),
                w,
                h,
                1.0,
                active.region.x.max(20.0),
                active.region.y.max(20.0),
                settings.default_pin_opacity,
            );
            state
                .storage
                .lock()
                .upsert_pin(&pin)
                .map_err(|e| e.to_string())?;
            created_pin = Some(pin);
        }
        "save" => {
            let p = save_path.ok_or_else(|| "save_path required".to_string())?;
            save_image_to_path(&img, p, ExportOptions::default()).map_err(|e| e.to_string())?;
        }
        "pdf" => {
            let p = save_path.ok_or_else(|| "save_path required".to_string())?;
            export_image_to_pdf(
                &img,
                PdfExportOptions {
                    preset: pdf_preset.unwrap_or(PdfPagePreset::A4),
                    ..Default::default()
                },
                p,
            )
            .map_err(|e| e.to_string())?;
        }
        _ => {}
    }
    Ok((doc_id, created_pin))
}

pub fn cancel_long_screenshot(state: &AppState) {
    *state.long_shot.lock() = None;
}

// ===================== Screen Recorder & Recovery =====================

#[derive(Clone, Copy)]
pub enum RecordingSource {
    Region(LogicalRect),
    Window(u64),
}

impl RecordingSource {
    fn frame(self, backend: &dyn pxpaste_platform::PlatformBackend) -> Result<RgbaImage, String> {
        match self {
            Self::Region(rect) => backend.record_region_frame(rect).map_err(|e| e.to_string()),
            Self::Window(id) => backend
                .record_window_frame(id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "Window unavailable".to_string()),
        }
    }
}

fn fit_recording_frame(img: RgbaImage, w: u32, h: u32) -> RgbaImage {
    if (img.width, img.height) == (w, h) {
        return img;
    }
    let small = crate::state::downscale_rgba_fit(&img, w, h);
    let mut canvas = RgbaImage::new_filled(w, h, [0, 0, 0, 255]);
    let offset_x = (w - small.width) / 2;
    let offset_y = (h - small.height) / 2;
    let len = small.width as usize * 4;
    for y in 0..small.height {
        let dst = (((offset_y + y) * w + offset_x) * 4) as usize;
        let src = y as usize * len;
        canvas.pixels[dst..dst + len].copy_from_slice(&small.pixels[src..src + len]);
    }
    canvas
}

pub fn start_recording(
    state: &AppState,
    source: RecordingSource,
    fps: u32,
    record_system_audio: bool,
    record_mic: bool,
    input_cfg: InputOverlayConfig,
) -> Result<String, String> {
    if state.active_recording.lock().is_some() {
        return Err("a recording session is already in progress".into());
    }

    let target_fps = fps.clamp(5, 30);
    let session_id = chrono::Local::now()
        .format("rec-%Y%m%d-%H%M%S-%3f")
        .to_string();
    let first = source.frame(state.platform.as_ref())?;
    let (w, h) = (first.width, first.height);

    let max_frames = (target_fps as usize) * 600;
    let mut store = RecordingSegmentStore::create(
        &state.recordings_dir,
        session_id.clone(),
        w,
        h,
        target_fps,
        max_frames,
    )
    .map_err(|e| e.to_string())?;
    store.push_frame(0, &first).map_err(|e| e.to_string())?;
    drop(first);
    let input_events = Arc::new(Mutex::new(Vec::<InputOverlayEvent>::new()));
    let stop_flag = Arc::new(AtomicBool::new(false));

    #[cfg(target_os = "windows")]
    let audio_handle = if record_system_audio {
        Some(pxpaste_platform::start_wasapi_capture(true))
    } else if record_mic {
        Some(pxpaste_platform::start_wasapi_capture(false))
    } else {
        None
    };
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (record_system_audio, record_mic);
    }

    let stop_clone = stop_flag.clone();
    let interval = Duration::from_secs_f64(1.0 / target_fps as f64);

    let capture_thread = std::thread::spawn(move || {
        let backend = create_platform_backend();
        let started = Instant::now();
        let mut failures = 0;
        let mut deadline = started + interval;
        let frames = std::iter::from_fn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                std::thread::sleep(deadline.saturating_duration_since(Instant::now()));
                if stop_clone.load(Ordering::Relaxed) {
                    return None;
                }
                let now = Instant::now();
                let ts = now.duration_since(started).as_millis() as u64;
                deadline += interval;
                if deadline <= now {
                    deadline = now + interval;
                }
                if let Ok(img) = source.frame(backend.as_ref()) {
                    failures = 0;
                    return Some((ts, fit_recording_frame(img, w, h)));
                }
                failures += 1;
                if failures >= target_fps {
                    break;
                }
            }
            None
        });
        if let Err(e) = store.write_stream(frames) {
            eprintln!("Recording write failed: {e}");
        }
        store
    });

    *state.active_recording.lock() = Some(ActiveRecording {
        session_id: session_id.clone(),
        fps: target_fps,
        stop_flag,
        input_cfg,
        input_events,
        capture_thread,
        #[cfg(target_os = "windows")]
        audio_handle,
    });
    Ok(session_id)
}

pub fn stop_recording(state: &AppState) -> Result<RecordingSummary, String> {
    let rec = state
        .active_recording
        .lock()
        .take()
        .ok_or_else(|| "no active recording session".to_string())?;

    rec.stop_flag.store(true, Ordering::SeqCst);
    let mut store = rec
        .capture_thread
        .join()
        .map_err(|_| "Recording worker interrupted".to_string())?;

    #[cfg(target_os = "windows")]
    let mut audio_wav_path = None;
    #[cfg(not(target_os = "windows"))]
    let audio_wav_path: Option<PathBuf> = None;
    #[cfg(target_os = "windows")]
    if let Some(audio) = rec.audio_handle {
        if let Ok(pcm) = audio.stop() {
            if !pcm.samples.is_empty() {
                let wav_path = store.session_dir().join("audio.wav");
                if pcm.write_wav(&wav_path).is_ok() {
                    let _ = store.set_audio_wav("audio.wav".to_string());
                    audio_wav_path = Some(wav_path);
                }
            }
        }
    }

    store.mark_completed().map_err(|e| e.to_string())?;
    let manifest = store.manifest().clone();
    let input_events = rec.input_events.lock().clone();
    let (width, height) = (manifest.width, manifest.height);
    let duration_ms = manifest.frame_files.last().map_or(0, |f| f.0);
    let summary = RecordingSummary {
        session_id: rec.session_id.clone(),
        width,
        height,
        fps: rec.fps,
        frame_count: manifest.frame_files.len(),
        timestamps: manifest.frame_files.iter().map(|f| f.0).collect(),
        duration_ms,
        has_audio: audio_wav_path.is_some(),
        input_event_count: input_events.len(),
        input_cfg: rec.input_cfg.clone(),
    };

    *state.completed_recording.lock() = Some(Arc::new(CompletedRecording {
        session_id: rec.session_id,
        width,
        height,
        fps: rec.fps,
        manifest,
        audio_wav_path,
        input_events,
        input_cfg: rec.input_cfg,
    }));

    Ok(summary)
}

pub fn get_recording_frame(
    state: &AppState,
    index: usize,
    apply_overlays: bool,
) -> Result<RgbaImage, String> {
    let rec = state
        .completed_recording
        .lock()
        .clone()
        .ok_or_else(|| "no completed recording loaded".to_string())?;
    let (timestamp, file) = rec
        .manifest
        .frame_files
        .get(index)
        .ok_or_else(|| "frame index out of bounds".to_string())?;
    let bytes = std::fs::read(state.recordings_dir.join(&rec.session_id).join(file))
        .map_err(|e| e.to_string())?;
    let image = RgbaImage::from_png_bytes(&bytes)?;
    if apply_overlays && !rec.input_events.is_empty() {
        Ok(composite_recording_overlays(
            &image,
            *timestamp,
            &rec.input_events,
            &rec.input_cfg,
            &[],
        ))
    } else {
        Ok(image)
    }
}

pub fn export_recording(
    state: &AppState,
    rec: &CompletedRecording,
    format: &str,
    trim: Option<TrimRange>,
    out_path: &Path,
    apply_overlays: bool,
) -> Result<usize, String> {
    let overlays = (apply_overlays && !rec.input_events.is_empty())
        .then_some((rec.input_events.as_slice(), &rec.input_cfg));
    export_segments(
        &state.recordings_dir,
        &rec.manifest,
        format,
        trim.as_ref(),
        rec.audio_wav_path.as_deref(),
        out_path,
        overlays,
    )
    .map_err(|e| e.to_string())
}

pub fn list_recoverable_recordings(state: &AppState) -> Vec<RecordingSegmentManifest> {
    let active = state
        .active_recording
        .lock()
        .as_ref()
        .map(|r| r.session_id.clone());
    RecordingSegmentStore::discover_sessions(&state.recordings_dir)
        .into_iter()
        .filter(|m| Some(&m.session_id) != active.as_ref())
        .collect()
}

pub fn delete_recording(state: &AppState, id: &str) -> Result<(), String> {
    if state
        .active_recording
        .lock()
        .as_ref()
        .is_some_and(|r| r.session_id == id)
        || state
            .completed_recording
            .lock()
            .as_ref()
            .is_some_and(|r| r.session_id == id)
    {
        return Err("Recording in use".into());
    }
    RecordingSegmentStore::delete_session(&state.recordings_dir, id).map_err(|e| e.to_string())
}

pub fn load_recoverable_recording(
    state: &AppState,
    session_id: &str,
) -> Result<RecordingSummary, String> {
    let manifests = list_recoverable_recordings(state);
    let manifest = manifests
        .into_iter()
        .find(|m| m.session_id == session_id)
        .ok_or_else(|| format!("recording session not found: {session_id}"))?;

    let audio_wav_path = manifest
        .audio_wav
        .as_ref()
        .map(|f| state.recordings_dir.join(&manifest.session_id).join(f))
        .filter(|p| p.exists());
    let duration_ms = manifest.frame_files.last().map_or(0, |f| f.0);
    let summary = RecordingSummary {
        session_id: manifest.session_id.clone(),
        width: manifest.width,
        height: manifest.height,
        fps: manifest.fps,
        frame_count: manifest.frame_files.len(),
        timestamps: manifest.frame_files.iter().map(|f| f.0).collect(),
        duration_ms,
        has_audio: audio_wav_path.is_some(),
        input_event_count: manifest.input_events.len(),
        input_cfg: InputOverlayConfig::default(),
    };
    *state.completed_recording.lock() = Some(Arc::new(CompletedRecording {
        session_id: manifest.session_id.clone(),
        width: manifest.width,
        height: manifest.height,
        fps: manifest.fps,
        audio_wav_path,
        input_events: manifest.input_events.clone(),
        manifest,
        input_cfg: InputOverlayConfig::default(),
    }));
    Ok(summary)
}

#[cfg(test)]
mod recording_tests {
    use super::*;

    #[test]
    fn resized_window_keeps_original_canvas_and_aspect() {
        let img = RgbaImage::new_filled(8, 4, [20, 30, 40, 255]);
        let frame = fit_recording_frame(img, 4, 4);
        assert_eq!((frame.width, frame.height), (4, 4));
        assert_eq!(&frame.pixels[..4], &[0, 0, 0, 255]);
        assert_eq!(&frame.pixels[16..20], &[20, 30, 40, 255]);
        assert_eq!(&frame.pixels[48..52], &[0, 0, 0, 255]);
    }
}
