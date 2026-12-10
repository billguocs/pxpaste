pub mod ai_service;
pub mod capture;
pub mod ops;
pub mod state;

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::Instant;

    use parking_lot::Mutex;
    use pxpaste_core::document::{MonitorSnapshot, RgbaImage, WindowCandidate};
    use pxpaste_core::geometry::{
        LogicalRect, MonitorInfo, MonitorRotation, PhysicalRect, PointF64,
    };
    use pxpaste_media::ocr::OcrResult;
    use pxpaste_media::stitch::StitchDirection;
    use pxpaste_platform::{
        AudioDeviceInfo, ClipboardPayload, PermissionState, PlatformBackend, PlatformError,
        PlatformPermissions, PlatformResult, TtsVoiceInfo,
    };
    use uuid::Uuid;

    use crate::capture::{
        cancel_capture_session, capture_desktop_bundle, commit_capture_operation,
        install_capture_bundle_if_current, prepare_capture_session, record_capture_first_frame,
        record_capture_window_ready, CommitAction, CommitCaptureInput,
    };
    use crate::state::AppState;

    struct MockPlatform {
        monitors: Vec<(MonitorInfo, [u8; 4])>,
        clipboard_image: Arc<Mutex<Option<RgbaImage>>>,
    }

    impl MockPlatform {
        fn dual_mixed_dpi(clipboard_image: Arc<Mutex<Option<RgbaImage>>>) -> Self {
            // Left secondary monitor at negative x (100% scale) + right primary monitor (125% scale)
            let left = MonitorInfo {
                id: "left".into(),
                name: "Left 100%".into(),
                logical_bounds: LogicalRect::new(-800.0, 0.0, 800.0, 600.0),
                physical_x: -1000,
                physical_y: 0,
                physical_width: 1000,
                physical_height: 750,
                scale_factor: 1.0,
                rotation: MonitorRotation::Deg0,
                is_primary: false,
            };
            let right = MonitorInfo {
                id: "right".into(),
                name: "Primary 125%".into(),
                logical_bounds: LogicalRect::new(0.0, 0.0, 800.0, 600.0),
                physical_x: 0,
                physical_y: 0,
                physical_width: 1000,
                physical_height: 750,
                scale_factor: 1.25,
                rotation: MonitorRotation::Deg0,
                is_primary: true,
            };
            Self {
                monitors: vec![(left, [20, 120, 240, 255]), (right, [240, 80, 40, 255])],
                clipboard_image,
            }
        }
    }

    impl PlatformBackend for MockPlatform {
        fn platform_name(&self) -> &'static str {
            "mock"
        }
        fn enumerate_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
            Ok(self.monitors.iter().map(|(m, _)| m.clone()).collect())
        }
        fn virtual_physical_bounds(&self) -> PlatformResult<PhysicalRect> {
            Ok(PhysicalRect::new(-1000, 0, 2000, 750))
        }
        fn capture_all_monitors(&self) -> PlatformResult<Vec<MonitorSnapshot>> {
            Ok(self
                .monitors
                .iter()
                .map(|(m, rgba)| MonitorSnapshot {
                    monitor: m.clone(),
                    image: RgbaImage::new_filled(m.physical_width, m.physical_height, *rgba),
                })
                .collect())
        }
        fn capture_logical_region(&self, _region: LogicalRect) -> PlatformResult<RgbaImage> {
            Ok(RgbaImage::new_filled(16, 16, [0, 0, 0, 255]))
        }
        fn enumerate_visible_windows(&self) -> PlatformResult<Vec<WindowCandidate>> {
            Ok(Vec::new())
        }
        fn hit_test_ui_control(&self, _logical_x: f64, _logical_y: f64) -> Option<LogicalRect> {
            None
        }
        fn capture_window_frame(&self, _window_id: u64) -> PlatformResult<Option<RgbaImage>> {
            Ok(None)
        }
        fn send_mouse_scroll(
            &self,
            _: Option<u64>,
            _: f64,
            _: f64,
            _: i32,
            _: bool,
        ) -> PlatformResult<()> {
            Ok(())
        }
        fn get_foreground_window(&self) -> Option<u64> {
            Some(4242)
        }
        fn restore_foreground_window(&self, _handle: u64) {}
        fn set_window_click_through(&self, _: isize, _: bool) -> PlatformResult<()> {
            Ok(())
        }
        fn clipboard_write_image(&self, image: &RgbaImage) -> PlatformResult<()> {
            *self.clipboard_image.lock() = Some(image.clone());
            Ok(())
        }
        fn clipboard_write_text(&self, _text: &str) -> PlatformResult<()> {
            Ok(())
        }
        fn clipboard_read(&self) -> PlatformResult<Option<ClipboardPayload>> {
            Ok(self
                .clipboard_image
                .lock()
                .clone()
                .map(ClipboardPayload::Image))
        }
        fn recognize_text_offline(&self, _: &RgbaImage, _: &str) -> PlatformResult<OcrResult> {
            Err(PlatformError::Unsupported("mock".into()))
        }
        fn available_ocr_languages(&self) -> Vec<String> {
            Vec::new()
        }
        fn list_tts_voices(&self) -> PlatformResult<Vec<TtsVoiceInfo>> {
            Ok(Vec::new())
        }
        fn speak_text(&self, _: &str, _: Option<&str>) -> PlatformResult<()> {
            Ok(())
        }
        fn stop_speaking(&self) -> PlatformResult<()> {
            Ok(())
        }
        fn export_tts_wav(&self, _: &str, _: Option<&str>, _: &Path) -> PlatformResult<usize> {
            Ok(0)
        }
        fn list_audio_devices(&self) -> Vec<AudioDeviceInfo> {
            Vec::new()
        }
        fn permissions(&self) -> PlatformPermissions {
            PlatformPermissions {
                platform: "mock".into(),
                arch: "x86_64".into(),
                screen_recording: PermissionState::Granted,
                accessibility: PermissionState::NotRequired,
                microphone: PermissionState::NotRequired,
            }
        }
        fn request_screen_recording_permission(&self) -> PlatformResult<PermissionState> {
            Ok(PermissionState::Granted)
        }
    }

    #[test]
    fn a_stale_longshot_step_cannot_scroll_or_stitch_a_new_session() {
        let tmp_dir =
            std::env::temp_dir().join(format!("pxpaste-longshot-test-{}", Uuid::new_v4()));
        let state = AppState::initialize_with_backend(
            tmp_dir.clone(),
            Box::new(MockPlatform::dual_mixed_dpi(Arc::new(Mutex::new(None)))),
        )
        .unwrap();
        let region = LogicalRect::new(0.0, 0.0, 16.0, 16.0);
        crate::ops::start_long_screenshot(&state, 1, region, StitchDirection::Vertical, true)
            .unwrap();
        crate::ops::cancel_long_screenshot(&state);
        crate::ops::start_long_screenshot(&state, 2, region, StitchDirection::Vertical, true)
            .unwrap();

        assert!(crate::ops::scroll_long_screenshot(&state, 1, -360).is_err());
        assert!(crate::ops::capture_long_screenshot_step(&state, 1).is_err());
        assert!(crate::ops::capture_long_screenshot_step(&state, 2).is_ok());

        drop(state);
        let _ = std::fs::remove_dir_all(tmp_dir);
    }

    #[test]
    fn shared_capture_commit_and_stale_generation_discard() {
        let tmp_dir = std::env::temp_dir().join(format!("pxpaste-app-test-{}", Uuid::new_v4()));
        let clip_slot = Arc::new(Mutex::new(None));
        let state = AppState::initialize_with_backend(
            tmp_dir.clone(),
            Box::new(MockPlatform::dual_mixed_dpi(clip_slot.clone())),
        )
        .expect("init AppState");

        // 1. Verify stale worker bundle is discarded if cancelled before install
        let gen1 = state.next_capture_generation();
        let bundle1 = capture_desktop_bundle(state.platform.as_ref(), false, Instant::now())
            .expect("capture bundle");
        let _ = cancel_capture_session(&state);
        assert!(install_capture_bundle_if_current(&state, gen1, bundle1).is_none());

        // 2. Prepare active session, record window_ready + first_frame, commit cross-monitor copy
        let prep = prepare_capture_session(&state, false, Instant::now()).expect("prepare");
        assert!(record_capture_window_ready(&state, &prep.session_id).is_some());
        let metrics = record_capture_first_frame(&state, &prep.session_id).expect("first frame");
        assert!(metrics.window_ready_ms.is_some());
        assert!(metrics.first_frame_ms.is_some());

        let outcome = commit_capture_operation(
            &state,
            CommitCaptureInput {
                selection: LogicalRect::new(-100.0, 50.0, 200.0, 100.0),
                start_point: PointF64::new(-100.0, 50.0),
                action: CommitAction::Copy,
                shape: None,
                annotations: Vec::new(),
                save_path: None,
                format: None,
            },
        )
        .expect("commit copy");

        assert!(outcome.restore_focus);
        assert_eq!(outcome.previous_foreground_window, Some(4242));
        let copied = clip_slot.lock().clone().expect("clipboard image written");
        assert_eq!(copied.width, outcome.width);
        assert_eq!(copied.height, outcome.height);
        // Left half of selection came from left monitor (blue), right half from right monitor (red)
        assert_eq!(copied.get_pixel(10, 50), Some([20, 120, 240, 255]));
        assert_eq!(
            copied.get_pixel(copied.width - 10, 50),
            Some([240, 80, 40, 255])
        );
        assert!(state.capture_session.lock().is_none());

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
