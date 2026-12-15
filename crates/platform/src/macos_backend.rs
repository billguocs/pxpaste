use std::path::Path;
use std::sync::Mutex;

use core_foundation::base::CFRelease;
use core_graphics::display::{CGDisplay, CGGetActiveDisplayList};
use core_graphics::event::{CGEventTapLocation, ScrollEventUnit};
use core_graphics::geometry::CGPoint;
use core_graphics::sys::{CGEventRef, CGEventSourceRef};
use objc2::rc::Retained;
use objc2::AnyThread;
// Retain the existing AppKit speech backend for this release.
#[allow(deprecated)]
use objc2_app_kit::NSSpeechSynthesizer;
use objc2_app_kit::{NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeString, NSWorkspace};
use objc2_foundation::{NSData, NSString, NSURL};
use pxpaste_core::document::{MonitorSnapshot, RgbaImage, WindowCandidate};
use pxpaste_core::geometry::{LogicalRect, MonitorInfo, MonitorRotation, PhysicalRect};
use pxpaste_media::ocr::OcrResult;

use crate::{
    AudioDeviceInfo, ClipboardPayload, PermissionState, PlatformBackend, PlatformError,
    PlatformPermissions, PlatformResult, TtsVoiceInfo,
};

extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
    fn CGEventPost(tap: CGEventTapLocation, event: CGEventRef);
}

static ACTIVE_SYNTH: Mutex<Option<usize>> = Mutex::new(None);

#[derive(Default)]
pub struct MacOsBackend;

impl MacOsBackend {
    pub fn new() -> Self {
        Self
    }
}

