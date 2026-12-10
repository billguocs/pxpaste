use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use parking_lot::{Mutex, RwLock};
use pxpaste_core::ai_tasks::AiTaskManager;
use pxpaste_core::document::{CaptureMetrics, CaptureSession, ImageDocument, RgbaImage};
use pxpaste_core::geometry::LogicalRect;
use pxpaste_core::pin::HistoryEntry;
use pxpaste_core::settings::AppSettings;
use pxpaste_core::storage::Storage;
use pxpaste_media::recorder::{
    InputOverlayConfig, InputOverlayEvent, RecordedFrame, RecordingSegmentStore,
};
use pxpaste_media::stitch::LongScreenshotStitcher;
use pxpaste_platform::{create_platform_backend, PlatformBackend};

pub struct ActiveLongShot {
    pub session_id: u64,
    pub region: LogicalRect,
    pub scroll_target: Option<u64>,
    pub stitcher: LongScreenshotStitcher,
    pub rollback_enabled: bool,
}

pub struct ActiveRecording {
    pub session_id: String,
    pub fps: u32,
    pub stop_flag: Arc<AtomicBool>,
    pub input_cfg: InputOverlayConfig,
    pub input_events: Arc<Mutex<Vec<InputOverlayEvent>>>,
    pub frames: Arc<Mutex<Vec<RecordedFrame>>>,
    pub store: Arc<Mutex<RecordingSegmentStore>>,
    pub capture_thread: Option<JoinHandle<()>>,
    #[cfg(target_os = "windows")]
    pub audio_handle: Option<pxpaste_platform::AudioCaptureHandle>,
}

pub struct CompletedRecording {
    pub session_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: Vec<RecordedFrame>,
    pub audio_wav_path: Option<PathBuf>,
    pub input_events: Vec<InputOverlayEvent>,
    pub input_cfg: InputOverlayConfig,
}

pub struct CachedEncodingPreview {
    pub revision: u64,
    pub encoded_bytes: Vec<u8>,
    pub decoded_preview: RgbaImage,
}

