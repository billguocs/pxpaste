use std::path::Path;

use pxpaste_core::document::{MonitorSnapshot, RgbaImage, WindowCandidate};
use pxpaste_core::geometry::{LogicalRect, MonitorInfo, PhysicalRect};
use pxpaste_media::ocr::OcrResult;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(target_os = "windows")]
mod windows_audio;
#[cfg(target_os = "windows")]
mod windows_backend;
#[cfg(target_os = "windows")]
mod windows_ocr;
#[cfg(target_os = "windows")]
mod windows_tts;

#[cfg(target_os = "macos")]
mod macos_backend;

#[cfg(target_os = "macos")]
mod macos_ocr;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("screen capture failed: {0}")]
    CaptureFailed(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("clipboard error: {0}")]
    Clipboard(String),
    #[error("window operation failed: {0}")]
    WindowOp(String),
    #[error("ocr error: {0}")]
    Ocr(String),
    #[error("tts error: {0}")]
    Tts(String),
    #[error("audio error: {0}")]
    Audio(String),
    #[error("unsupported on current platform: {0}")]
    Unsupported(String),
}

pub type PlatformResult<T> = Result<T, PlatformError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState {
    Granted,
    Denied,
    NotDetermined,
    NotRequired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformPermissions {
    pub platform: String,
    pub arch: String,
    pub screen_recording: PermissionState,
    pub accessibility: PermissionState,
    pub microphone: PermissionState,
}

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Image(RgbaImage),
    Text(String),
    Files(Vec<String>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtsVoiceInfo {
    pub id: String,
    pub name: String,
    pub culture: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_loopback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowFrameResult {
    pub alive: bool,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

pub trait PlatformBackend: Send + Sync {
    fn platform_name(&self) -> &'static str;

    fn enumerate_monitors(&self) -> PlatformResult<Vec<MonitorInfo>>;

    fn virtual_physical_bounds(&self) -> PlatformResult<PhysicalRect>;

    /// Captures a frozen snapshot of every connected monitor.
    /// Must be invoked BEFORE showing any capture overlay window.
    fn capture_all_monitors(&self) -> PlatformResult<Vec<MonitorSnapshot>>;

    /// Captures a specific logical desktop rectangle directly (used for long screenshot & recording).
    fn capture_logical_region(&self, region: LogicalRect) -> PlatformResult<RgbaImage>;

    /// Enumerates visible top-level windows in front-to-back Z-order,
    /// excluding windows owned by this PxPaste process.
    fn enumerate_visible_windows(&self) -> PlatformResult<Vec<WindowCandidate>>;

    /// M3: Returns the UI control bounding rectangle under a global logical point (UI Automation / Accessibility).
    fn hit_test_ui_control(&self, logical_x: f64, logical_y: f64) -> Option<LogicalRect>;

    /// M4: Captures a live frame of a specific OS window handle (even if partially occluded).
    /// Returns `Ok(None)` when the source window has been closed or destroyed.
    fn capture_window_frame(&self, window_id: u64) -> PlatformResult<Option<RgbaImage>>;
    fn record_region_frame(&self, region: LogicalRect) -> PlatformResult<RgbaImage> {
        self.capture_logical_region(region)
    }
    fn record_window_frame(&self, id: u64) -> PlatformResult<Option<RgbaImage>> {
        self.capture_window_frame(id)
    }
    fn recording_window_bounds(&self, id: u64) -> Option<LogicalRect> {
        self.enumerate_visible_windows()
            .ok()?
            .into_iter()
            .find(|w| w.id == id)
            .map(|w| w.logical_bounds)
    }
    fn position_capture_edge(&self, _handle: isize, _bounds: LogicalRect) {}
    fn exclude_recording_controls(&self, _handle: isize) {}

    /// Resolves the window under a logical point before opening the long screenshot panel.
    fn mouse_scroll_target(&self, _logical_x: f64, _logical_y: f64) -> Option<u64> {
        None
    }

    /// Sends a wheel event without moving the pointer or changing the foreground window.
    fn send_mouse_scroll(
        &self,
        target: Option<u64>,
        logical_x: f64,
        logical_y: f64,
        delta: i32,
        horizontal: bool,
    ) -> PlatformResult<()>;

    /// Returns an opaque handle to the current OS foreground window for focus restoration.
    fn get_foreground_window(&self) -> Option<u64>;

    /// Restores focus to a previously saved foreground window handle.
    fn restore_foreground_window(&self, handle: u64);

    /// Opens a web link with the system's default application.
    fn open_url(&self, _url: &str) -> PlatformResult<()> {
        Err(PlatformError::Unsupported("opening web links".into()))
    }

    /// Toggles OS-level mouse click-through on a native window handle (HWND on Windows).
    fn set_window_click_through(&self, native_handle: isize, enabled: bool) -> PlatformResult<()>;

    /// Applies OS-level window opacity (0.15..=1.0) on a native window handle without requiring
    /// a transparent GPU swapchain (avoids mixed opaque/transparent wgpu compositor conflicts on Windows).
    fn set_window_opacity(&self, _native_handle: isize, _opacity: f64) -> PlatformResult<()> {
        Ok(())
    }

    /// Atomically positions and sizes a frameless capture overlay window to cover the exact
    /// physical virtual desktop bounds (prevents Windows mixed-DPI WM_DPICHANGED clamping/rescaling).
    fn position_overlay_window(
        &self,
        _native_handle: isize,
        _bounds: PhysicalRect,
    ) -> PlatformResult<()> {
        Ok(())
    }

    fn clipboard_write_image(&self, image: &RgbaImage) -> PlatformResult<()>;

    fn clipboard_write_text(&self, text: &str) -> PlatformResult<()>;

    fn clipboard_read(&self) -> PlatformResult<Option<ClipboardPayload>>;

    /// M3: Offline OS OCR recognition with per-word source-pixel bounding boxes.
    fn recognize_text_offline(
        &self,
        image: &RgbaImage,
        language_hint: &str,
    ) -> PlatformResult<OcrResult>;

    /// Lists installed offline OCR language tags on this machine.
    fn available_ocr_languages(&self) -> Vec<String>;

    /// M6 #19: Lists installed local TTS voices.
    fn list_tts_voices(&self) -> PlatformResult<Vec<TtsVoiceInfo>>;

    /// M6 #19: Speaks text aloud via system TTS engine.
    fn speak_text(&self, text: &str, voice: Option<&str>) -> PlatformResult<()>;

    /// M6 #19: Stops any active TTS playback.
    fn stop_speaking(&self) -> PlatformResult<()>;

    /// M6 #19: Synthesizes confirmed text directly to a WAV audio file.
    fn export_tts_wav(
        &self,
        text: &str,
        voice: Option<&str>,
        out_path: &Path,
    ) -> PlatformResult<usize>;

    /// M5: Lists available audio capture sources (system loopback & microphones).
    fn list_audio_devices(&self) -> Vec<AudioDeviceInfo>;

    fn permissions(&self) -> PlatformPermissions;

    fn request_screen_recording_permission(&self) -> PlatformResult<PermissionState>;
}

pub fn create_platform_backend() -> Box<dyn PlatformBackend> {
    #[cfg(target_os = "windows")]
    {
        Box::new(windows_backend::WindowsBackend::new())
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(macos_backend::MacOsBackend::new())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Box::new(FallbackBackend)
    }
}

#[cfg(target_os = "windows")]
pub use windows_audio::{start_wasapi_capture, AudioCaptureHandle};
