use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

use parking_lot::{Mutex, RwLock};
use pxpaste_core::ai_tasks::AiTaskManager;
use pxpaste_core::document::{CaptureMetrics, CaptureSession, ImageDocument, RgbaImage};
use pxpaste_core::geometry::LogicalRect;
use pxpaste_core::settings::AppSettings;
use pxpaste_core::storage::Storage;
use pxpaste_media::recorder::{
    InputOverlayConfig, InputOverlayEvent, RecordedFrame, RecordingSegmentStore,
};
use pxpaste_media::stitch::LongScreenshotStitcher;
use pxpaste_platform::{create_platform_backend, PlatformBackend};

pub struct ActiveLongShot {
    pub region: LogicalRect,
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
    pub capture_session: Mutex<Option<CaptureSession>>,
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
        let orphan_blobs_cleaned = storage.gc_orphan_blobs().unwrap_or(0);
        let settings = storage.load_settings().unwrap_or_default();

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

    pub fn put_and_persist_document(&self, doc: ImageDocument) -> Result<(), String> {
        self.storage
            .lock()
            .save_document(&doc)
            .map_err(|e| e.to_string())?;
        self.documents.write().insert(doc.id.clone(), doc);
        Ok(())
    }
}