/// Resolves the PxPaste data directory, honoring `PXPASTE_DATA_DIR` when set
/// (used during Iced migration to isolate SQLite/blob storage from the legacy app).
pub fn resolve_data_dir(default_folder_name: &str) -> PathBuf {
    if let Ok(override_dir) = std::env::var("PXPASTE_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join(default_folder_name)
}

pub struct AppState {
    pub platform: Box<dyn PlatformBackend>,
    pub storage: Mutex<Storage>,
    pub documents: RwLock<HashMap<String, ImageDocument>>,
    pub capture_session: Mutex<Option<Arc<CaptureSession>>>,
    pub capture_and_copy_mode: AtomicBool,
    pub capture_generation: AtomicU64,
    pub capture_started_at: Mutex<Option<Instant>>,
    pub last_metrics: Mutex<Option<CaptureMetrics>>,
    pub settings: RwLock<AppSettings>,
    pub data_dir: PathBuf,
    pub recordings_dir: PathBuf,
    pub orphan_blobs_cleaned: usize,
    pub long_shot: Mutex<Option<ActiveLongShot>>,
    pub active_recording: Mutex<Option<ActiveRecording>>,
    pub completed_recording: Mutex<Option<CompletedRecording>>,
    pub encoding_preview: Mutex<Option<CachedEncodingPreview>>,
    pub ai_tasks: Mutex<AiTaskManager>,
}

impl AppState {
    pub fn initialize() -> Result<Self, String> {
        Self::initialize_with_dir(resolve_data_dir("PxPaste"))
    }

    pub fn initialize_with_dir(data_dir: PathBuf) -> Result<Self, String> {
        Self::initialize_with_backend(data_dir, create_platform_backend())
    }

    pub fn initialize_with_backend(
        data_dir: PathBuf,
        platform: Box<dyn PlatformBackend>,
    ) -> Result<Self, String> {
        let recordings_dir = data_dir.join("recordings");
        let _ = std::fs::create_dir_all(&recordings_dir);

        let storage = Storage::open(&data_dir).map_err(|e| e.to_string())?;
        let settings = storage.load_settings().map_err(|e| e.to_string())?;
        storage
            .trim_history(settings.capture_history_limit)
            .map_err(|e| e.to_string())?;
        let orphan_blobs_cleaned = storage.gc_orphan_blobs().unwrap_or(0);

        Ok(Self {
            platform,
            storage: Mutex::new(storage),
            documents: RwLock::new(HashMap::new()),
            capture_session: Mutex::new(None),
            capture_and_copy_mode: AtomicBool::new(false),
            capture_generation: AtomicU64::new(0),
            capture_started_at: Mutex::new(None),
            last_metrics: Mutex::new(None),
            settings: RwLock::new(settings),
            data_dir,
            recordings_dir,
            orphan_blobs_cleaned,
            long_shot: Mutex::new(None),
            active_recording: Mutex::new(None),
            completed_recording: Mutex::new(None),
            encoding_preview: Mutex::new(None),
            ai_tasks: Mutex::new(AiTaskManager::default()),
        })
    }

    pub fn next_capture_generation(&self) -> u64 {
        self.capture_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn current_capture_generation(&self) -> u64 {
        self.capture_generation.load(Ordering::SeqCst)
    }

    pub fn get_or_load_document(&self, doc_id: &str) -> Result<ImageDocument, String> {
        if let Some(doc) = self.documents.read().get(doc_id) {
            return Ok(doc.clone());
        }
        let doc = self
            .storage
            .lock()
            .load_document(doc_id)
            .map_err(|e| e.to_string())?;
        self.documents
            .write()
            .insert(doc_id.to_string(), doc.clone());
        Ok(doc)
    }

    /// Loads a document from in-memory cache if present, or directly from disk without
    /// retaining it in RAM (prevents unbounded growth when browsing history/thumbnails).
    pub fn load_document_uncached(&self, doc_id: &str) -> Result<ImageDocument, String> {
        if let Some(doc) = self.documents.read().get(doc_id) {
            return Ok(doc.clone());
        }
        self.storage
            .lock()
            .load_document(doc_id)
            .map_err(|e| e.to_string())
    }

    /// Evicts cached documents not in `keep_ids` to reclaim RGBA pixel buffers.
    pub fn prune_document_cache(&self, keep_ids: &HashSet<String>) {
        let mut docs = self.documents.write();
        docs.retain(|id, _| keep_ids.contains(id));
        docs.shrink_to_fit();
    }

    pub fn put_and_persist_document(&self, doc: ImageDocument) -> Result<(), String> {
        self.storage
            .lock()
            .save_document(&doc)
            .map_err(|e| e.to_string())?;
        self.documents.write().insert(doc.id.clone(), doc);
        Ok(())
    }

    pub fn record_capture_history(&self, entry: &HistoryEntry) {
        let mut storage = self.storage.lock();
        let limit = self.settings.read().capture_history_limit;
        if let Err(error) = storage.add_history_entry(entry, limit) {
            tracing::warn!(%error, "could not record capture history");
        }
    }
}

/// Downscales an RGBA image using crisp bilinear-free area sampling so UI thumbnails
/// and long-screenshot previews use minimal RAM and GPU texture memory.
pub fn downscale_rgba_fit(img: &RgbaImage, max_w: u32, max_h: u32) -> RgbaImage {
    if img.width == 0 || img.height == 0 || (img.width <= max_w && img.height <= max_h) {
        return img.clone();
    }
    let scale = (max_w as f64 / img.width as f64)
        .min(max_h as f64 / img.height as f64)
        .min(1.0);
    let dst_w = ((img.width as f64 * scale).round() as u32).max(1);
    let dst_h = ((img.height as f64 * scale).round() as u32).max(1);
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let sw = img.width as usize;
    let sh = img.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    for dy in 0..dh {
        let sy = ((dy as f64 + 0.5) * sh as f64 / dh as f64) as usize;
        let sy = sy.min(sh - 1);
        for dx in 0..dw {
            let sx = ((dx as f64 + 0.5) * sw as f64 / dw as f64) as usize;
            let sx = sx.min(sw - 1);
            let si = (sy * sw + sx) * 4;
            let di = (dy * dw + dx) * 4;
            out[di..di + 4].copy_from_slice(&img.pixels[si..si + 4]);
        }
    }
    RgbaImage::new(dst_w, dst_h, out)
}
