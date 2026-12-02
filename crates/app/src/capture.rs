use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use pxpaste_core::annotation::AnnotationObject;
use pxpaste_core::compositor::composite_document;
use pxpaste_core::document::{CaptureMetrics, CaptureSession, ImageDocument, RgbaImage};
use pxpaste_core::geometry::{
    compose_selection_image, compose_shaped_selection_image, virtual_desktop_bounds, LogicalRect,
    PhysicalRect, PointF64, RegionHistoryEntry, SelectionShape,
};
use pxpaste_core::pin::{HistoryEntry, PinItem};
use pxpaste_core::settings::ExportFormat;
use pxpaste_media::barcode::decode_barcodes;
use pxpaste_media::{save_image_to_path, ExportOptions};
use pxpaste_platform::{create_platform_backend, PlatformBackend};
use serde::{Deserialize, Serialize};
use tracing::info;
use uuid::Uuid;

use crate::state::AppState;

/// Raw snapshot bundle produced on a capture worker thread before opening any overlay window.
#[derive(Debug, Clone)]
pub struct CapturedDesktopBundle {
    pub session: CaptureSession,
    pub physical_bounds: PhysicalRect,
    pub capture_and_copy: bool,
    pub started_at: Instant,
}

/// Summary returned once a capture session has been installed into `AppState`.
#[derive(Debug, Clone)]
pub struct PreparedCapture {
    pub generation: u64,
    pub session_id: String,
    pub session: Arc<CaptureSession>,
    pub virtual_bounds: LogicalRect,
    pub physical_bounds: PhysicalRect,
    pub metrics: CaptureMetrics,
    pub capture_and_copy: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitAction {
    Copy,
    Pin,
    Save,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommitCaptureInput {
    pub selection: LogicalRect,
    pub start_point: PointF64,
    pub action: CommitAction,
    #[serde(default)]
    pub shape: Option<SelectionShape>,
    #[serde(default)]
    pub annotations: Vec<AnnotationObject>,
    pub save_path: Option<String>,
    pub format: Option<ExportFormat>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommitCaptureOutcome {
    pub document_id: String,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub pin: Option<PinItem>,
    pub saved_bytes: Option<usize>,
    pub copy_done_ms: u64,
    pub restore_focus: bool,
    pub previous_foreground_window: Option<u64>,
}

/// Captures frozen snapshots of every monitor + visible window Z-order on the calling thread
/// (safe to run on a background worker thread). Does NOT mutate `AppState`.
pub fn capture_desktop_bundle(
    platform: &dyn PlatformBackend,
    capture_and_copy: bool,
    started_at: Instant,
) -> Result<CapturedDesktopBundle, String> {
    let prev_fg = platform.get_foreground_window();

    let snap_start = Instant::now();
    let snapshots = platform.capture_all_monitors().map_err(|e| e.to_string())?;
    let snapshot_ms = snap_start.elapsed().as_millis() as u64;

    if snapshots.is_empty() {
        return Err("no active monitors detected".into());
    }

    let win_start = Instant::now();
    let windows = platform.enumerate_visible_windows().unwrap_or_default();
    let window_enum_ms = win_start.elapsed().as_millis() as u64;

    let monitors: Vec<_> = snapshots.iter().map(|s| s.monitor.clone()).collect();
    let virtual_bounds = virtual_desktop_bounds(&monitors);
    let physical_bounds = platform
        .virtual_physical_bounds()
        .map_err(|e| e.to_string())?;

    let metrics = CaptureMetrics {
        snapshot_ms,
        window_enum_ms,
        total_ms: started_at.elapsed().as_millis() as u64,
        window_ready_ms: None,
        first_frame_ms: None,
        copy_done_ms: None,
        monitor_count: snapshots.len(),
        captured_at: Utc::now(),
    };

    let session = CaptureSession::new(snapshots, virtual_bounds, windows, metrics, prev_fg);
    Ok(CapturedDesktopBundle {
        session,
        physical_bounds,
        capture_and_copy,
        started_at,
    })
}

/// Installs a worker-captured bundle into `AppState` ONLY if `expected_generation` is still
/// the active generation (returns `Ok(None)` when cancelled or superseded by a newer capture).
pub fn install_capture_bundle_if_current(
    state: &AppState,
    expected_generation: u64,
    bundle: CapturedDesktopBundle,
) -> Option<PreparedCapture> {
    if state.current_capture_generation() != expected_generation {
        return None;
    }

    let session = Arc::new(bundle.session);
    let session_id = session.id.clone();
    let virtual_bounds = session.virtual_bounds;
    let metrics = session.metrics.clone();

    *state.capture_session.lock() = Some(Arc::clone(&session));
    *state.last_metrics.lock() = Some(metrics.clone());
    *state.capture_started_at.lock() = Some(bundle.started_at);
    state
        .capture_and_copy_mode
        .store(bundle.capture_and_copy, Ordering::SeqCst);

    Some(PreparedCapture {
        generation: expected_generation,
        session_id,
        session,
        virtual_bounds,
        physical_bounds: bundle.physical_bounds,
        metrics,
        capture_and_copy: bundle.capture_and_copy,
    })
}

/// Synchronous convenience wrapper used when capture runs inline on the caller thread.
pub fn prepare_capture_session(
    state: &AppState,
    capture_and_copy: bool,
    started_at: Instant,
) -> Result<PreparedCapture, String> {
    let generation = state.next_capture_generation();
    let bundle = capture_desktop_bundle(state.platform.as_ref(), capture_and_copy, started_at)?;
    install_capture_bundle_if_current(state, generation, bundle)
        .ok_or_else(|| "capture session superseded before installation".to_string())
}

/// Records the timestamp when the overlay window has been created and positioned.
pub fn record_capture_window_ready(state: &AppState, session_id: &str) -> Option<u64> {
    let is_active = state
        .capture_session
        .lock()
        .as_ref()
        .map(|s| s.id == session_id)
        .unwrap_or(false);
    if !is_active {
        return None;
    }
    let elapsed_ms = state
        .capture_started_at
        .lock()
        .map(|t| t.elapsed().as_millis() as u64)?;
    if let Some(m) = state.last_metrics.lock().as_mut() {
        m.window_ready_ms = Some(elapsed_ms);
        m.total_ms = elapsed_ms;
    }
    Some(elapsed_ms)
}

/// Records the timestamp when the overlay has painted its frozen background + interactive canvas.
pub fn record_capture_first_frame(state: &AppState, session_id: &str) -> Option<CaptureMetrics> {
    let is_active = state
        .capture_session
        .lock()
        .as_ref()
        .map(|s| s.id == session_id)
        .unwrap_or(false);
    if !is_active {
        return None;
    }
    let elapsed_ms = state
        .capture_started_at
        .lock()
        .map(|t| t.elapsed().as_millis() as u64)?;
    let updated = {
        let mut guard = state.last_metrics.lock();
        if let Some(m) = guard.as_mut() {
            if m.first_frame_ms.is_none() {
                m.first_frame_ms = Some(elapsed_ms);
            }
            Some(m.clone())
        } else {
            None
        }
    };
    if let Some(ref m) = updated {
        info!(
            session_id,
            snapshot_ms = m.snapshot_ms,
            window_enum_ms = m.window_enum_ms,
            window_ready_ms = m.window_ready_ms,
            first_frame_ms = m.first_frame_ms,
            monitors = m.monitor_count,
            "capture overlay first interactive frame ready"
        );
    }
    updated
}

/// Cancels any active or in-flight capture session and returns the saved foreground window handle.
pub fn cancel_capture_session(state: &AppState) -> Option<u64> {
    state.next_capture_generation();
    *state.capture_started_at.lock() = None;
    state
        .capture_session
        .lock()
        .take()
        .and_then(|s| s.previous_foreground_window)
}

/// Executes selection composition, annotation compositing, persistence, and copy/pin/save side effects.
/// Leaves window closing and focus restoration to the native UI shell.
pub fn commit_capture_operation(
    state: &AppState,
    input: CommitCaptureInput,
) -> Result<CommitCaptureOutcome, String> {
    let commit_start = Instant::now();

    let (source_img, mapping, prev_fg) = {
        let guard = state.capture_session.lock();
        let session = guard
            .as_ref()
            .ok_or_else(|| "no active capture session".to_string())?;
        let composed = if let Some(ref shape) = input.shape {
            compose_shaped_selection_image(&session.snapshots, shape, input.start_point)
        } else {
            compose_selection_image(&session.snapshots, input.selection, input.start_point)
        }
        .ok_or_else(|| "selection does not intersect any monitor".to_string())?;
        (composed.0, composed.1, session.previous_foreground_window)
    };

    // Record Selection Region History separately from Capture Content History (M3)
    let _ = state
        .storage
        .lock()
        .add_region_history(&RegionHistoryEntry {
            id: Uuid::new_v4().to_string(),
            bounds: mapping.logical_selection,
            label: format!(
                "{}×{} @ ({}, {})",
                mapping.logical_selection.width.round() as i32,
                mapping.logical_selection.height.round() as i32,
                mapping.logical_selection.x.round() as i32,
                mapping.logical_selection.y.round() as i32
            ),
            created_at: Utc::now(),
        });

    let width = source_img.width;
    let height = source_img.height;
    let scale = mapping.canvas_scale_factor;

    let doc = ImageDocument::new(
        source_img,
        mapping.logical_selection,
        scale,
        input.annotations,
    );
    let doc_id = doc.id.clone();
    let composited = composite_document(&doc);

    state.put_and_persist_document(doc)?;

    let action_name = match input.action {
        CommitAction::Copy => "copy",
        CommitAction::Pin => "pin",
        CommitAction::Save => "save",
    };

    let history_entry = HistoryEntry {
        id: Uuid::new_v4().to_string(),
        document_id: doc_id.clone(),
        width,
        height,
        scale_factor: scale,
        action: action_name.to_string(),
        created_at: Utc::now(),
    };
    let _ = state.storage.lock().add_history_entry(&history_entry);

    let mut created_pin = None;
    let mut saved_bytes = None;
    let restore_focus;

    match input.action {
        CommitAction::Copy => {
            state
                .platform
                .clipboard_write_image(&composited)
                .map_err(|e| e.to_string())?;
            restore_focus = true;
        }
        CommitAction::Pin => {
            let settings = state.settings.read().clone();
            let pin = PinItem::new_image(
                settings.active_group_id,
                doc_id.clone(),
                width,
                height,
                scale,
                mapping.logical_selection.x,
                mapping.logical_selection.y,
                settings.default_pin_opacity,
            );
            state
                .storage
                .lock()
                .upsert_pin(&pin)
                .map_err(|e| e.to_string())?;
            created_pin = Some(pin);
            restore_focus = false;
        }
        CommitAction::Save => {
            let path = input
                .save_path
                .ok_or_else(|| "save_path is required for save action".to_string())?;
            let settings = state.settings.read().clone();
            let written = save_image_to_path(
                &composited,
                &path,
                ExportOptions {
                    format: input.format.unwrap_or(settings.default_export_format),
                    jpeg_quality: settings.jpeg_quality,
                },
            )
            .map_err(|e| e.to_string())?;
            saved_bytes = Some(written);
            restore_focus = true;
        }
    }

    let copy_done_ms = commit_start.elapsed().as_millis() as u64;
    if let Some(m) = state.last_metrics.lock().as_mut() {
        m.copy_done_ms = Some(copy_done_ms);
    }

    // Release frozen session memory now that commit succeeded.
    state.next_capture_generation();
    *state.capture_session.lock() = None;
    *state.capture_started_at.lock() = None;

    info!(
        action = action_name,
        width, height, scale, copy_done_ms, "capture committed"
    );

    Ok(CommitCaptureOutcome {
        document_id: doc_id,
        width,
        height,
        scale_factor: scale,
        pin: created_pin,
        saved_bytes,
        copy_done_ms,
        restore_focus,
        previous_foreground_window: prev_fg,
    })
}

/// Shared headless CLI entrypoint (`--ocr <file> [lang]` and `--decode-barcode <file>`).
/// Returns `true` when a headless CLI command executed and the process should exit immediately.
pub fn run_headless_cli_if_requested(args: &[String]) -> bool {
    if args.len() >= 3 && args[1] == "--decode-barcode" {
        let path = &args[2];
        match std::fs::read(path).and_then(|b| {
            RgbaImage::from_png_bytes(&b)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        }) {
            Ok(img) => {
                let res = decode_barcodes(&img);
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            }
            Err(e) => eprintln!("decode-barcode error: {e}"),
        }
        return true;
    }
    if args.len() >= 3 && args[1] == "--ocr" {
        let path = &args[2];
        let lang = args.get(3).map(|s| s.as_str()).unwrap_or("auto");
        match std::fs::read(path).and_then(|b| {
            RgbaImage::from_png_bytes(&b)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        }) {
            Ok(img) => {
                let backend = create_platform_backend();
                match backend.recognize_text_offline(&img, lang) {
                    Ok(res) => {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default())
                    }
                    Err(e) => eprintln!("ocr error: {e}"),
                }
            }
            Err(e) => eprintln!("ocr read error: {e}"),
        }
        return true;
    }
    false
}