fn window_pixels(cg_image: &core_graphics::image::CGImage) -> RgbaImage {
    let w = cg_image.width() as u32;
    let h = cg_image.height() as u32;
    let bpr = cg_image.bytes_per_row();
    let raw = cg_image.data();
    let slice = raw.bytes();
    let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..(h as usize) {
        let row = &slice[y * bpr..y * bpr + (w as usize) * 4];
        let dst = &mut rgba[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        for x in 0..(w as usize) {
            let i = x * 4;
            dst[i] = row[i + 2];
            dst[i + 1] = row[i + 1];
            dst[i + 2] = row[i];
            dst[i + 3] = 255;
        }
    }

    RgbaImage::new(w, h, rgba)
}

impl PlatformBackend for MacOsBackend {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    fn enumerate_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        let mut display_ids = [0u32; 16];
        let mut count = 0u32;
        let err = unsafe {
            CGGetActiveDisplayList(
                display_ids.len() as u32,
                display_ids.as_mut_ptr(),
                &mut count,
            )
        };
        if err != 0 {
            return Err(PlatformError::CaptureFailed(format!(
                "CGGetActiveDisplayList error {err}"
            )));
        }

        let main_id = CGDisplay::main().id;
        let mut monitors = Vec::with_capacity(count as usize);
        for (idx, &id) in display_ids[..count as usize].iter().enumerate() {
            let display = CGDisplay::new(id);
            let bounds = display.bounds();
            let mode = display.display_mode();
            let (pw, ph) = mode
                .map(|m| (m.pixel_width() as u32, m.pixel_height() as u32))
                .unwrap_or((bounds.size.width as u32, bounds.size.height as u32));
            let scale = if bounds.size.width > 0.0 {
                (pw as f64 / bounds.size.width).max(1.0)
            } else {
                1.0
            };

            monitors.push(MonitorInfo {
                id: format!("cg-display-{id}"),
                name: format!(
                    "Display {} ({}x{} @ {}%)",
                    idx + 1,
                    pw,
                    ph,
                    (scale * 100.0).round() as u32
                ),
                logical_bounds: LogicalRect::new(
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.size.width,
                    bounds.size.height,
                ),
                physical_x: (bounds.origin.x * scale).round() as i32,
                physical_y: (bounds.origin.y * scale).round() as i32,
                physical_width: pw,
                physical_height: ph,
                scale_factor: scale,
                rotation: MonitorRotation::Deg0,
                is_primary: id == main_id,
            });
        }
        Ok(monitors)
    }

    fn virtual_physical_bounds(&self) -> PlatformResult<PhysicalRect> {
        let monitors = self.enumerate_monitors()?;
        let bounds = pxpaste_core::geometry::virtual_desktop_bounds(&monitors);
        Ok(PhysicalRect::new(
            bounds.x.round() as i32,
            bounds.y.round() as i32,
            bounds.width.round().max(1.0) as u32,
            bounds.height.round().max(1.0) as u32,
        ))
    }

    fn capture_all_monitors(&self) -> PlatformResult<Vec<MonitorSnapshot>> {
        if !unsafe { CGPreflightScreenCaptureAccess() } {
            return Err(PlatformError::PermissionDenied(
                "Screen Recording permission required on macOS".into(),
            ));
        }

        let monitors = self.enumerate_monitors()?;
        let mut snapshots = Vec::with_capacity(monitors.len());
        for monitor in monitors {
            let id_num: u32 = monitor
                .id
                .strip_prefix("cg-display-")
                .and_then(|s| s.parse().ok())
                .unwrap_or_else(|| CGDisplay::main().id);
            let display = CGDisplay::new(id_num);
            let cg_image = display.image().ok_or_else(|| {
                PlatformError::CaptureFailed(format!("failed to capture macOS display {id_num}"))
            })?;
            snapshots.push(MonitorSnapshot {
                monitor,
                image: window_pixels(&cg_image),
            });
        }
        Ok(snapshots)
    }

    fn enumerate_visible_windows(&self) -> PlatformResult<Vec<WindowCandidate>> {
        use core_foundation::{dictionary::CFDictionary, number::CFNumber, string::CFString};
        use core_graphics::{geometry::CGRect, window as cg};
        let Some(windows) = cg::create_window_list(
            cg::kCGWindowListOptionOnScreenOnly | cg::kCGWindowListExcludeDesktopElements,
            0,
        )
        .and_then(cg::create_description_from_array) else {
            return Ok(Vec::new());
        };
        Ok(windows
            .iter()
            .enumerate()
            .filter_map(|(idx, info)| {
                let number = |key: &str| {
                    info.find(CFString::new(key))?
                        .downcast::<CFNumber>()?
                        .to_i64()
                };
                let string = |key: &str| {
                    info.find(CFString::new(key))?
                        .downcast::<CFString>()
                        .map(|s| s.to_string())
                };
                if number("kCGWindowLayer")? != 0
                    || number("kCGWindowOwnerPID")? == i64::from(std::process::id())
                {
                    return None;
                }
                let rect = CGRect::from_dict_representation(
                    &info
                        .find(CFString::new("kCGWindowBounds"))?
                        .downcast::<CFDictionary>()?,
                )?;
                if rect.size.width < 2.0 || rect.size.height < 2.0 {
                    return None;
                }
                let process_name = string("kCGWindowOwnerName")?;
                Some(WindowCandidate {
                    id: number("kCGWindowNumber")? as u64,
                    title: string("kCGWindowName")
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| process_name.clone()),
                    process_name,
                    logical_bounds: LogicalRect::new(
                        rect.origin.x,
                        rect.origin.y,
                        rect.size.width,
                        rect.size.height,
                    ),
                    z_order: idx as i32,
                })
            })
            .collect())
    }

    fn capture_logical_region(&self, region: LogicalRect) -> PlatformResult<RgbaImage> {
        let snaps = self.capture_all_monitors()?;
        let start = pxpaste_core::geometry::PointF64::new(region.x + 1.0, region.y + 1.0);
        pxpaste_core::geometry::compose_selection_image(&snaps, region, start)
            .map(|(img, _)| img)
            .ok_or_else(|| {
                PlatformError::CaptureFailed("region did not intersect any display".into())
            })
    }

    fn hit_test_ui_control(&self, _logical_x: f64, _logical_y: f64) -> Option<LogicalRect> {
        None
    }

    fn record_region_frame(&self, region: LogicalRect) -> PlatformResult<RgbaImage> {
        use core_graphics::{
            geometry::{CGRect, CGSize},
            window as cg,
        };
        // Quartz accepts global screen points. Avoid capturing every display on each tick.
        let rect = CGRect::new(
            &CGPoint::new(region.x, region.y),
            &CGSize::new(region.width, region.height),
        );
        if let Some(image) = cg::create_image(
            rect,
            cg::kCGWindowListOptionOnScreenOnly,
            0,
            cg::kCGWindowImageShouldBeOpaque,
        ) {
            return Ok(window_pixels(&image));
        }
        self.capture_logical_region(region)
    }

    fn capture_window_frame(&self, window_id: u64) -> PlatformResult<Option<RgbaImage>> {
        use core_graphics::{geometry::CGRect, window as cg};
        extern "C" {
            static CGRectNull: CGRect;
        }
        Ok(cg::create_image(
            unsafe { CGRectNull },
            cg::kCGWindowListOptionIncludingWindow,
            window_id as u32,
            cg::kCGWindowImageBoundsIgnoreFraming | cg::kCGWindowImageShouldBeOpaque,
        )
        .map(|image| window_pixels(&image)))
    }

    fn send_mouse_scroll(
        &self,
        _target: Option<u64>,
        logical_x: f64,
        logical_y: f64,
        delta: i32,
        horizontal: bool,
    ) -> PlatformResult<()> {
        let lines = delta / 120;
        let (count, vertical, horizontal) = if horizontal {
            (2, 0, lines)
        } else {
            (1, lines, 0)
        };
        // SAFETY: A null source selects the default Quartz event source. The created
        // event is checked before use and released after posting.
        unsafe {
            if !CGPreflightPostEventAccess() {
                return Err(PlatformError::PermissionDenied(
                    "Accessibility access is required for auto-scroll on macOS".into(),
                ));
            }
            let event = CGEventCreateScrollWheelEvent2(
                std::ptr::null_mut(),
                ScrollEventUnit::LINE,
                count,
                vertical,
                horizontal,
                0,
            );
            if event.is_null() {
                return Err(PlatformError::WindowOp(
                    "could not create a scroll event".into(),
                ));
            }
            CGEventSetLocation(event, CGPoint::new(logical_x, logical_y));
            CGEventPost(CGEventTapLocation::HID, event);
            CFRelease(event.cast());
        }
        Ok(())
    }

    fn get_foreground_window(&self) -> Option<u64> {
        None
    }

    fn restore_foreground_window(&self, _handle: u64) {}

    fn open_url(&self, url: &str) -> PlatformResult<()> {
        let url = NSURL::URLWithString(&NSString::from_str(url))
            .ok_or_else(|| PlatformError::WindowOp("invalid URL".into()))?;
        if NSWorkspace::sharedWorkspace().openURL(&url) {
            Ok(())
        } else {
            Err(PlatformError::WindowOp(
                "the system could not open the URL".into(),
            ))
        }
    }

    fn set_window_click_through(
        &self,
        _native_handle: isize,
        _enabled: bool,
    ) -> PlatformResult<()> {
        Ok(())
    }

    /// Native AppKit `NSPasteboard` PNG write (no `osascript` subprocess).
    fn clipboard_write_image(&self, image: &RgbaImage) -> PlatformResult<()> {
        let png = image.to_png_bytes().map_err(PlatformError::Clipboard)?;
        unsafe {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let data = NSData::with_bytes(&png);
            let ok = pb.setData_forType(Some(&data), NSPasteboardTypePNG);
            if ok {
                Ok(())
            } else {
                Err(PlatformError::Clipboard(
                    "NSPasteboard::setData_forType(PNG) failed".into(),
                ))
            }
        }
    }

    /// Native AppKit `NSPasteboard` UTF-8 string write (no `pbcopy` subprocess).
    fn clipboard_write_text(&self, text: &str) -> PlatformResult<()> {
        unsafe {
            let pb = NSPasteboard::generalPasteboard();
            pb.clearContents();
            let ns_str = NSString::from_str(text);
            let ok = pb.setString_forType(&ns_str, NSPasteboardTypeString);
            if ok {
                Ok(())
            } else {
                Err(PlatformError::Clipboard(
                    "NSPasteboard::setString_forType failed".into(),
                ))
            }
        }
    }

    /// Native AppKit `NSPasteboard` read supporting PNG images and UTF-8 text (no `pbpaste`).
    fn clipboard_read(&self) -> PlatformResult<Option<ClipboardPayload>> {
        unsafe {
            let pb = NSPasteboard::generalPasteboard();
            if let Some(data) = pb.dataForType(NSPasteboardTypePNG) {
                let bytes = data.to_vec();
                if let Ok(img) = RgbaImage::from_png_bytes(&bytes) {
                    return Ok(Some(ClipboardPayload::Image(img)));
                }
            }
            if let Some(ns_str) = pb.stringForType(NSPasteboardTypeString) {
                let text = ns_str.to_string();
                if !text.is_empty() {
                    return Ok(Some(ClipboardPayload::Text(text)));
                }
            }
        }
        Ok(None)
    }

    fn recognize_text_offline(
        &self,
        _image: &RgbaImage,
        language_hint: &str,
    ) -> PlatformResult<OcrResult> {
        Ok(OcrResult {
            language: language_hint.to_string(),
            engine_name: "macOS Vision (native harness)".to_string(),
            full_text: String::new(),
            lines: Vec::new(),
        })
    }

    fn available_ocr_languages(&self) -> Vec<String> {
        vec!["zh-Hans".into(), "zh-Hant".into(), "en-US".into()]
    }

    /// Native AppKit `NSSpeechSynthesizer::availableVoices` (no external shell commands).
    #[allow(deprecated)]
    fn list_tts_voices(&self) -> PlatformResult<Vec<TtsVoiceInfo>> {
        let voices = NSSpeechSynthesizer::availableVoices();
        let mut out = Vec::new();
        for voice_id in voices.iter() {
            let id = voice_id.to_string();
            let display = id.rsplit('.').next().unwrap_or(&id).to_string();
            out.push(TtsVoiceInfo {
                id,
                name: display,
                culture: "macOS".to_string(),
            });
        }
        Ok(out)
    }

    /// Native AppKit `NSSpeechSynthesizer` speech playback (no `say` / `killall`).
    #[allow(deprecated)]
    fn speak_text(&self, text: &str, voice: Option<&str>) -> PlatformResult<()> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::Tts("cannot speak empty text".into()));
        }
        self.stop_speaking()?;
        let voice_ns = voice.map(NSString::from_str);
        let synth: Option<Retained<NSSpeechSynthesizer>> =
            NSSpeechSynthesizer::initWithVoice(NSSpeechSynthesizer::alloc(), voice_ns.as_deref());
        let synth = synth.unwrap_or_default();
        let ns_text = NSString::from_str(trimmed);
        synth.startSpeakingString(&ns_text);
        let raw_ptr = Retained::into_raw(synth) as usize;
        if let Ok(mut guard) = ACTIVE_SYNTH.lock() {
            *guard = Some(raw_ptr);
        }
        Ok(())
    }

    #[allow(deprecated)]
    fn stop_speaking(&self) -> PlatformResult<()> {
        if let Ok(mut guard) = ACTIVE_SYNTH.lock() {
            if let Some(raw_ptr) = guard.take() {
                unsafe {
                    if let Some(synth) =
                        Retained::<NSSpeechSynthesizer>::from_raw(raw_ptr as *mut _)
                    {
                        synth.stopSpeaking();
                    }
                }
            }
        }
        Ok(())
    }

    #[allow(deprecated)]
    fn export_tts_wav(
        &self,
        text: &str,
        voice: Option<&str>,
        out_path: &Path,
    ) -> PlatformResult<usize> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::Tts("cannot export empty text".into()));
        }
        let voice_ns = voice.map(NSString::from_str);
        let synth =
            NSSpeechSynthesizer::initWithVoice(NSSpeechSynthesizer::alloc(), voice_ns.as_deref())
                .unwrap_or_default();
        let ns_text = NSString::from_str(trimmed);
        let path_ns = NSString::from_str(&out_path.display().to_string());
        let url = NSURL::fileURLWithPath(&path_ns);
        let ok = synth.startSpeakingString_toURL(&ns_text, &url);
        if !ok {
            return Err(PlatformError::Tts(
                "NSSpeechSynthesizer::startSpeakingString_toURL failed".into(),
            ));
        }
        Ok(std::fs::metadata(out_path)
            .map(|m| m.len() as usize)
            .unwrap_or(0))
    }

    fn list_audio_devices(&self) -> Vec<AudioDeviceInfo> {
        vec![
            AudioDeviceInfo {
                id: "sck_system_audio".into(),
                name: "ScreenCaptureKit System Audio".into(),
                is_loopback: true,
            },
            AudioDeviceInfo {
                id: "avfoundation_mic".into(),
                name: "Default Microphone (AVFoundation)".into(),
                is_loopback: false,
            },
        ]
    }

    fn permissions(&self) -> PlatformPermissions {
        let screen = if unsafe { CGPreflightScreenCaptureAccess() } {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        };
        PlatformPermissions {
            platform: "macos".to_string(),
            arch: std::env::consts::ARCH.to_string(),
            screen_recording: screen,
            accessibility: PermissionState::NotDetermined,
            microphone: PermissionState::NotDetermined,
        }
    }

    fn request_screen_recording_permission(&self) -> PlatformResult<PermissionState> {
        let granted = unsafe { CGRequestScreenCaptureAccess() };
        Ok(if granted {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        })
    }
}
