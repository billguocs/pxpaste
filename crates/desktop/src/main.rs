#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture_frame;
mod dashboard;
mod dock;
mod hotkeys;
mod i18n;
mod longshot;
mod onboarding;
mod overlay;
mod overlay_draw;
mod overlay_edit;
mod pins;
mod recorder;
#[cfg(target_os = "windows")]
mod single_instance;
mod theme_ui;
mod tool_size;
mod tray;
mod updates;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::event;
use iced::futures::channel::mpsc;
use iced::futures::StreamExt;
use iced::keyboard;
use iced::mouse;
use iced::time;
use iced::widget::{container, image as iced_image, operation, Space};
use iced::window;
use iced::{Element, Event, Length, Point, Rectangle, Size, Subscription, Task, Theme};
use pxpaste_app::capture::{
    cancel_capture_session, capture_desktop_bundle, commit_capture_operation,
    install_capture_bundle_if_current, record_capture_window_ready, run_headless_cli_if_requested,
    CapturedDesktopBundle, CommitAction, CommitCaptureInput, CommitCaptureOutcome,
};
use pxpaste_app::ops::{self, RecordingSummary};
use pxpaste_app::state::{downscale_rgba_fit, resolve_data_dir, AppState};
use pxpaste_core::ai_tasks::{AiTaskKind, AiTaskRecord};
use pxpaste_core::annotation::{AnnotationKind, AnnotationObject};
use pxpaste_core::compositor::composite_document;
use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::{LogicalRect, PhysicalRect, PointF64};
use pxpaste_core::pin::{PinContent, PinItem};
use pxpaste_core::settings::{normalize_language, normalize_theme_mode, AppSettings, ExportFormat};
use pxpaste_core::sync::{
    apply_sync_envelope, extract_sync_envelope, merge_sync_envelopes, CloudSyncEnvelope,
};
use pxpaste_media::barcode::{decode_barcode_file, supported_barcode_formats, DecodedBarcode};
use pxpaste_media::exporters::{
    convert_formula, StructuredDocument, TableDocument, TranslationDocument,
};
use pxpaste_media::ocr::OcrResult;
use pxpaste_media::pdf::PdfPagePreset;
use pxpaste_media::recorder::InputOverlayConfig;
use pxpaste_media::stitch::{StitchDirection, StitchFrameStatus, StitchUpdate};
#[cfg(target_os = "windows")]
use raw_window_handle::RawWindowHandle;
use tracing::{error, info, warn};

use crate::dashboard::{
    history_scroll_id, view_dashboard, DashboardMessage, DashboardState, DashboardTab, GroupNotice,
    DEVELOPER_PROFILE_URL,
};
use crate::dock::{view_dock, DockMessage};
use crate::hotkeys::{validate_shortcut_edit, CaptureShortcutStatus, HotkeyAction, NativeHotkeys};
use crate::i18n::tr;
use crate::longshot::{view_longshot, LongshotMessage, LongshotViewState};
use crate::onboarding::FirstUseGuide;
use crate::overlay::{
    begin_draft_annotation, inline_input_id, update_draft_annotation, view_overlay, DragMode,
    InlinePrompt, OverlayMessage, OverlayTool, OverlayViewState,
};
use crate::overlay_draw::{hit_test_handle, HandleId};
use crate::pins::{view_pin, PinMessage, PinTool, PinViewState};
use crate::recorder::{view_recorder, RecorderMessage, RecorderViewState};
use crate::theme_ui::{iced_theme_for_mode, is_light_mode};
use crate::tray::{take_signal_receiver, NativeSignal, NativeTray};

#[derive(Debug, Clone)]
struct StartupOptions {
    data_dir: PathBuf,
    auto_capture: bool,
    auto_pin_clipboard: bool,
    auto_dashboard: bool,
}

fn scroll_history_to(fraction: f32) -> Task<Message> {
    operation::snap_to(
        history_scroll_id(),
        operation::RelativeOffset {
            x: 0.0,
            y: fraction,
        },
    )
}

fn parse_startup_options(args: &[String]) -> StartupOptions {
    let mut data_dir = resolve_data_dir("PxPaste");
    let mut auto_capture = false;
    let mut auto_pin_clipboard = false;
    let mut auto_dashboard = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--data-dir" if i + 1 < args.len() => {
                data_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--capture" => {
                auto_capture = true;
                i += 1;
            }
            "--pin-clipboard" => {
                auto_pin_clipboard = true;
                i += 1;
            }
            "--dashboard" => {
                auto_dashboard = true;
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    StartupOptions {
        data_dir,
        auto_capture,
        auto_pin_clipboard,
        auto_dashboard,
    }
}

enum WindowKind {
    Overlay(Box<OverlayViewState>),
    Pin(Box<PinViewState>),
    RecordingBar(Instant),
    Dock,
    Dashboard(Box<DashboardState>),
    Longshot(Box<LongshotViewState>),
    Recorder(Box<RecorderViewState>),
}

#[derive(Debug, Clone)]
enum Message {
    CaptureKey(window::Id, keyboard::key::Physical, keyboard::Modifiers),
    LostFocus(window::Id),
    CheckUpdate,
    UpdateChecked(Result<Option<updates::Release>, String>),
    PackageReady(Result<Arc<updates::Package>, String>),
    NativeSignal(NativeSignal),
    StartCapture {
        capture_and_copy: bool,
        delay_seconds: u8,
    },
    CaptureWorkerFinished {
        generation: u64,
        result: Result<CapturedDesktopBundle, String>,
    },
    OverlayWindowOpened(window::Id),
    OverlayPositioned(window::Id),
    WindowResized(window::Id, Size),
    WindowMoved(window::Id, Point),
    WindowCloseRequested(window::Id),
    WindowClosed(window::Id),
    Overlay(window::Id, OverlayMessage),
    UiControlProbeFinished {
        generation: u64,
        rect: Option<LogicalRect>,
    },
    RequestOverlaySaveAs,
    OverlaySavePathPicked(Option<PathBuf>),
    CommitFinished {
        action: CommitAction,
        result: Result<CommitCaptureOutcome, String>,
    },
    CaptureCopyFeedbackTick,
    GroupNoticeTick,
    CancelCapture,

    // Pin windows
    PinWindowOpened(window::Id, String),
    Pin(window::Id, PinMessage),
    PinHoverChanged(window::Id, bool),
    CloseHoveredPin,
    PinOcrFinished(window::Id, Result<OcrResult, String>),
    PinBarcodesFinished(window::Id, Result<Vec<DecodedBarcode>, String>),
    PinSavePathPicked(window::Id, bool, Option<PathBuf>),
    PinFromClipboard,
    RestoreLastClosedPin,
    ToggleGroupVisibility,
    LiveFrame(ops::LiveSource, Option<iced_image::Handle>),

    // Dock
    ToggleDock,
    Dock(window::Id, DockMessage),

    // Dashboard
    OpenDashboard,
    Dashboard(window::Id, DashboardMessage),
    DashboardSavePathPicked(String, Option<PathBuf>),
    DashboardStudioResult(String),
    DashboardOcrFinished(window::Id, u64, Result<OcrResult, String>),
    DashboardAiFinished(window::Id, u64, Result<AiTaskRecord, String>),
    DashboardBarcodesFinished {
        win_id: window::Id,
        doc_id: Option<String>,
        result: Option<Result<Vec<DecodedBarcode>, String>>,
    },

    // Longshot
    StartLongshot(LogicalRect),
    LongshotStarted {
        region: LogicalRect,
        session_id: u64,
        result: Result<(StitchUpdate, RgbaImage), String>,
    },
    Longshot(window::Id, LongshotMessage),
    LongshotStepFinished(
        window::Id,
        Result<(StitchUpdate, Option<RgbaImage>), String>,
    ),
    LongshotManualTick,
    LongshotAutoTick,
    LongshotSavePathPicked(String, Option<PathBuf>),

    // Recorder
    StartRecordingRegion(LogicalRect),
    RecordingTick,
    DragRecordingBar(window::Id),
    StopRecordingNow,
    OpenRecorderWith(RecordingSummary),
    Recorder(window::Id, RecorderMessage),
    RecorderPlayTick,
    RecorderFrameReady(window::Id, String, usize, Option<iced_image::Handle>),
    RecorderExportPicked(String, String, Option<PathBuf>),
    RecorderExportDone(String, PathBuf, Result<usize, String>),

    // Global keyboard / lifecycle
    KeyPressed {
        win_id: window::Id,
        key: keyboard::Key,
        modifiers: keyboard::Modifiers,
        repeat: bool,
    },
    ToggleLanguage,
    ToggleTheme,
    Quit,
}

struct DesktopApp {
    state: Arc<AppState>,
    tray: Option<NativeTray>,
    hotkeys: Option<NativeHotkeys>,
    recording_key: Option<HotkeyAction>,
    update_status: updates::Status,
    first_use_guide: FirstUseGuide,
    windows: HashMap<window::Id, WindowKind>,
    overlay_window_id: Option<window::Id>,
    dock_window_id: Option<window::Id>,
    dashboard_window_id: Option<window::Id>,
    longshot_window_id: Option<window::Id>,
    longshot_frame: Option<capture_frame::CaptureFrame>,
    recording_frame: Option<capture_frame::CaptureFrame>,
    longshot_starting: bool,
    recorder_window_id: Option<window::Id>,
    exporting_session: Option<String>,
    recording_after_close: Option<(window::Id, LogicalRect)>,
    /// Separate mapping from persisted pin ID to active Iced `window::Id`.
    pin_windows: HashMap<String, window::Id>,
    hovered_pin_window: Option<window::Id>,
    committing: bool,
    capture_copy_feedback_at: Option<Instant>,
}

impl DesktopApp {
    fn boot(opts: StartupOptions) -> (Self, Task<Message>) {
        let first_use_guide = FirstUseGuide::load(&opts.data_dir);
        let app_state = match AppState::initialize_with_dir(opts.data_dir.clone()) {
            Ok(s) => Arc::new(s),
            Err(err) => {
                error!(error = %err, dir = %opts.data_dir.display(), "failed to initialize AppState");
                panic!("failed to initialize PxPaste AppState: {err}");
            }
        };

        if let Err(error) = first_use_guide.remember_pending() {
            warn!(%error, "failed to persist pending first-use guide");
        }

        let settings = app_state.settings.read().clone();
        let tray = match NativeTray::new(&settings) {
            Ok(t) => Some(t),
            Err(err) => {
                warn!(error = %err, "system tray initialization failed");
                None
            }
        };
        let hotkeys = match NativeHotkeys::new(&settings.shortcuts) {
            Ok(h) => Some(h),
            Err(err) => {
                warn!(error = %err, "global hotkey initialization failed");
                None
            }
        };

        info!(
            data_dir = %app_state.data_dir.display(),
            lang = %settings.language,
            capture_hotkey = %settings.shortcuts.capture,
            "PxPaste Iced daemon booted"
        );

        let mut app = Self {
            state: app_state,
            tray,
            hotkeys,
            recording_key: None,
            update_status: updates::Status::Idle,
            first_use_guide,
            windows: HashMap::new(),
            overlay_window_id: None,
            dock_window_id: None,
            dashboard_window_id: None,
            longshot_window_id: None,
            longshot_frame: None,
            recording_frame: None,
            longshot_starting: false,
            recorder_window_id: None,
            exporting_session: None,
            recording_after_close: None,
            pin_windows: HashMap::new(),
            hovered_pin_window: None,
            committing: false,
            capture_copy_feedback_at: None,
        };

        let mut boot_tasks: Vec<Task<Message>> = Vec::new();

        if settings.auto_update_check {
            boot_tasks.push(Task::done(Message::CheckUpdate));
        }
        app.close_session_pins();
        // Restore open pins from previous session if configured
        for pin in ops::startup_pins_to_restore(&app.state) {
            boot_tasks.push(app.open_pin_window(pin));
        }
        if settings.show_floating_dock {
            boot_tasks.push(app.open_dock_window());
        }
        if opts.auto_capture {
            boot_tasks.push(Task::done(Message::StartCapture {
                capture_and_copy: false,
                delay_seconds: 0,
            }));
        } else if opts.auto_pin_clipboard {
            boot_tasks.push(Task::done(Message::PinFromClipboard));
        } else if opts.auto_dashboard || app.first_use_guide.pending {
            boot_tasks.push(Task::done(Message::OpenDashboard));
        }

        (app, Task::batch(boot_tasks))
    }

    fn title(&self, window_id: window::Id) -> String {
        let lang = self.state.settings.read().language.clone();
        match self.windows.get(&window_id) {
            Some(WindowKind::Overlay(_)) => tr(&lang, "PxPaste 截图", "PxPaste Capture").into(),
            Some(WindowKind::Pin(_)) => tr(&lang, "PxPaste 贴图", "PxPaste Pin").into(),
            Some(WindowKind::RecordingBar(_)) => "PxPaste REC".into(),
            Some(WindowKind::Dock) => tr(&lang, "PxPaste 悬浮栏", "PxPaste Dock").into(),
            Some(WindowKind::Dashboard(_)) => "PxPaste".into(),
            Some(WindowKind::Longshot(_)) => {
                tr(&lang, "PxPaste 长截图", "PxPaste Long Screenshot").into()
            }
            Some(WindowKind::Recorder(_)) => {
                tr(&lang, "PxPaste 录屏剪辑", "PxPaste Recorder & Trim").into()
            }
            None => "PxPaste".into(),
        }
    }

    fn theme(&self, _window_id: window::Id) -> Theme {
        let mode = self.state.settings.read().theme_mode.clone();
        iced_theme_for_mode(&mode)
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(native_signal_stream).map(Message::NativeSignal),
            window::close_requests().map(Message::WindowCloseRequested),
            window::close_events().map(Message::WindowClosed),
            window::events().filter_map(|(id, ev)| match ev {
                window::Event::Resized(size) => Some(Message::WindowResized(id, size)),
                window::Event::Moved(pos) => Some(Message::WindowMoved(id, pos)),
                _ => None,
            }),
        ];

        if self.state.settings.read().auto_update_check {
            subs.push(time::every(Duration::from_secs(86400)).map(|_| Message::CheckUpdate));
        }
        if self.recording_key.is_some() {
            subs.push(event::listen_with(|event, _, id| match event {
                Event::Keyboard(keyboard::Event::KeyPressed {
                    physical_key,
                    modifiers,
                    repeat: false,
                    ..
                }) => Some(Message::CaptureKey(id, physical_key, modifiers)),
                Event::Window(window::Event::Unfocused) => Some(Message::LostFocus(id)),
                _ => None,
            }));
        }
        // Track pointer hover enter/leave on Pin windows so pressing Esc immediately closes the hovered Pin.
        if !self.pin_windows.is_empty() {
            subs.push(event::listen_with(|ev, _status, win_id| match ev {
                Event::Mouse(mouse::Event::CursorEntered) => {
                    Some(Message::PinHoverChanged(win_id, true))
                }
                Event::Mouse(mouse::Event::CursorLeft) => {
                    Some(Message::PinHoverChanged(win_id, false))
                }
                _ => None,
            }));
        }

        // Observe only unhandled key events; keep the subscription off when idle.
        let history_active = self.dashboard_window_id.is_some_and(|id| {
            matches!(self.windows.get(&id), Some(WindowKind::Dashboard(d)) if d.active_tab == DashboardTab::History && !d.showing_recently_deleted)
        });
        if self.recording_key.is_none()
            && (self.overlay_window_id.is_some()
                || self.longshot_window_id.is_some()
                || !self.pin_windows.is_empty()
                || (cfg!(target_os = "macos") && self.dashboard_window_id.is_some())
                || history_active)
        {
            subs.push(event::listen_with(|event, status, win_id| {
                match (event, status) {
                    (
                        Event::Keyboard(keyboard::Event::KeyPressed {
                            key,
                            modifiers,
                            repeat,
                            ..
                        }),
                        event::Status::Ignored,
                    ) => Some(Message::KeyPressed {
                        win_id,
                        key,
                        modifiers,
                        repeat,
                    }),
                    _ => None,
                }
            }));
        }

        let mut sources = HashSet::new();
        for kind in self.windows.values() {
            if let WindowKind::Pin(p) = kind {
                if p.is_live_window() {
                    if let Some(src) = ops::LiveSource::from_content(&p.pin.content) {
                        if sources.insert(src) {
                            subs.push(Subscription::run_with(src, live_frames));
                        }
                    }
                }
            }
        }

        if self.dashboard_window_id.is_some_and(|id|matches!(self.windows.get(&id),Some(WindowKind::Dashboard(d)) if d.group_notice.is_some())){
            subs.push(time::every(Duration::from_millis(250)).map(|_|Message::GroupNoticeTick));
        }
        // Longshot auto-scroll timer
        if self.auto_scrolling_longshot().is_some() {
            subs.push(time::every(Duration::from_millis(420)).map(|_| Message::LongshotAutoTick));
        } else if self.longshot_window_id.is_some() {
            subs.push(time::every(Duration::from_millis(150)).map(|_| Message::LongshotManualTick));
        }

        if self.capture_copy_feedback_at.is_some() {
            subs.push(
                time::every(Duration::from_millis(250)).map(|_| Message::CaptureCopyFeedbackTick),
            );
        }

        // Recorder playback timer
        if self.recording_bar_id().is_some() {
            subs.push(time::every(Duration::from_millis(66)).map(|_| Message::RecordingTick));
        }
        let rec_playing = self
            .recorder_window_id
            .and_then(|id| self.windows.get(&id))
            .map(|wk| matches!(wk, WindowKind::Recorder(r) if r.playing))
            .unwrap_or(false);
        if rec_playing {
            subs.push(time::every(Duration::from_millis(16)).map(|_| Message::RecorderPlayTick));
        }

        Subscription::batch(subs)
    }

    fn active_overlay(&self) -> Option<&OverlayViewState> {
        let id = self.overlay_window_id?;
        match self.windows.get(&id) {
            Some(WindowKind::Overlay(ov)) => Some(ov),
            _ => None,
        }
    }

    fn active_overlay_mut(&mut self) -> Option<&mut OverlayViewState> {
        let id = self.overlay_window_id?;
        match self.windows.get_mut(&id) {
            Some(WindowKind::Overlay(ov)) => Some(ov),
            _ => None,
        }
    }

    fn close_overlay_window(&mut self) -> Task<Message> {
        if let Some(win_id) = self.overlay_window_id.take() {
            self.windows.remove(&win_id);
            return window::close(win_id);
        }
        Task::none()
    }

    fn close_session_pins(&self) {
        let restore = self.state.settings.read().restore_pins_on_startup;
        if let Err(error) = self.state.storage.lock().close_session_pins(restore) {
            warn!(%error, "failed to reconcile session pins");
        }
    }

    fn open_pin_window(&mut self, pin: PinItem) -> Task<Message> {
        self.open_pin_with_frame(pin, None)
    }
    fn open_pin_with_frame(&mut self, pin: PinItem, first: Option<RgbaImage>) -> Task<Message> {
        if let Some(&existing_id) = self.pin_windows.get(&pin.id) {
            return window::gain_focus(existing_id);
        }

        let initial_img = match &pin.content {
            PinContent::Image { .. } => ops::get_pin_composited_image(&self.state, &pin.id).ok(),
            PinContent::LiveWindow { .. } => first.or_else(|| {
                ops::LiveSource::from_content(&pin.content)?
                    .capture(self.state.platform.as_ref())
                    .ok()
                    .flatten()
            }),
            _ => None,
        };
        if initial_img.is_none()
            && matches!(
                pin.content,
                PinContent::Image { .. } | PinContent::LiveWindow { .. }
            )
        {
            if let Err(error) = ops::close_pin_record(&self.state, &pin.id) {
                warn!(%error, "failed to close unavailable pin");
            }
            return Task::none();
        }
        let groups = self
            .state
            .storage
            .lock()
            .list_pin_groups()
            .unwrap_or_default();
        let lang = self.state.settings.read().language.clone();
        let pin_id = pin.id.clone();

        #[cfg(target_os = "windows")]
        let platform_specific = window::settings::PlatformSpecific {
            drag_and_drop: false,
            skip_taskbar: true,
            undecorated_shadow: true,
            corner_preference: window::settings::platform::CornerPreference::RoundSmall,
        };
        #[cfg(not(target_os = "windows"))]
        let platform_specific = window::settings::PlatformSpecific::default();

        let is_light = is_light_mode(&self.state.settings.read().theme_mode);
        let view_state = PinViewState::new(pin, initial_img, groups, lang, is_light);
        let pin = &view_state.pin;
        let Size {
            width: disp_w,
            height: disp_h,
        } = view_state.display_size();
        let (pos_x, pos_y) = {
            let monitors = self.state.platform.enumerate_monitors().unwrap_or_default();
            if monitors.is_empty() {
                (pin.x.max(0.0) as f32, pin.y.max(0.0) as f32)
            } else {
                let vb = pxpaste_core::geometry::virtual_desktop_bounds(&monitors);
                let max_x = (vb.x + vb.width - (disp_w as f64).min(vb.width)).max(vb.x);
                let max_y = (vb.y + vb.height - (disp_h as f64).min(vb.height)).max(vb.y);
                (
                    pin.x.clamp(vb.x, max_x) as f32,
                    pin.y.clamp(vb.y, max_y) as f32,
                )
            }
        };

        let settings = window::Settings {
            size: Size::new(disp_w, disp_h),
            position: window::Position::Specific(Point::new(pos_x, pos_y)),
            visible: !pin.hidden,
            resizable: false,
            decorations: false,
            // Use opaque swapchain + native OS layered alpha so mixed Dashboard/Overlay/Pin
            // windows never hit wgpu transparent surface conflicts on Windows GPUs.
            transparent: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            platform_specific,
            ..window::Settings::default()
        };

        let (win_id, open_task) = window::open(settings);

        self.pin_windows.insert(pin_id.clone(), win_id);
        self.windows
            .insert(win_id, WindowKind::Pin(Box::new(view_state)));

        open_task.map(move |id| Message::PinWindowOpened(id, pin_id.clone()))
    }

    fn clear_hovered_pin_if(&mut self, win_id: window::Id) {
        if self.hovered_pin_window == Some(win_id) {
            self.hovered_pin_window = None;
            self.sync_context_escape();
        }
    }

    fn auto_scrolling_longshot(&self) -> Option<window::Id> {
        self.longshot_window_id.filter(|id| {
            matches!(self.windows.get(id), Some(WindowKind::Longshot(ls)) if ls.auto_scrolling)
        })
    }

    fn stop_key_recording(&mut self) {
        if self.recording_key.take().is_none() {
            return;
        }
        if let Some(hk) = &mut self.hotkeys {
            hk.apply_shortcuts(&self.state.settings.read().shortcuts);
        }
        self.sync_context_escape();
        let status = self.capture_shortcut_status();
        let rejected = self.rejected_shortcuts().to_vec();
        if let Some(WindowKind::Dashboard(d)) = self
            .dashboard_window_id
            .and_then(|id| self.windows.get_mut(&id))
        {
            d.capture_shortcut_status = status;
            d.rejected_shortcuts = rejected;
        }
    }

    fn sync_context_escape(&mut self) {
        if self.recording_key.is_some() {
            return;
        }
        let active = self.hovered_pin_window.is_some() || self.auto_scrolling_longshot().is_some();
        if let Some(hotkeys) = &mut self.hotkeys {
            hotkeys.set_context_escape_active(active);
        }
    }

    fn sync_theme_everywhere(&mut self, mode: &str) {
        let normalized = normalize_theme_mode(mode);
        let light = is_light_mode(&normalized);
        for wk in self.windows.values_mut() {
            match wk {
                WindowKind::Pin(p) => p.is_light = light,
                WindowKind::Dashboard(d) => d.settings.theme_mode = normalized.clone(),
                _ => {}
            }
        }
    }

    fn apply_pin_opacity(&self, win_id: window::Id, opacity: f64) -> Task<Message> {
        let app_state = Arc::clone(&self.state);
        window::run(win_id, move |win| {
            #[cfg(target_os = "windows")]
            {
                if let Ok(handle) = win.window_handle() {
                    if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                        let _ = app_state
                            .platform
                            .set_window_opacity(win32.hwnd.get(), opacity);
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (win, app_state, opacity);
            }
        })
        .discard()
    }

    fn apply_pin_passthrough(&self, win_id: window::Id, enabled: bool) -> Task<Message> {
        let iced_task = if enabled {
            window::enable_mouse_passthrough(win_id)
        } else {
            window::disable_mouse_passthrough(win_id)
        };
        let app_state = Arc::clone(&self.state);
        let native_task = window::run(win_id, move |win| {
            #[cfg(target_os = "windows")]
            {
                if let Ok(handle) = win.window_handle() {
                    if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                        let _ = app_state
                            .platform
                            .set_window_click_through(win32.hwnd.get(), enabled);
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = (win, app_state, enabled);
            }
        })
        .discard();
        Task::batch([iced_task, native_task])
    }

    fn recording_bar_id(&self) -> Option<window::Id> {
        self.windows
            .iter()
            .find_map(|(id, w)| matches!(w, WindowKind::RecordingBar(_)).then_some(*id))
    }

    fn begin_recording(
        &mut self,
        source: ops::RecordingSource,
        region: LogicalRect,
    ) -> Task<Message> {
        if let Some(id) = self.recording_bar_id() {
            return window::gain_focus(id);
        }
        if let Err(error) = ops::start_recording(
            &self.state,
            source,
            30,
            false,
            false,
            InputOverlayConfig::default(),
        ) {
            warn!(%error,"recording unavailable");
            if let Some(WindowKind::Dashboard(d)) = self
                .dashboard_window_id
                .and_then(|id| self.windows.get_mut(&id))
            {
                d.toast = Some(
                    tr(
                        &d.settings.language,
                        "无法开始录屏，请检查录屏权限或刷新窗口列表",
                        "Check recording permissions or refresh the window list",
                    )
                    .into(),
                );
            }
            return Task::none();
        }
        let started = Instant::now();
        let target = match source {
            ops::RecordingSource::Window(id) => Some(id),
            _ => None,
        };
        let region = target
            .and_then(|id| self.state.platform.recording_window_bounds(id))
            .unwrap_or(region);
        let screen = self
            .state
            .platform
            .enumerate_monitors()
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.logical_bounds)
            .max_by(|a, b| {
                let area =
                    |rect: LogicalRect| rect.intersect(&region).map_or(0.0, |r| r.width * r.height);
                area(*a).total_cmp(&area(*b))
            })
            .unwrap_or(region);
        let x = (region.right() - 220.0).clamp(screen.x, (screen.right() - 220.0).max(screen.x));
        let y = if region.y - screen.y >= 52.0 {
            region.y - 50.0
        } else if region.right() + 230.0 <= screen.right() {
            region.y + 6.0
        } else if screen.bottom() - region.bottom() >= 52.0 {
            region.bottom() + 6.0
        } else {
            screen.y + 8.0
        };
        let x = if y >= region.y && y < region.bottom() && region.right() + 230.0 <= screen.right()
        {
            region.right() + 6.0
        } else {
            x
        };
        let (id, open) = window::open(window::Settings {
            size: Size::new(220.0, 44.0),
            position: window::Position::Specific(Point::new(
                x as f32,
                y.clamp(screen.y, (screen.bottom() - 44.0).max(screen.y)) as f32,
            )),
            resizable: false,
            decorations: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            #[cfg(windows)]
            platform_specific: window::settings::PlatformSpecific {
                skip_taskbar: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let (frame, outline) =
            capture_frame::CaptureFrame::open(&self.state, region, screen, Some(started), target);
        self.recording_frame = Some(frame);
        self.windows.insert(id, WindowKind::RecordingBar(started));
        self.refresh_open_dashboard();
        #[cfg(windows)]
        let controls = {
            let state = Arc::clone(&self.state);
            open.then(move |id| {
                let state = Arc::clone(&state);
                window::run(id, move |win| {
                    if let Ok(handle) = win.window_handle() {
                        if let RawWindowHandle::Win32(native) = handle.as_raw() {
                            state.platform.exclude_recording_controls(native.hwnd.get());
                        }
                    }
                })
                .discard()
            })
        };
        #[cfg(target_os = "macos")]
        let controls = open.then(capture_frame::configure_mac);
        #[cfg(not(any(windows, target_os = "macos")))]
        let controls = open.discard();
        Task::batch([outline, controls])
    }

    fn open_dock_window(&mut self) -> Task<Message> {
        if let Some(id) = self.dock_window_id {
            return window::gain_focus(id);
        }

        #[cfg(target_os = "windows")]
        let platform_specific = window::settings::PlatformSpecific {
            drag_and_drop: false,
            skip_taskbar: true,
            undecorated_shadow: true,
            corner_preference: window::settings::platform::CornerPreference::Round,
        };
        #[cfg(not(target_os = "windows"))]
        let platform_specific = window::settings::PlatformSpecific::default();

        let settings = window::Settings {
            size: Size::new(280.0, 46.0),
            position: window::Position::Specific(Point::new(48.0, 48.0)),
            visible: true,
            resizable: false,
            decorations: false,
            transparent: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            platform_specific,
            ..window::Settings::default()
        };
        let (win_id, open_task) = window::open(settings);
        self.dock_window_id = Some(win_id);
        self.windows.insert(win_id, WindowKind::Dock);
        open_task.discard()
    }

    fn document_preview_handle(
        &self,
        id: &str,
        width: u32,
        height: u32,
    ) -> Option<iced_image::Handle> {
        let doc = self.state.load_document_uncached(id).ok()?;
        let image = downscale_rgba_fit(&composite_document(&doc), width, height);
        Some(iced_image::Handle::from_rgba(
            image.width,
            image.height,
            image.pixels,
        ))
    }

    fn refresh_pin_thumbs(&mut self, win_id: window::Id) {
        let Some(WindowKind::Dashboard(d)) = self.windows.get(&win_id) else {
            return;
        };
        if d.active_tab != DashboardTab::Pins {
            return;
        }
        let mut thumbs = HashMap::new();
        for pin in d
            .pins
            .iter()
            .filter(|p| p.group_id == d.settings.active_group_id)
        {
            let PinContent::Image { document_id, .. } = &pin.content else {
                continue;
            };
            if thumbs.contains_key(document_id) {
                continue;
            }
            if let Some(handle) = self.document_preview_handle(document_id, 480, 288) {
                thumbs.insert(document_id.clone(), handle);
            }
        }
        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
            d.pin_thumbs = thumbs;
        }
    }

    fn refresh_history_thumbs(&mut self, win_id: window::Id) {
        let Some(WindowKind::Dashboard(dashboard)) = self.windows.get(&win_id) else {
            return;
        };
        let mut thumbs = HashMap::new();
        for h in dashboard.visible_history_entries() {
            if thumbs.contains_key(&h.document_id) {
                continue;
            }
            if let Some(handle) = self.document_preview_handle(&h.document_id, 480, 288) {
                thumbs.insert(h.document_id.clone(), handle);
            }
        }
        if let Some(WindowKind::Dashboard(dashboard)) = self.windows.get_mut(&win_id) {
            dashboard.history_thumbs = thumbs;
        }
    }

    fn refresh_recently_deleted(&mut self, win_id: window::Id) {
        let result = self.state.storage.lock().list_recently_deleted();
        if let Some(WindowKind::Dashboard(dashboard)) = self.windows.get_mut(&win_id) {
            match result {
                Ok(entries) => {
                    dashboard.recently_deleted = entries;
                    dashboard.recently_deleted_error = None;
                }
                Err(error) => {
                    dashboard.recently_deleted.clear();
                    dashboard.recently_deleted_error = Some(error.to_string());
                }
            }
            dashboard.select_recently_deleted_page(dashboard.recently_deleted_page);
        }
        self.refresh_history_thumbs(win_id);
    }

    fn prune_unused_memory(&self) {
        let mut keep_docs = HashSet::new();
        for wk in self.windows.values() {
            match wk {
                WindowKind::Pin(pv) => {
                    if let PinContent::Image { document_id, .. } = &pv.pin.content {
                        keep_docs.insert(document_id.clone());
                    }
                }
                WindowKind::Dashboard(d)
                    if !d.selected_doc_id.is_empty() && d.active_tab == DashboardTab::Studio =>
                {
                    keep_docs.insert(d.selected_doc_id.clone());
                }
                _ => {}
            }
        }
        self.state.prune_document_cache(&keep_docs);
        if self.dashboard_window_id.is_none() {
            *self.state.encoding_preview.lock() = None;
        }
        if self.recorder_window_id.is_none() {
            *self.state.completed_recording.lock() = None;
        }
    }

    fn rejected_shortcuts(&self) -> &[String] {
        self.hotkeys
            .as_ref()
            .map_or(&[], |hk| hk.rejected_shortcuts.as_slice())
    }

    fn capture_shortcut_status(&self) -> CaptureShortcutStatus {
        self.hotkeys.as_ref().map_or(
            CaptureShortcutStatus::Unavailable,
            NativeHotkeys::capture_status,
        )
    }

    fn build_dashboard_state(&self) -> DashboardState {
        let diag = ops::get_diagnostics(&self.state);
        let settings = self.state.settings.read().clone();
        let storage = self.state.storage.lock();
        let groups = storage.list_pin_groups().unwrap_or_default();
        let pins = storage.list_pins(true).unwrap_or_default();
        let history = storage
            // The cleanup target is not a visibility cap: filter across retained history.
            .list_history(i64::MAX as usize)
            .unwrap_or_default();
        let reg_hist = storage.list_region_history(20).unwrap_or_default();
        drop(storage);

        let tts_voices = self.state.platform.list_tts_voices().unwrap_or_default();
        let bc_formats = supported_barcode_formats();
        let visible_windows = self
            .state
            .platform
            .enumerate_visible_windows()
            .unwrap_or_default();
        let recoverable_recs = ops::list_recoverable_recordings(&self.state);
        let recording_active = self.state.active_recording.lock().is_some();

        let mut dashboard = DashboardState::new(
            diag,
            settings,
            groups,
            pins,
            history,
            tts_voices,
            bc_formats,
            visible_windows,
            reg_hist,
            recoverable_recs,
            recording_active,
        );
        dashboard.show_first_use_guide = self.first_use_guide.pending;
        dashboard.capture_shortcut_status = self.capture_shortcut_status();
        dashboard.rejected_shortcuts = self.rejected_shortcuts().to_vec();
        dashboard
    }

    fn refresh_groups(&mut self, id: window::Id, notice: Option<GroupNotice>) {
        let (groups, pins) = {
            let db = self.state.storage.lock();
            (
                db.list_pin_groups().unwrap_or_default(),
                db.list_pins(true).unwrap_or_default(),
            )
        };
        for kind in self.windows.values_mut() {
            if let WindowKind::Pin(p) = kind {
                p.groups.clone_from(&groups);
                if let Some(pin) = pins.iter().find(|pin| pin.id == p.pin.id) {
                    p.pin.group_id.clone_from(&pin.group_id);
                }
            }
        }
        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&id) {
            d.settings
                .active_group_id
                .clone_from(&self.state.settings.read().active_group_id);
            d.groups = groups;
            d.pins = pins;
            d.pin_preview = None;
            d.deleting_group = None;
            d.group_notice = notice.map(|n| (Instant::now(), n));
            d.toast = None;
        }
        self.refresh_pin_thumbs(id);
    }

    fn refresh_open_dashboard(&mut self) {
        let Some(dash_id) = self.dashboard_window_id else {
            return;
        };
        let needs_thumbs = matches!(
            self.windows.get(&dash_id),
            Some(WindowKind::Dashboard(d)) if matches!(d.active_tab,DashboardTab::History|DashboardTab::Studio)
        );
        let fresh = self.build_dashboard_state();
        if let Some(WindowKind::Dashboard(existing)) = self.windows.get_mut(&dash_id) {
            existing.diagnostics = fresh.diagnostics;
            existing.capture_shortcut_status = fresh.capture_shortcut_status;
            existing.rejected_shortcuts = fresh.rejected_shortcuts;
            existing.active_capture_shortcut = fresh.active_capture_shortcut;
            existing.settings = fresh.settings;
            existing.groups = fresh.groups;
            existing.pins = fresh.pins;
            existing.replace_history(fresh.history);
            existing.history_thumbs.clear();
            existing.visible_windows = fresh.visible_windows;
            existing.region_history = fresh.region_history;
            existing.recoverable_recs = fresh.recoverable_recs;
            existing.recording_active = fresh.recording_active;
            if !existing
                .history
                .iter()
                .any(|entry| entry.document_id == existing.selected_doc_id)
            {
                existing.select_studio_doc(fresh.selected_doc_id);
            }
            existing.studio_page = existing.studio_page.min(existing.studio_pages() - 1);
        }
        self.refresh_pin_thumbs(dash_id);
        if needs_thumbs {
            if matches!(self.windows.get(&dash_id), Some(WindowKind::Dashboard(d)) if d.showing_recently_deleted)
            {
                self.refresh_recently_deleted(dash_id);
            } else {
                self.refresh_history_thumbs(dash_id);
            }
        }
    }

    fn sync_tray_and_language(&mut self, settings: &AppSettings) {
        if let Some(ref tray) = self.tray {
            tray.refresh(settings);
        }
        let lang = &settings.language;
        for wk in self.windows.values_mut() {
            match wk {
                WindowKind::Overlay(ov) => ov.language = lang.to_string(),
                WindowKind::Pin(p) => p.language = lang.to_string(),
                WindowKind::Dashboard(d) => d.settings.language = lang.to_string(),
                WindowKind::Longshot(ls) => ls.language = lang.to_string(),
                WindowKind::Recorder(r) => r.language = lang.to_string(),
                WindowKind::RecordingBar(_) | WindowKind::Dock => {}
            }
        }
    }

    fn dispatch_commit(
        &mut self,
        action: CommitAction,
        save_path: Option<String>,
    ) -> Task<Message> {
        if self.committing {
            return Task::none();
        }
        if let Some(ov) = self.active_overlay_mut() {
            ov.finish_edit(true);
        }
        let Some((selection, start_point, shape, annotations)) =
            self.active_overlay().and_then(|ov| {
                let sel = ov.effective_selection_bounds()?;
                Some((
                    sel,
                    ov.start_point,
                    ov.build_selection_shape(),
                    ov.annotations.objects().to_vec(),
                ))
            })
        else {
            return Task::none();
        };
        if selection.width < 2.0 || selection.height < 2.0 {
            return Task::none();
        }
        self.committing = true;
        let close_task = self.close_overlay_window();
        let app_state = Arc::clone(&self.state);

        let commit_task = Task::perform(
            async move {
                let (tx, rx) = iced::futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    let res = commit_capture_operation(
                        &app_state,
                        CommitCaptureInput {
                            selection,
                            start_point,
                            action,
                            shape,
                            annotations,
                            save_path,
                            format: None,
                        },
                    );
                    let _ = tx.send(res);
                });
                rx.await
                    .unwrap_or_else(|_| Err("commit worker cancelled".to_string()))
            },
            move |result| Message::CommitFinished { action, result },
        );

        Task::batch([close_task, commit_task])
    }

    fn handle_overlay_message(&mut self, win_id: window::Id, ev: OverlayMessage) -> Task<Message> {
        if self.overlay_window_id != Some(win_id) {
            return Task::none();
        }

        match ev {
            OverlayMessage::SelectTool(tool) => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(true);
                    ov.active_tool = tool;
                    ov.tool_size.refresh_input(tool);
                    ov.inline_prompt = None;
                    if tool == OverlayTool::Polygon {
                        ov.polygon_points.clear();
                        ov.polygon_closed = false;
                    }
                }
                Task::none()
            }
            OverlayMessage::PickColor => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.picking = true;
                }
                Task::none()
            }
            OverlayMessage::SelectColor(idx) => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.sampled = None;
                    ov.active_color_idx = idx;
                    ov.sync_edit();
                }
                Task::none()
            }
            OverlayMessage::StepNumberChanged(value) => {
                if let Some(edit) = self.active_overlay_mut().and_then(|ov| ov.edit.as_mut()) {
                    edit.set_number(value);
                }
                Task::none()
            }
            OverlayMessage::ToolSizeChanged(input) => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.tool_size.edit(ov.active_tool, input);
                    ov.sync_draft_size();
                    ov.sync_edit();
                }
                Task::none()
            }
            OverlayMessage::ToolSizeSubmitted => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.tool_size.refresh_input(ov.active_tool);
                }
                Task::none()
            }
            OverlayMessage::ToolSizeScrolled(delta) => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.tool_size.scroll(ov.active_tool, delta);
                    ov.sync_draft_size();
                    ov.sync_edit();
                }
                Task::none()
            }
            OverlayMessage::OpenWatermarkPrompt => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(true);
                    ov.active_tool = OverlayTool::Text;
                    ov.tool_size.refresh_input(OverlayTool::Text);
                    let center = Point::new(
                        (ov.viewport_size.width * 0.5 - 180.0).max(20.0),
                        (ov.viewport_size.height * 0.5 - 24.0).max(20.0),
                    );
                    ov.inline_prompt = Some(InlinePrompt {
                        value: "PxPaste".to_string(),
                        local_pos: center,
                        doc_pos: PointF64::new(0.0, 0.0),
                        is_watermark: true,
                    });
                    return operation::focus(inline_input_id());
                }
                Task::none()
            }
            OverlayMessage::InlineTextChanged(val) => {
                if let Some(ov) = self.active_overlay_mut() {
                    if let Some(ref mut p) = ov.inline_prompt {
                        p.value = val;
                        ov.sync_edit();
                    }
                }
                Task::none()
            }
            OverlayMessage::InlineTextSubmit => {
                if let Some(ov) = self.active_overlay_mut() {
                    if ov.edit.is_some() {
                        ov.finish_edit(true);
                        return Task::none();
                    }
                    if let Some(prompt) = ov.inline_prompt.take() {
                        let trimmed = prompt.value.trim().to_string();
                        if !trimmed.is_empty() {
                            let color = ov.active_color();
                            let sw = ov.tool_size.stroke;
                            let obj = if prompt.is_watermark {
                                AnnotationObject::new(
                                    color,
                                    2.0,
                                    1.0,
                                    AnnotationKind::Watermark {
                                        text: trimmed,
                                        font_size: ov.tool_size.text,
                                        angle_deg: -28.0,
                                        tile: true,
                                    },
                                )
                            } else {
                                AnnotationObject::new(
                                    color,
                                    sw,
                                    1.0,
                                    AnnotationKind::Text {
                                        x: prompt.doc_pos.x,
                                        y: prompt.doc_pos.y,
                                        content: trimmed,
                                        font_size: ov.tool_size.text,
                                    },
                                )
                            };
                            ov.annotations.push(obj);
                        }
                    }
                }
                Task::none()
            }
            OverlayMessage::InlineTextCancel => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(false);
                    ov.inline_prompt = None;
                }
                Task::none()
            }
            OverlayMessage::Undo => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(true);
                    ov.annotations.undo();
                }
                Task::none()
            }
            OverlayMessage::Redo => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(false);
                    ov.annotations.redo();
                }
                Task::none()
            }
            OverlayMessage::ActionLongshot => {
                let region = self
                    .active_overlay()
                    .and_then(|ov| ov.effective_selection_bounds());
                if let Some(r) = region {
                    return self.update(Message::StartLongshot(r));
                }
                Task::none()
            }
            OverlayMessage::ActionRecord => {
                let region = self
                    .active_overlay()
                    .and_then(|ov| ov.effective_selection_bounds());
                if let Some(r) = region {
                    return self.update(Message::StartRecordingRegion(r));
                }
                Task::none()
            }
            OverlayMessage::ActionPin => self.dispatch_commit(CommitAction::Pin, None),
            OverlayMessage::ActionSave => self.update(Message::RequestOverlaySaveAs),
            OverlayMessage::ActionCopy => self.dispatch_commit(CommitAction::Copy, None),
            OverlayMessage::ActionCancel => self.update(Message::CancelCapture),

            OverlayMessage::PointerPressed { local, logical } => {
                let mut focus_inline = false;
                if let Some(ov) = self.active_overlay_mut() {
                    ov.cursor_local = Some(local);
                    ov.cursor_logical = Some(logical);
                    if ov.picking {
                        ov.pick_color(logical);
                        return Task::none();
                    }
                    if ov.grab_edit(ov.logical_to_doc_pixel(logical)) {
                        return Task::none();
                    }
                    ov.finish_edit(true);
                    ov.inline_prompt = None;
                    ov.drag_anchor = Some(logical);

                    if ov.active_tool == OverlayTool::Polygon {
                        if ov.polygon_closed {
                            ov.polygon_points.clear();
                            ov.polygon_closed = false;
                        }
                        ov.polygon_points.push(logical);
                        ov.recompute_polygon_selection();
                        return Task::none();
                    }

                    if ov.active_tool == OverlayTool::MultiRect && ov.selection.is_some() {
                        ov.drag_mode = DragMode::AddingMultiRect;
                        ov.draft_extra_rect =
                            Some(LogicalRect::new(logical.x, logical.y, 0.0, 0.0));
                        return Task::none();
                    }

                    if let Some(sel) = ov.selection {
                        let vp = Rectangle::with_size(ov.viewport_size);
                        let local_sel = ov.logical_rect_to_local(sel, vp);

                        if ov.active_tool == OverlayTool::Select {
                            if let Some(handle) = hit_test_handle(local_sel, local) {
                                ov.drag_mode = DragMode::ResizingSelection(handle);
                                ov.drag_initial_selection = Some(sel);
                                return Task::none();
                            }
                        }

                        if sel.contains_point(logical) {
                            let doc_pt = ov.logical_to_doc_pixel(logical);
                            if ov.begin_edit(local, doc_pt) {
                                return if ov.inline_prompt.is_some() {
                                    operation::focus(inline_input_id())
                                } else {
                                    Task::none()
                                };
                            }
                            if ov.active_tool == OverlayTool::Select {
                                ov.drag_mode = DragMode::MovingSelection;
                                ov.drag_initial_selection = Some(sel);
                                return Task::none();
                            }

                            if ov.active_tool == OverlayTool::Step {
                                let num = ov.step_counter;
                                ov.step_counter += 1;
                                let obj = AnnotationObject::new(
                                    ov.active_color(),
                                    ov.tool_size.stroke,
                                    1.0,
                                    AnnotationKind::StepNumber {
                                        x: doc_pt.x,
                                        y: doc_pt.y,
                                        number: num,
                                        radius: ov.tool_size.step * 0.5,
                                    },
                                );
                                ov.annotations.push(obj);
                                return Task::none();
                            }

                            if ov.active_tool == OverlayTool::Text {
                                ov.inline_prompt = Some(InlinePrompt {
                                    value: String::new(),
                                    local_pos: local,
                                    doc_pos: doc_pt,
                                    is_watermark: false,
                                });
                                focus_inline = true;
                            } else if let Some(draft) = begin_draft_annotation(
                                ov.active_tool,
                                doc_pt,
                                ov.active_color(),
                                ov.tool_size.value(ov.active_tool),
                            ) {
                                ov.drag_mode = DragMode::DrawingAnnotation;
                                ov.draft_annotation = Some(draft);
                                return Task::none();
                            }
                        }
                    }

                    if !focus_inline {
                        ov.clear_selection();
                        ov.drag_mode = DragMode::CreatingSelection;
                        ov.drag_anchor = Some(logical);
                        ov.start_point = logical;
                        ov.selection = Some(LogicalRect::new(logical.x, logical.y, 0.0, 0.0));
                    }
                }
                if focus_inline {
                    return operation::focus(inline_input_id());
                }
                Task::none()
            }

            OverlayMessage::PointerMoved { local, logical } => {
                let mut probe_request: Option<(u64, PointF64)> = None;
                if let Some(ov) = self.active_overlay_mut() {
                    ov.cursor_local = Some(local);
                    ov.cursor_logical = Some(logical);

                    match ov.drag_mode {
                        DragMode::None => {
                            if ov.selection.is_none() {
                                ov.hovered_window = ov.hit_test_window(logical);
                                if ov.control_snap_enabled {
                                    let should_probe = ov
                                        .last_control_probe
                                        .map(|t| t.elapsed().as_millis() > 90)
                                        .unwrap_or(true);
                                    if should_probe {
                                        ov.last_control_probe = Some(Instant::now());
                                        probe_request = Some((ov.generation, logical));
                                    }
                                }
                            }
                        }
                        DragMode::CreatingSelection => {
                            if let Some(anchor) = ov.drag_anchor {
                                ov.selection = Some(LogicalRect::new(
                                    anchor.x.min(logical.x),
                                    anchor.y.min(logical.y),
                                    (logical.x - anchor.x).abs(),
                                    (logical.y - anchor.y).abs(),
                                ));
                            }
                        }
                        DragMode::AddingMultiRect => {
                            if let Some(anchor) = ov.drag_anchor {
                                ov.draft_extra_rect = Some(LogicalRect::new(
                                    anchor.x.min(logical.x),
                                    anchor.y.min(logical.y),
                                    (logical.x - anchor.x).abs(),
                                    (logical.y - anchor.y).abs(),
                                ));
                            }
                        }
                        DragMode::MovingSelection => {
                            if let (Some(anchor), Some(init)) =
                                (ov.drag_anchor, ov.drag_initial_selection)
                            {
                                let vb = ov.virtual_bounds;
                                let dx = logical.x - anchor.x;
                                let dy = logical.y - anchor.y;
                                let nx = (init.x + dx)
                                    .clamp(vb.x, (vb.x + vb.width - init.width).max(vb.x));
                                let ny = (init.y + dy)
                                    .clamp(vb.y, (vb.y + vb.height - init.height).max(vb.y));
                                ov.selection =
                                    Some(LogicalRect::new(nx, ny, init.width, init.height));
                            }
                        }
                        DragMode::ResizingSelection(handle) => {
                            if let (Some(anchor), Some(init)) =
                                (ov.drag_anchor, ov.drag_initial_selection)
                            {
                                let mut left = init.x;
                                let mut top = init.y;
                                let mut right = init.x + init.width;
                                let mut bottom = init.y + init.height;
                                let dx = logical.x - anchor.x;
                                let dy = logical.y - anchor.y;

                                match handle {
                                    HandleId::Nw => {
                                        left += dx;
                                        top += dy;
                                    }
                                    HandleId::N => top += dy,
                                    HandleId::Ne => {
                                        right += dx;
                                        top += dy;
                                    }
                                    HandleId::E => right += dx,
                                    HandleId::Se => {
                                        right += dx;
                                        bottom += dy;
                                    }
                                    HandleId::S => bottom += dy,
                                    HandleId::Sw => {
                                        left += dx;
                                        bottom += dy;
                                    }
                                    HandleId::W => left += dx,
                                }
                                ov.selection = Some(LogicalRect::new(
                                    left.min(right),
                                    top.min(bottom),
                                    (right - left).abs().max(4.0),
                                    (bottom - top).abs().max(4.0),
                                ));
                            }
                        }
                        DragMode::EditingAnnotation => ov.drag_edit(logical),
                        DragMode::DrawingAnnotation => {
                            if let Some(anchor) = ov.drag_anchor {
                                let start_doc = ov.logical_to_doc_pixel(anchor);
                                let curr_doc = ov.logical_to_doc_pixel(logical);
                                if let Some(ref mut draft) = ov.draft_annotation {
                                    update_draft_annotation(draft, start_doc, curr_doc);
                                }
                            }
                        }
                    }
                }

                if let Some((generation, pt)) = probe_request {
                    let app_state = Arc::clone(&self.state);
                    return Task::perform(
                        async move {
                            let (tx, rx) = iced::futures::channel::oneshot::channel();
                            std::thread::spawn(move || {
                                let rect = app_state.platform.hit_test_ui_control(pt.x, pt.y);
                                let _ = tx.send(rect);
                            });
                            rx.await.ok().flatten()
                        },
                        move |rect| Message::UiControlProbeFinished { generation, rect },
                    );
                }

                Task::none()
            }

            OverlayMessage::PointerReleased { logical } => {
                let mut auto_copy = false;
                if let Some(ov) = self.active_overlay_mut() {
                    match ov.drag_mode {
                        DragMode::CreatingSelection => {
                            if let Some(anchor) = ov.drag_anchor.take() {
                                let w = (logical.x - anchor.x).abs();
                                let h = (logical.y - anchor.y).abs();
                                if w < 4.0 && h < 4.0 {
                                    let snap = if ov.control_snap_enabled {
                                        ov.snapped_control_rect.or_else(|| {
                                            ov.hit_test_window(logical).map(|w| w.logical_bounds)
                                        })
                                    } else {
                                        ov.hit_test_window(logical).map(|w| w.logical_bounds)
                                    };
                                    if let Some(r) = snap {
                                        ov.selection = Some(r);
                                        ov.start_point = PointF64::new(r.x + 1.0, r.y + 1.0);
                                    } else {
                                        ov.selection = None;
                                    }
                                } else {
                                    ov.selection = Some(LogicalRect::new(
                                        anchor.x.min(logical.x),
                                        anchor.y.min(logical.y),
                                        w,
                                        h,
                                    ));
                                }
                            }
                            ov.drag_mode = DragMode::None;
                            if ov.capture_and_copy {
                                if let Some(sel) = ov.selection {
                                    if sel.width >= 4.0 && sel.height >= 4.0 {
                                        auto_copy = true;
                                    }
                                }
                            }
                        }
                        DragMode::AddingMultiRect => {
                            if let Some(extra) = ov.draft_extra_rect.take() {
                                if extra.width >= 4.0 && extra.height >= 4.0 {
                                    ov.extra_rects.push(extra);
                                }
                            }
                            ov.drag_mode = DragMode::None;
                            ov.drag_anchor = None;
                        }
                        DragMode::EditingAnnotation => {
                            ov.drag_edit(logical);
                            ov.drag_mode = DragMode::None;
                        }
                        DragMode::DrawingAnnotation => {
                            if let Some(finished) = ov.draft_annotation.take() {
                                ov.annotations.push(finished);
                            }
                            ov.drag_mode = DragMode::None;
                            ov.drag_anchor = None;
                        }
                        _ => {
                            ov.drag_mode = DragMode::None;
                            ov.drag_anchor = None;
                            ov.drag_initial_selection = None;
                        }
                    }
                }
                if auto_copy {
                    return self.dispatch_commit(CommitAction::Copy, None);
                }
                Task::none()
            }

            OverlayMessage::RightClicked => {
                if let Some(ov) = self.active_overlay_mut().filter(|ov| ov.picking) {
                    ov.picking = false;
                    return Task::none();
                }
                let has_selection = self
                    .active_overlay()
                    .map(|ov| {
                        ov.selection.is_some()
                            || !ov.polygon_points.is_empty()
                            || ov.inline_prompt.is_some()
                    })
                    .unwrap_or(false);
                if has_selection {
                    if let Some(ov) = self.active_overlay_mut() {
                        if ov.edit.is_some() || ov.inline_prompt.is_some() {
                            ov.finish_edit(false);
                            ov.inline_prompt = None;
                        } else {
                            ov.clear_selection();
                        }
                    }
                    Task::none()
                } else {
                    self.update(Message::CancelCapture)
                }
            }

            OverlayMessage::DoubleClicked { logical } => {
                if let Some(ov) = self.active_overlay_mut() {
                    if ov.active_tool == OverlayTool::Polygon && ov.polygon_points.len() >= 3 {
                        ov.polygon_closed = true;
                        ov.recompute_polygon_selection();
                        ov.active_tool = OverlayTool::Select;
                        return Task::none();
                    }
                    if ov.active_tool == OverlayTool::Select {
                        if let Some(sel) = ov.selection {
                            if sel.contains_point(logical) {
                                return self.dispatch_commit(CommitAction::Copy, None);
                            }
                        }
                    }
                }
                Task::none()
            }
        }
    }

    fn handle_pin_message(&mut self, win_id: window::Id, msg: PinMessage) -> Task<Message> {
        let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) else {
            return Task::none();
        };
        let pin_id = pv.pin.id.clone();
        let doc_id = match &pv.pin.content {
            PinContent::Image { document_id, .. } => Some(document_id.clone()),
            _ => None,
        };

        match msg {
            PinMessage::StartDrag => window::drag(win_id),
            PinMessage::CloseMenu => {
                pv.menu_open = false;
                Task::none()
            }
            PinMessage::RightClicked(pos) => {
                pv.groups = self
                    .state
                    .storage
                    .lock()
                    .list_pin_groups()
                    .unwrap_or_default();
                pv.menu_open = true;
                pv.menu_pos = pos;
                Task::none()
            }
            PinMessage::WheelScrolled { delta_y, ctrl } => {
                pv.menu_open = false;
                let step = if delta_y > 0.0 { 1.0 } else { -1.0 };
                if ctrl {
                    let next_op = (pv.pin.opacity + step * 0.08).clamp(0.15, 1.0);
                    if let Ok(updated) = ops::update_pin_geometry(
                        &self.state,
                        &pin_id,
                        None,
                        None,
                        None,
                        Some(next_op),
                    ) {
                        let applied = updated.opacity;
                        pv.pin = updated;
                        let pct = (applied * 100.0).round() as i32;
                        let lbl = tr(&pv.language, "透明度", "Opacity").to_string();
                        pv.show_hud(format!("{lbl} {pct}%"));
                        return self.apply_pin_opacity(win_id, applied);
                    }
                    Task::none()
                } else {
                    let factor = if step > 0.0 { 1.1 } else { 1.0 / 1.1 };
                    let next_zoom = (pv.pin.zoom * factor).clamp(0.2, 6.0);
                    if let Ok(updated) = ops::update_pin_geometry(
                        &self.state,
                        &pin_id,
                        None,
                        None,
                        Some(next_zoom),
                        None,
                    ) {
                        pv.pin = updated;
                        let new_size = pv.display_size();
                        pv.show_hud(format!("{}%", (pv.pin.zoom * 100.0).round() as i32));
                        return window::resize(win_id, new_size);
                    }
                    Task::none()
                }
            }
            PinMessage::ResetZoom => {
                pv.menu_open = false;
                if let Ok(updated) =
                    ops::update_pin_geometry(&self.state, &pin_id, None, None, Some(1.0), None)
                {
                    pv.pin = updated;
                    let new_size = pv.display_size();
                    pv.show_hud("100%");
                    return window::resize(win_id, new_size);
                }
                Task::none()
            }
            PinMessage::ToggleClickThrough => {
                pv.menu_open = false;
                let next = !pv.pin.click_through;
                if let Ok(updated) = ops::set_pin_click_through(&self.state, &pin_id, next) {
                    pv.pin = updated;
                    let msg = if next {
                        tr(&pv.language, "鼠标穿透已开启", "Click-Through ON").to_string()
                    } else {
                        tr(&pv.language, "鼠标穿透已关闭", "Click-Through OFF").to_string()
                    };
                    pv.show_hud(msg);
                    self.refresh_open_dashboard();
                    return self.apply_pin_passthrough(win_id, next);
                }
                Task::none()
            }
            PinMessage::MoveToGroup(gid) => {
                pv.menu_open = false;
                if let Ok(updated) = ops::move_pin_to_group(&self.state, &pin_id, &gid) {
                    pv.pin = updated;
                    let msg = tr(&pv.language, "已切换分组", "Moved Group").to_string();
                    pv.show_hud(msg);
                    self.refresh_open_dashboard();
                }
                Task::none()
            }
            PinMessage::CopyPin => {
                pv.menu_open = false;
                let _ = ops::copy_pin_to_clipboard(&self.state, &pin_id);
                let msg = tr(&pv.language, "已复制", "Copied").to_string();
                pv.show_hud(msg);
                Task::none()
            }
            PinMessage::CopyText(txt) => {
                let _ = self.state.platform.clipboard_write_text(&txt);
                let msg = tr(&pv.language, "已复制文字", "Copied text").to_string();
                pv.show_hud(msg);
                Task::none()
            }
            PinMessage::CopyFormulaFormat(fmt) => {
                if let PinContent::Formula { ref latex, .. } = pv.pin.content {
                    let conv = convert_formula(latex);
                    let payload = match fmt.as_str() {
                        "omml" => conv.word_omml,
                        "typst" => conv.typst,
                        _ => conv.latex,
                    };
                    let _ = self.state.platform.clipboard_write_text(&payload);
                    pv.show_hud(format!("Copied {fmt}"));
                }
                Task::none()
            }
            PinMessage::SaveAs => {
                pv.menu_open = false;
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_file_name(format!(
                                "pxpaste-pin-{}.png",
                                chrono::Utc::now().timestamp_millis()
                            ))
                            .add_filter("PNG Image", &["png"])
                            .add_filter("JPEG Image", &["jpg", "jpeg"])
                            .add_filter("WebP Image", &["webp"])
                            .save_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    move |p| Message::PinSavePathPicked(win_id, false, p),
                )
            }
            PinMessage::SavePdf => {
                pv.menu_open = false;
                Task::perform(
                    async move {
                        rfd::AsyncFileDialog::new()
                            .set_file_name(format!(
                                "pxpaste-pin-{}.pdf",
                                chrono::Utc::now().timestamp_millis()
                            ))
                            .add_filter("PDF Document", &["pdf"])
                            .save_file()
                            .await
                            .map(|h| h.path().to_path_buf())
                    },
                    move |p| Message::PinSavePathPicked(win_id, true, p),
                )
            }
            PinMessage::ToggleAnnotate => {
                pv.menu_open = false;
                pv.ocr_select_mode = false;
                pv.annotating = !pv.annotating;
                Task::none()
            }
            PinMessage::SelectTool(t) => {
                pv.active_tool = t;
                Task::none()
            }
            PinMessage::SelectColor(idx) => {
                pv.active_color_idx = idx;
                Task::none()
            }
            PinMessage::ToggleOcrSelect => {
                pv.menu_open = false;
                pv.annotating = false;
                pv.ocr_select_mode = !pv.ocr_select_mode;
                if pv.ocr_select_mode {
                    if let Some(did) = doc_id {
                        let msg = tr(&pv.language, "正在识别文字...", "Running OCR...").to_string();
                        pv.show_hud(msg);
                        let app_state = Arc::clone(&self.state);
                        return Task::perform(
                            async move {
                                let (tx, rx) = iced::futures::channel::oneshot::channel();
                                std::thread::spawn(move || {
                                    let r = ops::recognize_document_ocr(&app_state, &did, None);
                                    let _ = tx.send(r);
                                });
                                rx.await.unwrap_or_else(|_| Err("OCR cancelled".into()))
                            },
                            move |res| Message::PinOcrFinished(win_id, res),
                        );
                    }
                }
                Task::none()
            }
            PinMessage::ScanBarcodes => {
                pv.menu_open = false;
                if pv.barcode_scanning {
                    return Task::none();
                }
                let Some(did) = doc_id else {
                    return Task::none();
                };
                pv.barcode_scanning = true;
                pv.show_hud(tr(&pv.language, "正在扫描条码…", "Scanning barcodes…").to_string());
                let state = Arc::clone(&self.state);
                Task::perform(
                    scan_barcodes_in_background(move || {
                        ops::decode_document_barcodes(&state, &did)
                    }),
                    move |result| Message::PinBarcodesFinished(win_id, result),
                )
            }
            PinMessage::Undo => {
                if let Some(did) = doc_id {
                    let _ = ops::undo_document_annotation(&self.state, &did);
                    if let Ok(img) = ops::get_pin_composited_image(&self.state, &pin_id) {
                        pv.set_image(img);
                    }
                }
                Task::none()
            }
            PinMessage::Redo => {
                if let Some(did) = doc_id {
                    let _ = ops::redo_document_annotation(&self.state, &did);
                    if let Ok(img) = ops::get_pin_composited_image(&self.state, &pin_id) {
                        pv.set_image(img);
                    }
                }
                Task::none()
            }
            PinMessage::CanvasPressed(pt) => {
                if pv.ocr_select_mode {
                    pv.ocr_drag_start = Some(pt);
                    pv.selected_ocr_boxes.clear();
                    pv.selected_ocr_text.clear();
                    return Task::none();
                }
                if !pv.annotating {
                    return Task::none();
                }
                pv.drag_start_doc = Some(pt);
                if pv.active_tool == PinTool::Step {
                    if let Some(did) = doc_id {
                        let num = pv.step_counter;
                        pv.step_counter += 1;
                        let ann = AnnotationObject::new(
                            pv.active_color(),
                            3.0,
                            1.0,
                            AnnotationKind::StepNumber {
                                x: pt.x,
                                y: pt.y,
                                number: num,
                                radius: 15.0,
                            },
                        );
                        let _ = ops::add_document_annotation(&self.state, &did, ann);
                        if let Ok(img) = ops::get_pin_composited_image(&self.state, &pin_id) {
                            pv.set_image(img);
                        }
                    }
                    pv.drag_start_doc = None;
                    return Task::none();
                }
                if matches!(pv.active_tool, PinTool::Erase | PinTool::AutoMosaic) {
                    pv.drag_rect_doc = Some(LogicalRect::new(pt.x, pt.y, 0.0, 0.0));
                    return Task::none();
                }
                let kind = match pv.active_tool {
                    PinTool::Rect => AnnotationKind::Rect {
                        x: pt.x,
                        y: pt.y,
                        width: 0.0,
                        height: 0.0,
                        filled: false,
                    },
                    PinTool::Arrow => AnnotationKind::Arrow {
                        x1: pt.x,
                        y1: pt.y,
                        x2: pt.x,
                        y2: pt.y,
                        label: None,
                    },
                    PinTool::Highlighter => AnnotationKind::Freehand {
                        points: vec![pt],
                        highlighter: true,
                    },
                    PinTool::Mosaic => AnnotationKind::Mosaic {
                        x: pt.x,
                        y: pt.y,
                        width: 0.0,
                        height: 0.0,
                        block_size: 12,
                    },
                    PinTool::Blur => AnnotationKind::Blur {
                        x: pt.x,
                        y: pt.y,
                        width: 0.0,
                        height: 0.0,
                        radius: 8,
                    },
                    _ => return Task::none(),
                };
                let sw = if pv.active_tool == PinTool::Highlighter {
                    14.0
                } else {
                    3.0
                };
                pv.draft_ann = Some(AnnotationObject::new(pv.active_color(), sw, 1.0, kind));
                Task::none()
            }
            PinMessage::CanvasMoved(pt) => {
                if pv.ocr_select_mode {
                    if let (Some(start), Some(ref ocr)) = (pv.ocr_drag_start, &pv.ocr_data) {
                        let drag = LogicalRect::new(
                            start.x.min(pt.x),
                            start.y.min(pt.y),
                            (pt.x - start.x).abs(),
                            (pt.y - start.y).abs(),
                        );
                        let mut hit_lines = Vec::new();
                        let mut boxes = Vec::new();
                        for line in &ocr.lines {
                            let words: Vec<_> = line
                                .words
                                .iter()
                                .filter(|w| {
                                    w.bounds.x + w.bounds.width >= drag.x
                                        && w.bounds.x <= drag.x + drag.width
                                        && w.bounds.y + w.bounds.height >= drag.y
                                        && w.bounds.y <= drag.y + drag.height
                                })
                                .collect();
                            if !words.is_empty() {
                                hit_lines.push(
                                    words
                                        .iter()
                                        .map(|w| w.text.as_str())
                                        .collect::<Vec<_>>()
                                        .join(" "),
                                );
                                let x0 = words
                                    .iter()
                                    .map(|w| w.bounds.x)
                                    .fold(f64::INFINITY, f64::min);
                                let y0 = words
                                    .iter()
                                    .map(|w| w.bounds.y)
                                    .fold(f64::INFINITY, f64::min);
                                let x1 = words
                                    .iter()
                                    .map(|w| w.bounds.x + w.bounds.width)
                                    .fold(f64::NEG_INFINITY, f64::max);
                                let y1 = words
                                    .iter()
                                    .map(|w| w.bounds.y + w.bounds.height)
                                    .fold(f64::NEG_INFINITY, f64::max);
                                boxes.push(LogicalRect::new(x0, y0, x1 - x0, y1 - y0));
                            }
                        }
                        pv.selected_ocr_text = hit_lines.join("\n");
                        pv.selected_ocr_boxes = boxes;
                    }
                    return Task::none();
                }
                if let Some(start) = pv.drag_start_doc {
                    if pv.drag_rect_doc.is_some() {
                        pv.drag_rect_doc = Some(LogicalRect::new(
                            start.x.min(pt.x),
                            start.y.min(pt.y),
                            (pt.x - start.x).abs(),
                            (pt.y - start.y).abs(),
                        ));
                    } else if let Some(ref mut ann) = pv.draft_ann {
                        update_draft_annotation(ann, start, pt);
                    }
                }
                Task::none()
            }
            PinMessage::CanvasReleased => {
                if pv.ocr_select_mode {
                    pv.ocr_drag_start = None;
                    return Task::none();
                }
                pv.drag_start_doc = None;
                if let Some(rect) = pv.drag_rect_doc.take() {
                    if rect.width >= 6.0 && rect.height >= 6.0 {
                        if let Some(did) = doc_id {
                            if pv.active_tool == PinTool::Erase {
                                let _ = ops::smart_erase_document(
                                    &self.state,
                                    &did,
                                    rect.x.max(0.0).round() as u32,
                                    rect.y.max(0.0).round() as u32,
                                    rect.width.round().max(1.0) as u32,
                                    rect.height.round().max(1.0) as u32,
                                );
                                let msg =
                                    tr(&pv.language, "已智能消除", "Smart Erased").to_string();
                                pv.show_hud(msg);
                            } else if pv.active_tool == PinTool::AutoMosaic {
                                let _ = ops::auto_mosaic_match_document(
                                    &self.state,
                                    &did,
                                    rect,
                                    0.86,
                                    12,
                                );
                                let msg =
                                    tr(&pv.language, "已同步遮挡同类区域", "Auto-Mosaic Synced")
                                        .to_string();
                                pv.show_hud(msg);
                            }
                            if let Ok(img) = ops::get_pin_composited_image(&self.state, &pin_id) {
                                pv.set_image(img);
                            }
                        }
                    }
                    return Task::none();
                }
                if let Some(finished) = pv.draft_ann.take() {
                    if let Some(did) = doc_id {
                        let _ = ops::add_document_annotation(&self.state, &did, finished);
                        if let Ok(img) = ops::get_pin_composited_image(&self.state, &pin_id) {
                            pv.set_image(img);
                        }
                    }
                }
                Task::none()
            }
            PinMessage::DoubleClicked | PinMessage::ClosePin => {
                self.clear_hovered_pin_if(win_id);
                let _ = ops::close_pin_record(&self.state, &pin_id);
                self.pin_windows.remove(&pin_id);
                self.windows.remove(&win_id);
                self.refresh_open_dashboard();
                self.prune_unused_memory();
                window::close(win_id)
            }
        }
    }

    fn save_dashboard_settings(&mut self, cfg: AppSettings) -> Result<AppSettings, String> {
        validate_shortcut_edit(&cfg.shortcuts).map_err(|e| e.message(&cfg.language))?;
        let Some(hk) = &mut self.hotkeys else {
            if cfg.shortcuts != self.state.settings.read().shortcuts {
                return Err(tr(
                    &cfg.language,
                    "系统全局快捷键不可用",
                    "Global shortcuts unavailable",
                )
                .into());
            }
            return ops::save_settings(&self.state, cfg);
        };
        hk.set_context_escape_active(false);
        let result = hk.commit_bindings(&cfg.shortcuts, &cfg.language, || {
            ops::save_settings(&self.state, cfg.clone())
        });
        self.sync_context_escape();
        result
    }

    fn handle_dashboard_message(
        &mut self,
        win_id: window::Id,
        msg: DashboardMessage,
    ) -> Task<Message> {
        if self.dashboard_window_id != Some(win_id) {
            return Task::none();
        }
        let set_toast = |this: &mut Self, text: String| {
            if let Some(WindowKind::Dashboard(d)) = this.windows.get_mut(&win_id) {
                d.toast = Some(text);
            }
        };

        if !matches!(msg, DashboardMessage::RecordShortcut(_)) {
            self.stop_key_recording();
        }
        match msg {
            DashboardMessage::RecordShortcut(action) => {
                if self.recording_key == Some(action) {
                    self.stop_key_recording();
                } else {
                    if self.recording_key.is_none() {
                        if let Some(hk) = &mut self.hotkeys {
                            hk.suspend();
                        }
                    }
                    self.recording_key = Some(action);
                    if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                        d.toast = None;
                    }
                    return operation::focus(iced::widget::Id::new("shortcut-recorder"));
                }
                Task::none()
            }
            DashboardMessage::AutoCheckChanged(enabled) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.auto_update_check = enabled;
                }
                Task::none()
            }
            DashboardMessage::CheckUpdate => self.update(Message::CheckUpdate),
            DashboardMessage::InstallUpdate => {
                let updates::Status::Available(release) = &self.update_status else {
                    return Task::none();
                };
                if self.busy_for_update() {
                    let msg = self.update_busy_text();
                    set_toast(self, msg);
                    return Task::none();
                }
                let release = release.clone();
                self.update_status = updates::Status::Downloading;
                Task::perform(
                    background_update(move || updates::download(release)),
                    Message::PackageReady,
                )
            }
            DashboardMessage::SelectTab(tab) => {
                let mut load_thumbs = false;
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    if d.active_tab != tab {
                        d.history_thumbs.clear();
                    }
                    d.active_tab = tab;
                    d.deleting_group = None;
                    d.pin_preview = None;
                    d.pin_thumbs.clear();
                    d.toast = None;
                    if d.showing_recently_deleted {
                        d.showing_recently_deleted = false;
                        d.recently_deleted.clear();
                        d.history_thumbs.clear();
                    }
                    if matches!(tab, DashboardTab::History | DashboardTab::Studio) {
                        load_thumbs = d.history_thumbs.is_empty();
                    } else {
                        d.history_thumbs.clear();
                    }
                    if tab != DashboardTab::Studio {
                        d.preview_handle = None;
                    }
                }
                self.refresh_pin_thumbs(win_id);
                if load_thumbs {
                    self.refresh_history_thumbs(win_id);
                }
                self.prune_unused_memory();
                Task::none()
            }
            DashboardMessage::ShowRecentlyDeleted(show) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.showing_recently_deleted = show;
                    d.recently_deleted_page = 0;
                    d.recently_deleted.clear();
                    d.toast = None;
                }
                if show {
                    self.refresh_recently_deleted(win_id);
                } else {
                    self.refresh_history_thumbs(win_id);
                }
                scroll_history_to(0.0)
            }
            DashboardMessage::SelectRecentlyDeletedPage(page) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.select_recently_deleted_page(page);
                }
                self.refresh_history_thumbs(win_id);
                scroll_history_to(0.0)
            }
            DashboardMessage::RestoreDeletedHistoryEntry(id) => {
                let result = self.state.storage.lock().restore_deleted_history_entry(&id);
                let lang = self.state.settings.read().language.clone();
                let notice = match result {
                    Ok(0) => {
                        self.refresh_open_dashboard();
                        tr(
                            &lang,
                            "该截图已不在最近删除中。",
                            "Capture is no longer in Recently Deleted.",
                        )
                        .into()
                    }
                    Ok(_) => {
                        self.refresh_open_dashboard();
                        tr(&lang, "截图已恢复到历史。", "Capture restored to history.").into()
                    }
                    Err(error) => format!(
                        "{} · {error}",
                        tr(&lang, "无法恢复截图", "Could not restore capture"),
                    ),
                };
                set_toast(self, notice);
                Task::none()
            }
            DashboardMessage::SelectHistoryPage(page) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.select_history_page(page);
                }
                self.refresh_history_thumbs(win_id);
                scroll_history_to(0.0)
            }
            DashboardMessage::HistoryDateChanged(date) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.set_history_date(date);
                    d.toast = None;
                }
                self.refresh_history_thumbs(win_id);
                scroll_history_to(0.0)
            }
            DashboardMessage::HistoryKindChanged(kind) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.set_history_kind(kind);
                    d.toast = None;
                }
                self.refresh_history_thumbs(win_id);
                scroll_history_to(0.0)
            }
            DashboardMessage::SelectHistoryEntry(id) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.select_history_entry(&id);
                }
                Task::none()
            }
            DashboardMessage::Refresh => {
                self.refresh_open_dashboard();
                Task::none()
            }
            DashboardMessage::OpenDeveloperProfile => {
                if let Err(error) = self.state.platform.open_url(DEVELOPER_PROFILE_URL) {
                    let lang = self.state.settings.read().language.clone();
                    set_toast(
                        self,
                        format!(
                            "{} · {error}",
                            tr(
                                &lang,
                                "无法打开开发者主页",
                                "Could not open the developer profile"
                            )
                        ),
                    );
                }
                Task::none()
            }
            DashboardMessage::QuickToggleLanguage => self.update(Message::ToggleLanguage),
            DashboardMessage::SetLanguage(lang) => {
                let mut cfg = self.state.settings.read().clone();
                cfg.language = normalize_language(&lang);
                if let Ok(saved) = ops::save_settings(&self.state, cfg) {
                    self.sync_tray_and_language(&saved);
                }
                Task::none()
            }
            DashboardMessage::CaptureRegion => self.update(Message::StartCapture {
                capture_and_copy: false,
                delay_seconds: 0,
            }),
            DashboardMessage::ShowFirstUseGuide => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    if !d.show_first_use_guide {
                        d.first_use_capture_copied = false;
                    }
                    d.show_first_use_guide = true;
                    d.active_tab = DashboardTab::Overview;
                }
                Task::none()
            }
            DashboardMessage::DismissFirstUseGuide => {
                match self.first_use_guide.dismiss() {
                    Ok(()) => {
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                            d.show_first_use_guide = false;
                            d.first_use_capture_copied = false;
                        }
                    }
                    Err(error) => {
                        let lang = self.state.settings.read().language.clone();
                        set_toast(
                            self,
                            format!(
                                "{}: {error}",
                                tr(&lang, "未能保存引导状态", "Could not save guide status")
                            ),
                        );
                    }
                }
                Task::none()
            }
            DashboardMessage::CaptureAndCopy => self.update(Message::StartCapture {
                capture_and_copy: true,
                delay_seconds: 0,
            }),
            DashboardMessage::PinClipboard => self.update(Message::PinFromClipboard),
            DashboardMessage::RestoreLastClosed => self.update(Message::RestoreLastClosedPin),
            DashboardMessage::ToggleGroupPins => self.update(Message::ToggleGroupVisibility),
            DashboardMessage::RequestScreenPermission => {
                let _ = self.state.platform.request_screen_recording_permission();
                self.refresh_open_dashboard();
                Task::none()
            }
            DashboardMessage::PreviewPin(id) => {
                let preview = id
                    .as_deref()
                    .and_then(|id| self.document_preview_handle(id, 1920, 1080));
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.pin_preview = preview.or_else(|| d.pin_thumbs.get(id.as_ref()?).cloned());
                }
                Task::none()
            }
            DashboardMessage::SelectGroup(gid) => {
                let error = ops::set_active_group(&self.state, &gid)
                    .err()
                    .map(|_| GroupNotice::Failed);
                self.refresh_groups(win_id, error);
                Task::none()
            }
            DashboardMessage::NewGroupNameChanged(val) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.new_group_name = val;
                }
                Task::none()
            }
            DashboardMessage::CreateGroup => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                if d.new_group_name.trim().is_empty() {
                    d.group_notice = Some((Instant::now(), GroupNotice::Empty));
                    return Task::none();
                }
                let result = ops::create_pin_group(&self.state, &d.new_group_name)
                    .and_then(|g| ops::set_active_group(&self.state, &g.id).map(|_| g));
                let notice = match result {
                    Ok(g) => {
                        d.new_group_name.clear();
                        GroupNotice::Created(g.name)
                    }
                    Err(_) => GroupNotice::Failed,
                };
                self.refresh_groups(win_id, Some(notice));
                Task::none()
            }
            DashboardMessage::ConfirmDeleteGroup(gid) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.deleting_group = gid;
                    d.group_notice = None;
                }
                Task::none()
            }
            DashboardMessage::DeleteGroup(gid) => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                if d.deleting_group.take().as_ref() != Some(&gid)
                    || d.settings.active_group_id != gid
                {
                    return Task::none();
                }
                let moved: Vec<_> = d
                    .pins
                    .iter()
                    .filter(|p| p.group_id == gid && p.closed_at.is_none() && !p.hidden)
                    .map(|p| p.id.clone())
                    .collect();
                if ops::delete_pin_group(&self.state, &gid).is_err() {
                    d.group_notice = Some((Instant::now(), GroupNotice::Failed));
                    return Task::none();
                }
                let hidden = d
                    .groups
                    .iter()
                    .any(|g| g.id == pxpaste_core::pin::DEFAULT_GROUP_ID && g.hidden);
                self.refresh_groups(win_id, Some(GroupNotice::Deleted));
                let mut tasks = Vec::new();
                for pid in moved {
                    if hidden {
                        if let Some(id) = self.pin_windows.remove(&pid) {
                            self.clear_hovered_pin_if(id);
                            self.windows.remove(&id);
                            tasks.push(window::close(id));
                        }
                    } else if !self.pin_windows.contains_key(&pid) {
                        let pin = self.state.storage.lock().get_pin(&pid);
                        if let Ok(pin) = pin {
                            tasks.push(self.open_pin_window(pin));
                        }
                    }
                }
                Task::batch(tasks)
            }
            DashboardMessage::TogglePinClickThrough(pid, enabled) => {
                let _ = ops::set_pin_click_through(&self.state, &pid, enabled);
                self.refresh_open_dashboard();
                if let Some(&pwin) = self.pin_windows.get(&pid) {
                    if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&pwin) {
                        pv.pin.click_through = enabled;
                    }
                    return self.apply_pin_passthrough(pwin, enabled);
                }
                Task::none()
            }
            DashboardMessage::CopyPin(pid) => {
                let _ = ops::copy_pin_to_clipboard(&self.state, &pid);
                set_toast(self, "Copied pin".into());
                Task::none()
            }
            DashboardMessage::ClosePin(pid) => {
                let _ = ops::close_pin_record(&self.state, &pid);
                let task = if let Some(pwin) = self.pin_windows.remove(&pid) {
                    self.clear_hovered_pin_if(pwin);
                    self.windows.remove(&pwin);
                    window::close(pwin)
                } else {
                    Task::none()
                };
                self.refresh_open_dashboard();
                self.prune_unused_memory();
                task
            }
            DashboardMessage::RestorePin(pid) => {
                if let Ok(pin) = ops::restore_specific_pin(&self.state, &pid) {
                    let t = self.open_pin_window(pin);
                    self.refresh_open_dashboard();
                    return t;
                }
                Task::none()
            }
            DashboardMessage::DeletePin(pid) => {
                let _ = self.state.storage.lock().delete_pin(&pid);
                if let Some(pwin) = self.pin_windows.remove(&pid) {
                    self.clear_hovered_pin_if(pwin);
                    self.windows.remove(&pwin);
                    self.refresh_open_dashboard();
                    self.prune_unused_memory();
                    return window::close(pwin);
                }
                self.refresh_open_dashboard();
                Task::none()
            }
            DashboardMessage::PinFromDoc(did) => {
                if let Ok(pin) = ops::pin_from_document(&self.state, &did) {
                    let t = self.open_pin_window(pin);
                    self.refresh_open_dashboard();
                    return t;
                }
                Task::none()
            }
            DashboardMessage::CopyDoc(did) => {
                let lang = self.state.settings.read().language.clone();
                let notice = match ops::copy_document_to_clipboard(&self.state, &did) {
                    Ok(()) => tr(&lang, "已复制截图", "Capture copied").to_string(),
                    Err(error) => format!(
                        "{} · {error}",
                        tr(&lang, "复制截图失败", "Could not copy capture")
                    ),
                };
                set_toast(self, notice);
                Task::none()
            }
            DashboardMessage::SaveDoc(did) => Task::perform(
                async move {
                    rfd::AsyncFileDialog::new()
                        .set_file_name(format!(
                            "pxpaste-{}.png",
                            chrono::Utc::now().timestamp_millis()
                        ))
                        .add_filter("PNG Image", &["png"])
                        .add_filter("JPEG Image", &["jpg", "jpeg"])
                        .add_filter("WebP Image", &["webp"])
                        .save_file()
                        .await
                        .map(|h| h.path().to_path_buf())
                },
                move |p| Message::DashboardSavePathPicked(did.clone(), p),
            ),
            DashboardMessage::DeleteHistory(hid) => {
                let result = self.state.storage.lock().delete_history_entry(&hid);
                let lang = self.state.settings.read().language.clone();
                match result {
                    Ok(0) => {}
                    Ok(_) => {
                        self.refresh_open_dashboard();
                        set_toast(
                            self,
                            tr(&lang, "已移除，可撤销。", "Removed. You can undo this.").into(),
                        );
                    }
                    Err(error) => set_toast(self, error.to_string()),
                }
                Task::none()
            }

            // Studio handlers
            DashboardMessage::StudioPage(page) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.studio_page = page.min(d.studio_pages() - 1);
                }
                self.refresh_history_thumbs(win_id);
                Task::none()
            }
            DashboardMessage::SelectStudioDoc(did) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.select_studio_doc(did);
                }
                Task::none()
            }
            DashboardMessage::OcrTextAction(action) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    if matches!(&action, iced::widget::text_editor::Action::Edit(_)) {
                        d.ocr_rev += 1;
                        d.ocr_status.clear();
                    }
                    d.ocr_text.perform(action);
                }
                Task::none()
            }
            DashboardMessage::SelectTtsVoice(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.selected_voice = v;
                }
                Task::none()
            }
            DashboardMessage::RunOcr => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                if d.ocr_running || d.selected_doc_id.is_empty() {
                    return Task::none();
                }
                d.ocr_running = true;
                d.ocr_status.clear();
                let rev = d.ocr_rev;
                let doc_id = d.selected_doc_id.clone();
                let state = Arc::clone(&self.state);
                Task::perform(
                    studio_background(move || ops::recognize_document_ocr(&state, &doc_id, None)),
                    move |result| Message::DashboardOcrFinished(win_id, rev, result),
                )
            }
            DashboardMessage::SpeakOcrText => {
                let (txt, voice) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => (d.ocr_text.text(), d.selected_voice.clone()),
                    _ => return Task::none(),
                };
                if txt.trim().is_empty() {
                    return Task::none();
                }
                let v_opt = (!voice.is_empty()).then_some(voice);
                match self.state.platform.speak_text(&txt, v_opt.as_deref()) {
                    Ok(()) => set_toast(self, "Speaking...".into()),
                    Err(e) => set_toast(self, e.to_string()),
                }
                Task::none()
            }
            DashboardMessage::StopSpeaking => {
                let _ = self.state.platform.stop_speaking();
                set_toast(self, "Speech stopped".into());
                Task::none()
            }
            DashboardMessage::ExportTtsWav => {
                let (txt, voice) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => (d.ocr_text.text(), d.selected_voice.clone()),
                    _ => return Task::none(),
                };
                if txt.trim().is_empty() {
                    return Task::none();
                }
                let app_state = Arc::clone(&self.state);
                Task::perform(
                    async move {
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_file_name(format!(
                                "pxpaste-tts-{}.wav",
                                chrono::Utc::now().timestamp_millis()
                            ))
                            .add_filter("WAV Audio", &["wav"])
                            .save_file()
                            .await
                        else {
                            return String::new();
                        };
                        let v_opt = (!voice.is_empty()).then_some(voice);
                        match app_state
                            .platform
                            .export_tts_wav(&txt, v_opt.as_deref(), file.path())
                        {
                            Ok(bytes) => format!("Saved WAV ({:.1} KB)", bytes as f64 / 1024.0),
                            Err(e) => e.to_string(),
                        }
                    },
                    Message::DashboardStudioResult,
                )
            }
            DashboardMessage::ScanBarcodes | DashboardMessage::ScanBarcodeFile => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                if d.barcode_scanning {
                    return Task::none();
                }
                let doc_id = (matches!(msg, DashboardMessage::ScanBarcodes)
                    && !d.selected_doc_id.is_empty())
                .then(|| d.selected_doc_id.clone());
                d.barcode_scanning = true;
                let source_doc = doc_id.clone();
                let state = Arc::clone(&self.state);
                let language = d.settings.language.clone();
                Task::perform(
                    async move {
                        if let Some(id) = source_doc {
                            return Some(
                                scan_barcodes_in_background(move || {
                                    ops::decode_document_barcodes(&state, &id)
                                })
                                .await,
                            );
                        }
                        let file = rfd::AsyncFileDialog::new()
                            .set_title(tr(&language, "选择要扫描的图片", "Choose an image to scan"))
                            .add_filter(
                                tr(&language, "图片", "Images"),
                                &["png", "jpg", "jpeg", "webp", "tif", "tiff", "bmp"],
                            )
                            .pick_file()
                            .await?;
                        let path = file.path().to_owned();
                        Some(scan_barcodes_in_background(move || decode_barcode_file(&path)).await)
                    },
                    move |result| Message::DashboardBarcodesFinished {
                        win_id,
                        doc_id: doc_id.clone(),
                        result,
                    },
                )
            }
            DashboardMessage::CopyText(txt) => {
                let lang = self.state.settings.read().language.clone();
                let message = match self.state.platform.clipboard_write_text(&txt) {
                    Ok(()) => tr(&lang, "文字已复制", "Text copied").to_string(),
                    Err(error) => format!("{} · {error}", tr(&lang, "复制失败", "Copy failed")),
                };
                set_toast(self, message);
                Task::none()
            }
            DashboardMessage::SelectAiKind(kind) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    if d.ai_kind != kind {
                        d.invalidate_ai_result();
                        d.ai_kind = kind;
                    }
                }
                Task::none()
            }
            DashboardMessage::AiTargetLangChanged(val) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    if d.ai_target_lang != val {
                        d.invalidate_ai_result();
                        d.ai_target_lang = val;
                    }
                }
                Task::none()
            }
            DashboardMessage::RunAiTask => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                if d.ai_running || d.selected_doc_id.is_empty() {
                    return Task::none();
                }
                let provider = self.state.settings.read().ai_provider.clone();
                if provider != d.settings.ai_provider {
                    d.ai_status = tr(
                        &d.settings.language,
                        "请先保存 AI 服务设置。",
                        "Save AI provider settings first.",
                    )
                    .into();
                    return Task::none();
                }
                let kind = d.ai_kind;
                let target = d.ai_target_lang.clone();
                let doc_id = d.selected_doc_id.clone();
                d.invalidate_ai_result();
                d.ai_running = true;
                let rev = d.ai_rev;
                let state = Arc::clone(&self.state);
                Task::perform(
                    studio_background(move || {
                        ops::run_ai_task(&state, kind, &doc_id, &target, &provider)
                    }),
                    move |result| Message::DashboardAiFinished(win_id, rev, result),
                )
            }
            DashboardMessage::FormulaInputChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.ai_rev += 1;
                    d.ai_status.clear();
                    d.formula_conv = None;
                    d.formula_input = v;
                }
                Task::none()
            }
            DashboardMessage::ConvertFormula => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    if !d.formula_input.trim().is_empty() {
                        d.formula_conv = Some(convert_formula(&d.formula_input));
                    }
                }
                Task::none()
            }
            DashboardMessage::PinFormula => {
                let latex = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => d.formula_input.clone(),
                    _ => return Task::none(),
                };
                if let Ok(pin) = ops::pin_formula(&self.state, latex) {
                    let t = self.open_pin_window(pin);
                    self.refresh_open_dashboard();
                    return t;
                }
                Task::none()
            }
            DashboardMessage::PinTranslationBackfill => {
                let (did, tr_doc) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => {
                        (d.selected_doc_id.clone(), d.translation_doc.clone())
                    }
                    _ => return Task::none(),
                };
                if let Some(tr_doc) = tr_doc {
                    if let Ok(pin) = ops::pin_translation_backfill(&self.state, &did, tr_doc) {
                        let t = self.open_pin_window(pin);
                        self.refresh_open_dashboard();
                        return t;
                    }
                }
                Task::none()
            }
            DashboardMessage::ExportTable(fmt) => {
                let tbl = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => d.table_doc.clone(),
                    _ => return Task::none(),
                };
                let Some(tbl) = tbl else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let ext = if fmt == "xlsx" { "xlsx" } else { "csv" };
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_file_name(format!("pxpaste-table.{ext}"))
                            .add_filter(ext.to_uppercase(), &[ext])
                            .save_file()
                            .await
                        else {
                            return String::new();
                        };
                        let res = if ext == "xlsx" {
                            tbl.export_xlsx(file.path()).map_err(|e| e.to_string())
                        } else {
                            let csv = tbl.to_csv();
                            std::fs::write(file.path(), csv.as_bytes())
                                .map(|_| csv.len())
                                .map_err(|e| e.to_string())
                        };
                        match res {
                            Ok(n) => format!("Exported {ext} ({n} bytes)"),
                            Err(e) => e,
                        }
                    },
                    Message::DashboardStudioResult,
                )
            }
            DashboardMessage::ExportStructuredDoc(fmt) => {
                let doc = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => d.structured_doc.clone(),
                    _ => return Task::none(),
                };
                let Some(doc) = doc else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let ext = match fmt.as_str() {
                            "docx" => "docx",
                            "latex" => "tex",
                            _ => "md",
                        };
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_file_name(format!("pxpaste-doc.{ext}"))
                            .add_filter(ext.to_uppercase(), &[ext])
                            .save_file()
                            .await
                        else {
                            return String::new();
                        };
                        let res = match ext {
                            "docx" => doc.export_docx(file.path()).map_err(|e| e.to_string()),
                            "tex" => {
                                let s = doc.to_latex();
                                std::fs::write(file.path(), s.as_bytes())
                                    .map(|_| s.len())
                                    .map_err(|e| e.to_string())
                            }
                            _ => {
                                let s = doc.to_markdown();
                                std::fs::write(file.path(), s.as_bytes())
                                    .map(|_| s.len())
                                    .map_err(|e| e.to_string())
                            }
                        };
                        match res {
                            Ok(n) => format!("Exported {ext} ({n} bytes)"),
                            Err(e) => e,
                        }
                    },
                    Message::DashboardStudioResult,
                )
            }
            DashboardMessage::SelectPreviewFormat(fmt) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.preview_format = fmt;
                }
                Task::none()
            }
            DashboardMessage::PreviewQualityChanged(q) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.preview_quality = q;
                }
                Task::none()
            }
            DashboardMessage::PreviewScaleChanged(s) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.preview_scale = s;
                }
                Task::none()
            }
            DashboardMessage::RunEncodingPreview => {
                let (did, rev, fmt, q, sc) = match self.windows.get_mut(&win_id) {
                    Some(WindowKind::Dashboard(d)) => {
                        d.preview_rev += 1;
                        (
                            d.selected_doc_id.clone(),
                            d.preview_rev,
                            d.preview_format,
                            d.preview_quality,
                            d.preview_scale,
                        )
                    }
                    _ => return Task::none(),
                };
                match ops::preview_document_encoding(&self.state, &did, rev, fmt, q, sc) {
                    Ok((bytes, img)) => {
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                            d.preview_bytes = Some(bytes);
                            d.preview_handle = Some(iced_image::Handle::from_rgba(
                                img.width, img.height, img.pixels,
                            ));
                        }
                    }
                    Err(e) => set_toast(self, e),
                }
                Task::none()
            }
            DashboardMessage::SaveEncodingPreview => {
                let fmt = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => d.preview_format,
                    _ => return Task::none(),
                };
                let app_state = Arc::clone(&self.state);
                Task::perform(
                    async move {
                        let ext = match fmt {
                            ExportFormat::Jpeg => "jpg",
                            ExportFormat::Webp => "webp",
                            ExportFormat::Tiff => "tiff",
                            ExportFormat::Png => "png",
                        };
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_file_name(format!("pxpaste-preview.{ext}"))
                            .add_filter(ext.to_uppercase(), &[ext])
                            .save_file()
                            .await
                        else {
                            return String::new();
                        };
                        match ops::save_cached_encoding_preview(&app_state, file.path()) {
                            Ok(b) => format!("Saved exact {:.1} KB", b as f64 / 1024.0),
                            Err(e) => e,
                        }
                    },
                    Message::DashboardStudioResult,
                )
            }
            DashboardMessage::SelectPdfPreset(p) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.pdf_preset = p;
                }
                Task::none()
            }
            DashboardMessage::CalcPdfPages => {
                let (did, preset) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => (d.selected_doc_id.clone(), d.pdf_preset),
                    _ => return Task::none(),
                };
                if let Ok(plan) = ops::preview_pdf_pagination(&self.state, &did, preset, 24.0) {
                    if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                        d.pdf_page_count = Some(plan.page_count);
                    }
                }
                Task::none()
            }
            DashboardMessage::ExportPdf => {
                let (did, preset) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => (d.selected_doc_id.clone(), d.pdf_preset),
                    _ => return Task::none(),
                };
                let app_state = Arc::clone(&self.state);
                Task::perform(
                    async move {
                        let Some(file) = rfd::AsyncFileDialog::new()
                            .set_file_name(format!(
                                "pxpaste-{}.pdf",
                                chrono::Utc::now().timestamp_millis()
                            ))
                            .add_filter("PDF Document", &["pdf"])
                            .save_file()
                            .await
                        else {
                            return String::new();
                        };
                        match ops::export_document_pdf(&app_state, &did, file.path(), preset, 24.0)
                        {
                            Ok(sum) => format!(
                                "Exported {} page(s) ({:.1} KB)",
                                sum.page_count,
                                sum.bytes_written as f64 / 1024.0
                            ),
                            Err(e) => e,
                        }
                    },
                    Message::DashboardStudioResult,
                )
            }

            // Tools & Sync handlers
            DashboardMessage::DelayedCapture(secs) => self.update(Message::StartCapture {
                capture_and_copy: false,
                delay_seconds: secs,
            }),
            DashboardMessage::ToggleFloatingDock => self.update(Message::ToggleDock),
            DashboardMessage::RecordWindow(id, bounds) => {
                self.begin_recording(ops::RecordingSource::Window(id), bounds)
            }
            DashboardMessage::StopRecording => self.update(Message::StopRecordingNow),
            DashboardMessage::PinLiveWindow(wid, title) => {
                match ops::pin_live_window(&self.state, wid, title) {
                    Ok((pin, frame)) => {
                        let t = self.open_pin_with_frame(pin, Some(frame));
                        self.refresh_open_dashboard();
                        t
                    }
                    Err(e) => {
                        set_toast(self, e);
                        Task::none()
                    }
                }
            }
            DashboardMessage::RecordRegion(rid) => {
                let bounds = self.windows.get(&win_id).and_then(|wk| match wk {
                    WindowKind::Dashboard(d) => d
                        .region_history
                        .iter()
                        .find(|r| r.id == rid)
                        .map(|r| r.bounds),
                    _ => None,
                });
                if let Some(b) = bounds {
                    return self.update(Message::StartRecordingRegion(b));
                }
                Task::none()
            }
            DashboardMessage::ConfirmRecordingDelete(sid) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.deleting_recording = sid;
                }
                Task::none()
            }
            DashboardMessage::DeleteRecording(sid) => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                if d.deleting_recording.take().as_ref() != Some(&sid) {
                    return Task::none();
                }
                let lang = &d.settings.language;
                if self.exporting_session.as_ref() == Some(&sid) {
                    d.toast = Some(
                        tr(
                            lang,
                            "正在导出，请稍后再删除",
                            "Export in progress. Try deleting later.",
                        )
                        .into(),
                    );
                    return Task::none();
                }
                match ops::delete_recording(&self.state, &sid) {
                    Ok(()) => {
                        d.recoverable_recs.retain(|m| m.session_id != sid);
                        d.toast = Some(tr(lang, "录屏已删除", "Recording deleted").into());
                    }
                    Err(e) if e == "Recording in use" => {
                        d.toast = Some(
                            tr(
                                lang,
                                "请先停止录屏或关闭对应的剪辑窗口",
                                "Stop recording or close the trim window first",
                            )
                            .into(),
                        )
                    }
                    Err(e) => d.toast = Some(e),
                }
                Task::none()
            }
            DashboardMessage::LoadRecoverableRecording(sid) => {
                match ops::load_recoverable_recording(&self.state, &sid) {
                    Ok(sum) => self.update(Message::OpenRecorderWith(sum)),
                    Err(e) => {
                        set_toast(self, e);
                        Task::none()
                    }
                }
            }
            DashboardMessage::RunScriptAction(aid) => {
                let (did, txt) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => (
                        (!d.selected_doc_id.is_empty()).then(|| d.selected_doc_id.clone()),
                        (!d.ocr_text.is_empty()).then(|| d.ocr_text.text()),
                    ),
                    _ => return Task::none(),
                };
                match ops::run_script_action(&self.state, &aid, did.as_deref(), txt.as_deref()) {
                    Ok(out) => set_toast(self, format!("Script OK: {out}")),
                    Err(e) => set_toast(self, format!("Script error: {e}")),
                }
                Task::none()
            }
            DashboardMessage::SyncAccountChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.sync_account = v;
                }
                Task::none()
            }
            DashboardMessage::ExportSyncEnvelope => {
                let acct = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => d.sync_account.clone(),
                    _ => return Task::none(),
                };
                let cfg = self.state.settings.read().clone();
                let env = extract_sync_envelope(acct, self.state.platform.platform_name(), &cfg, 1);
                let json = serde_json::to_string_pretty(&env).unwrap_or_default();
                let _ = self.state.platform.clipboard_write_text(&json);
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.sync_local_json = json;
                }
                set_toast(self, "Exported sync JSON (also copied to clipboard)".into());
                Task::none()
            }
            DashboardMessage::SyncRemoteChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.sync_remote_json = v;
                }
                Task::none()
            }
            DashboardMessage::MergeSyncRemote => {
                let (acct, raw) = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => {
                        (d.sync_account.clone(), d.sync_remote_json.clone())
                    }
                    _ => return Task::none(),
                };
                match serde_json::from_str::<CloudSyncEnvelope>(&raw) {
                    Ok(remote) => {
                        let cfg = self.state.settings.read().clone();
                        let local = extract_sync_envelope(
                            acct,
                            self.state.platform.platform_name(),
                            &cfg,
                            1,
                        );
                        let merged = merge_sync_envelopes(&local, &remote);
                        let msg = format!(
                            "Merged: {} applied, {} conflict(s)",
                            merged.applied_remote_fields.len(),
                            merged.conflicts.len()
                        );
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                            d.sync_merge = Some(merged);
                        }
                        set_toast(self, msg);
                    }
                    Err(e) => set_toast(self, format!("Invalid remote JSON: {e}")),
                }
                Task::none()
            }
            DashboardMessage::ApplySyncMerged => {
                let env = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => {
                        d.sync_merge.as_ref().map(|m| m.merged.clone())
                    }
                    _ => return Task::none(),
                };
                if let Some(env) = env {
                    let mut cfg = self.state.settings.read().clone();
                    apply_sync_envelope(&mut cfg, &env);
                    match self.save_dashboard_settings(cfg) {
                        Err(e) => set_toast(self, e),
                        Ok(saved) => {
                            self.sync_tray_and_language(&saved);
                            self.sync_theme_everywhere(&saved.theme_mode);
                            self.refresh_open_dashboard();
                            set_toast(self, "Applied merged sync settings".into());
                        }
                    }
                }
                Task::none()
            }

            // Settings edits
            DashboardMessage::CaptureHistoryLimitChanged(input) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.capture_history_limit_input = input;
                    d.history_cleanup_preview = None;
                }
                Task::none()
            }
            DashboardMessage::PreviewHistoryCleanup => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get(&win_id) else {
                    return Task::none();
                };
                if d.history_cleanup_running {
                    return Task::none();
                }
                let Ok(limit) = d.capture_history_limit_input.trim().parse() else {
                    return Task::none();
                };
                let lang = d.settings.language.clone();
                let result = self.state.storage.lock().plan_history_cleanup(limit);
                match result {
                    Ok(plan) if plan.removed_count() == 0 => {
                        set_toast(
                            self,
                            tr(&lang, "没有需要清理的记录。", "No entries to clean up.").into(),
                        );
                    }
                    Ok(plan) => {
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                            d.history_cleanup_preview = Some(plan);
                            d.toast = None;
                        }
                    }
                    Err(error) => set_toast(self, error.to_string()),
                }
                Task::none()
            }
            DashboardMessage::CancelHistoryCleanup => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.history_cleanup_preview = None;
                }
                Task::none()
            }
            DashboardMessage::ConfirmHistoryCleanup => {
                let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                let Some(plan) = d.history_cleanup_preview.take() else {
                    return Task::none();
                };
                d.history_cleanup_running = true;
                let state = Arc::clone(&self.state);
                Task::perform(
                    async move {
                        let (tx, rx) = iced::futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            let result = state
                                .storage
                                .lock()
                                .backup_and_cleanup_history(&plan)
                                .map(|path| (plan.removed_count(), path))
                                .map_err(|error| error.to_string());
                            let _ = tx.send(result);
                        });
                        rx.await
                            .unwrap_or_else(|_| Err("History cleanup interrupted".into()))
                    },
                    move |result| {
                        Message::Dashboard(win_id, DashboardMessage::HistoryCleanupFinished(result))
                    },
                )
            }
            DashboardMessage::HistoryCleanupFinished(result) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.history_cleanup_running = false;
                }
                let lang = self.state.settings.read().language.clone();
                match result {
                    Ok((count, path)) => {
                        self.refresh_open_dashboard();
                        set_toast(
                            self,
                            if crate::i18n::is_en(&lang) {
                                format!(
                                    "Moved {count} entries out of history. Backup: {}",
                                    path.display()
                                )
                            } else {
                                format!("已移除 {count} 条，可撤销。备份：{}", path.display())
                            },
                        );
                    }
                    Err(error) => set_toast(self, error),
                }
                Task::none()
            }
            DashboardMessage::UndoHistoryRemoval => {
                let lang = self.state.settings.read().language.clone();
                let result = self.state.storage.lock().undo_history_removal();
                match result {
                    Ok(0) => set_toast(
                        self,
                        tr(&lang, "没有可撤销的移除。", "Nothing to undo.").into(),
                    ),
                    Ok(count) => {
                        self.refresh_open_dashboard();
                        set_toast(
                            self,
                            if crate::i18n::is_en(&lang) {
                                format!("Restored {count} history entries.")
                            } else {
                                format!("已恢复 {count} 条截图历史。")
                            },
                        );
                    }
                    Err(error) => set_toast(self, error.to_string()),
                }
                Task::none()
            }
            DashboardMessage::ScCaptureChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.shortcuts.capture = v;
                }
                Task::none()
            }
            DashboardMessage::ScCaptureCopyChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.shortcuts.capture_and_copy = v;
                }
                Task::none()
            }
            DashboardMessage::ScPinClipChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.shortcuts.pin_clipboard = v;
                }
                Task::none()
            }
            DashboardMessage::ScRestoreChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.shortcuts.restore_last_closed = v;
                }
                Task::none()
            }
            DashboardMessage::ScToggleChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.shortcuts.toggle_pins_visibility = v;
                }
                Task::none()
            }
            DashboardMessage::DefaultFormatSelected(fmt) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.default_export_format = fmt;
                }
                Task::none()
            }
            DashboardMessage::JpegQualityChanged(q) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.jpeg_quality = q;
                }
                Task::none()
            }
            DashboardMessage::PinOpacityChanged(op) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.default_pin_opacity = op as f64 / 100.0;
                }
                Task::none()
            }
            DashboardMessage::RestoreStartupToggled(b) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.restore_pins_on_startup = b;
                }
                Task::none()
            }
            DashboardMessage::ArrowNoteToggled(b) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.arrow_double_click_note = b;
                }
                Task::none()
            }
            DashboardMessage::PinSelMenuToggled(b) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.pin_text_selection_menu = b;
                }
                Task::none()
            }
            DashboardMessage::GesturesEnabledToggled(b) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.global_mouse_gestures.enabled = b;
                }
                Task::none()
            }
            DashboardMessage::GesturesIgnoreChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.gestures_ignore_text = v;
                }
                Task::none()
            }
            DashboardMessage::AiModeSelected(m) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.ai_provider.mode = m;
                    d.invalidate_ai_result();
                }
                Task::none()
            }
            DashboardMessage::AiUrlChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.ai_provider.endpoint_url = v;
                    d.invalidate_ai_result();
                }
                Task::none()
            }
            DashboardMessage::AiModelChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.ai_provider.model = v;
                    d.invalidate_ai_result();
                }
                Task::none()
            }
            DashboardMessage::AiKeyChanged(v) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.settings.ai_provider.api_key = v;
                    d.invalidate_ai_result();
                }
                Task::none()
            }
            DashboardMessage::SaveSettings => {
                let updated = match self.windows.get(&win_id) {
                    Some(WindowKind::Dashboard(d)) => {
                        let mut cfg = d.settings.clone();
                        let Ok(limit) = d.capture_history_limit_input.trim().parse() else {
                            let message = tr(
                                &cfg.language,
                                "截图历史条数必须是大于 0 的整数。",
                                "Enter a capture history limit greater than 0.",
                            )
                            .to_string();
                            set_toast(self, message);
                            return Task::none();
                        };
                        cfg.capture_history_limit = limit;
                        cfg.global_mouse_gestures.ignored_apps = d
                            .gestures_ignore_text
                            .split(',')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                        cfg
                    }
                    _ => return Task::none(),
                };
                let history_limit_changed = updated.capture_history_limit
                    != self.state.settings.read().capture_history_limit;
                match self.save_dashboard_settings(updated) {
                    Ok(saved) => {
                        self.sync_tray_and_language(&saved);
                        self.sync_theme_everywhere(&saved.theme_mode);
                        if history_limit_changed {
                            self.refresh_open_dashboard();
                            self.prune_unused_memory();
                        }
                        let capture_status = self.capture_shortcut_status();
                        let rejected = self.rejected_shortcuts().to_vec();
                        let has_conflicts = !rejected.is_empty();
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                            d.capture_history_limit_input = saved.capture_history_limit.to_string();
                            d.capture_shortcut_status = capture_status;
                            d.rejected_shortcuts = rejected;
                            d.active_capture_shortcut
                                .clone_from(&saved.shortcuts.capture);
                        }
                        let message = if has_conflicts {
                            tr(
                                &saved.language,
                                "设置已保存，但部分快捷键未生效。请查看全局快捷键提示。",
                                "Settings saved, but some shortcuts are inactive. Check Global Hotkeys.",
                            )
                        } else {
                            tr(&saved.language, "设置已保存", "Settings saved")
                        };
                        set_toast(self, message.into());
                    }
                    Err(e) => set_toast(self, e),
                }
                Task::none()
            }
            DashboardMessage::SetThemeMode(mode) => {
                let mut cfg = self.state.settings.read().clone();
                cfg.theme_mode = normalize_theme_mode(&mode);
                if let Ok(saved) = ops::save_settings(&self.state, cfg) {
                    self.sync_theme_everywhere(&saved.theme_mode);
                }
                Task::none()
            }
            DashboardMessage::QuickToggleTheme => self.update(Message::ToggleTheme),
            DashboardMessage::StartDrag => window::drag(win_id),
            DashboardMessage::MinimizeWindow => window::minimize(win_id, true),
            DashboardMessage::ToggleMaximize => window::toggle_maximize(win_id),
            DashboardMessage::CloseWindow => self.update(Message::WindowCloseRequested(win_id)),
            DashboardMessage::QuitApp => self.update(Message::Quit),
        }
    }

    fn busy_for_update(&self) -> bool {
        self.state.active_recording.lock().is_some()
            || self.exporting_session.is_some()
            || self.overlay_window_id.is_some()
            || self.longshot_window_id.is_some()
            || self.committing
            || self.recording_after_close.is_some()
            || self.longshot_starting
    }

    fn update_busy_text(&self) -> String {
        tr(
            &self.state.settings.read().language,
            "请先完成截图、录屏或导出，再安装更新",
            "Finish capture, recording or export before updating",
        )
        .into()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::CheckUpdate => {
                if matches!(
                    self.update_status,
                    updates::Status::Checking | updates::Status::Downloading
                ) {
                    return Task::none();
                }
                self.update_status = updates::Status::Checking;
                Task::perform(background_update(updates::check), Message::UpdateChecked)
            }
            Message::UpdateChecked(result) => {
                self.update_status = match result {
                    Ok(Some(r)) => updates::Status::Available(r),
                    Ok(None) => updates::Status::Current,
                    Err(e) => updates::Status::Error(e),
                };
                Task::none()
            }
            Message::PackageReady(result) => {
                let result = result.and_then(|package| {
                    if self.busy_for_update() {
                        return Err(self.update_busy_text());
                    }
                    updates::install(package)
                });
                match result {
                    Ok(()) => self.update(Message::Quit),
                    Err(e) => {
                        self.update_status = updates::Status::Error(e);
                        if let Some(WindowKind::Dashboard(d)) = self
                            .dashboard_window_id
                            .and_then(|id| self.windows.get_mut(&id))
                        {
                            d.active_tab = DashboardTab::About;
                        }
                        Task::none()
                    }
                }
            }
            Message::LostFocus(id) => {
                if Some(id) == self.dashboard_window_id {
                    self.stop_key_recording();
                }
                Task::none()
            }
            Message::CaptureKey(id, key, mods) => {
                if Some(id) != self.dashboard_window_id {
                    return Task::none();
                }
                let Some(action) = self.recording_key else {
                    return Task::none();
                };
                let Some(value) = hotkeys::recorded_key(key, mods) else {
                    return Task::none();
                };
                if value == "Escape" {
                    self.stop_key_recording();
                    return Task::none();
                }
                if hotkeys::parse_hotkey(&value).is_err() {
                    if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&id) {
                        d.toast = Some(
                            tr(
                                &d.settings.language,
                                "不支持此按键，请换一个组合键",
                                "Unsupported key. Try another shortcut.",
                            )
                            .into(),
                        );
                    }
                    return Task::none();
                }
                self.stop_key_recording();
                let change = match action {
                    HotkeyAction::Capture => DashboardMessage::ScCaptureChanged,
                    HotkeyAction::CaptureAndCopy => DashboardMessage::ScCaptureCopyChanged,
                    HotkeyAction::PinClipboard => DashboardMessage::ScPinClipChanged,
                    HotkeyAction::RestoreLastClosed => DashboardMessage::ScRestoreChanged,
                    HotkeyAction::TogglePinsVisibility => DashboardMessage::ScToggleChanged,
                    HotkeyAction::ContextEscape => return Task::none(),
                };
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&id) {
                    d.toast = None;
                }
                self.handle_dashboard_message(id, change(value))
            }
            Message::NativeSignal(sig) => match sig {
                NativeSignal::TrayCapture => self.update(Message::StartCapture {
                    capture_and_copy: false,
                    delay_seconds: 0,
                }),
                NativeSignal::TrayCaptureAndCopy => self.update(Message::StartCapture {
                    capture_and_copy: true,
                    delay_seconds: 0,
                }),
                NativeSignal::TrayPinClipboard => self.update(Message::PinFromClipboard),
                NativeSignal::TrayRestoreLastClosed => self.update(Message::RestoreLastClosedPin),
                NativeSignal::TrayToggleGroupPins => self.update(Message::ToggleGroupVisibility),
                NativeSignal::TrayToggleDock => self.update(Message::ToggleDock),
                NativeSignal::TrayToggleTheme => self.update(Message::ToggleTheme),
                NativeSignal::TrayToggleLanguage => self.update(Message::ToggleLanguage),
                NativeSignal::TrayOpenDashboard => self.update(Message::OpenDashboard),
                NativeSignal::TrayQuit => self.update(Message::Quit),
                NativeSignal::HotkeyPressed(id) => {
                    if id == NativeHotkeys::escape_key_id() {
                        if let Some(win_id) = self.auto_scrolling_longshot() {
                            return self.update(Message::Longshot(
                                win_id,
                                LongshotMessage::StopAutoScroll,
                            ));
                        }
                    }
                    let action = self.hotkeys.as_ref().and_then(|h| h.action_for_id(id));
                    match action {
                        Some(HotkeyAction::Capture) => self.update(Message::StartCapture {
                            capture_and_copy: false,
                            delay_seconds: 0,
                        }),
                        Some(HotkeyAction::CaptureAndCopy) => self.update(Message::StartCapture {
                            capture_and_copy: true,
                            delay_seconds: 0,
                        }),
                        Some(HotkeyAction::PinClipboard) => self.update(Message::PinFromClipboard),
                        Some(HotkeyAction::RestoreLastClosed) => {
                            self.update(Message::RestoreLastClosedPin)
                        }
                        Some(HotkeyAction::TogglePinsVisibility) => {
                            self.update(Message::ToggleGroupVisibility)
                        }
                        Some(HotkeyAction::ContextEscape) => self.update(Message::CloseHoveredPin),
                        None => Task::none(),
                    }
                }
            },

            Message::StartCapture {
                capture_and_copy,
                delay_seconds,
            } => {
                let had_overlay = self.overlay_window_id.is_some();
                let close_task = self.close_overlay_window();
                self.committing = false;

                let generation = self.state.next_capture_generation();
                let app_state = Arc::clone(&self.state);

                let capture_task = Task::perform(
                    async move {
                        let (tx, rx) = iced::futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            if delay_seconds > 0 {
                                std::thread::sleep(Duration::from_secs(
                                    delay_seconds.min(15) as u64
                                ));
                            } else if had_overlay {
                                std::thread::sleep(Duration::from_millis(35));
                            }
                            let started_at = Instant::now();
                            let res = capture_desktop_bundle(
                                app_state.platform.as_ref(),
                                capture_and_copy,
                                started_at,
                            );
                            let _ = tx.send(res);
                        });
                        rx.await
                            .unwrap_or_else(|_| Err("capture worker cancelled".to_string()))
                    },
                    move |result| Message::CaptureWorkerFinished { generation, result },
                );

                Task::batch([close_task, capture_task])
            }

            Message::CaptureWorkerFinished { generation, result } => {
                if generation != self.state.current_capture_generation() {
                    info!(generation, "discarded stale capture result");
                    return Task::none();
                }
                let bundle = match result {
                    Ok(b) => b,
                    Err(err) => {
                        warn!(error = %err, "desktop capture failed");
                        if matches!(
                            self.state.platform.permissions().screen_recording,
                            pxpaste_platform::PermissionState::Denied
                                | pxpaste_platform::PermissionState::NotDetermined
                        ) {
                            // Bring the existing permission control to the user instead
                            // of making a newly installed capture shortcut seem broken.
                            let task = self.update(Message::OpenDashboard);
                            if let Some(WindowKind::Dashboard(d)) = self
                                .dashboard_window_id
                                .and_then(|id| self.windows.get_mut(&id))
                            {
                                d.active_tab = DashboardTab::Overview;
                                let lang = &d.settings.language;
                                d.toast = Some(
                                    tr(
                                        lang,
                                        "截图需要录屏权限。请在下方申请权限，允许 PxPaste 后再试。",
                                        "Capture requires Screen Recording access. Use Request Permission below, allow PxPaste, then try again.",
                                    )
                                    .into(),
                                );
                            }
                            return task;
                        }
                        return Task::none();
                    }
                };

                let Some(prepared) =
                    install_capture_bundle_if_current(&self.state, generation, bundle)
                else {
                    info!(generation, "discarded stale capture result");
                    return Task::none();
                };

                let language = self.state.settings.read().language.clone();
                let overlay_state = OverlayViewState::from_session(
                    Arc::clone(&self.state),
                    prepared.session,
                    prepared.generation,
                    prepared.physical_bounds,
                    prepared.capture_and_copy,
                    language,
                );

                let settings = build_overlay_window_settings(
                    prepared.virtual_bounds,
                    prepared.physical_bounds,
                );
                let (win_id, open_task) = window::open(settings);
                self.overlay_window_id = Some(win_id);
                self.windows
                    .insert(win_id, WindowKind::Overlay(Box::new(overlay_state)));

                open_task.map(Message::OverlayWindowOpened)
            }

            Message::OverlayWindowOpened(win_id) => {
                if self.overlay_window_id != Some(win_id) {
                    return window::close(win_id);
                }
                let Some(ov) = self.active_overlay() else {
                    return Task::none();
                };
                if ov.generation != self.state.current_capture_generation() {
                    return self.close_overlay_window();
                }
                let phys_bounds = ov.physical_bounds;
                let session_id = ov.session_id.clone();
                let app_state = Arc::clone(&self.state);

                let pos_task = window::run(win_id, move |win| {
                    #[cfg(target_os = "windows")]
                    {
                        if let Ok(handle) = win.window_handle() {
                            if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                                if let Err(err) = app_state
                                    .platform
                                    .position_overlay_window(win32.hwnd.get(), phys_bounds)
                                {
                                    warn!(error = %err, "Win32 position_overlay_window failed");
                                }
                            }
                        }
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let _ = (win, phys_bounds);
                    }
                    let _ = record_capture_window_ready(&app_state, &session_id);
                    win_id
                })
                .map(Message::OverlayPositioned);

                Task::batch([pos_task, window::gain_focus(win_id)])
            }

            Message::OverlayPositioned(win_id) => {
                if let Some(WindowKind::Overlay(ov)) = self.windows.get_mut(&win_id) {
                    ov.bg_cache.clear();
                }
                let size_task =
                    window::size(win_id).map(move |sz| Message::WindowResized(win_id, sz));
                Task::batch([size_task, window::gain_focus(win_id)])
            }

            Message::WindowResized(win_id, size) => {
                if let Some(WindowKind::Overlay(ov)) = self.windows.get_mut(&win_id) {
                    if size.width > 1.0 && size.height > 1.0 {
                        ov.viewport_size = size;
                        ov.bg_cache.clear();
                    }
                }
                Task::none()
            }

            Message::WindowMoved(win_id, pos) => {
                if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) {
                    let pid = pv.pin.id.clone();
                    if let Ok(updated) = ops::update_pin_geometry(
                        &self.state,
                        &pid,
                        Some(pos.x as f64),
                        Some(pos.y as f64),
                        None,
                        None,
                    ) {
                        pv.pin = updated;
                    }
                }
                Task::none()
            }

            Message::Overlay(win_id, ev) => self.handle_overlay_message(win_id, ev),

            Message::UiControlProbeFinished { generation, rect } => {
                if let Some(ov) = self.active_overlay_mut() {
                    if ov.generation == generation && ov.control_snap_enabled {
                        ov.snapped_control_rect = rect;
                    }
                }
                Task::none()
            }

            Message::RequestOverlaySaveAs => {
                if self.committing {
                    return Task::none();
                }
                let has_selection = self
                    .active_overlay()
                    .and_then(|ov| ov.effective_selection_bounds())
                    .map(|s| s.width >= 2.0 && s.height >= 2.0)
                    .unwrap_or(false);
                if !has_selection {
                    return Task::none();
                }
                let Some(win_id) = self.overlay_window_id else {
                    return Task::none();
                };
                // The overlay is always on top. Make the save dialog owned by
                // it so Windows displays the dialog above the capture surface.
                window::run(win_id, |win| {
                    rfd::AsyncFileDialog::new()
                        .set_parent(&win)
                        .set_file_name(format!(
                            "pxpaste-{}.png",
                            chrono::Utc::now().timestamp_millis()
                        ))
                        .add_filter("PNG Image", &["png"])
                        .add_filter("JPEG Image", &["jpg", "jpeg"])
                        .add_filter("WebP Image", &["webp"])
                        .add_filter("TIFF Image", &["tiff", "tif"])
                        .save_file()
                })
                .then(|dialog| {
                    Task::perform(
                        async move { dialog.await.map(|h| h.path().to_path_buf()) },
                        Message::OverlaySavePathPicked,
                    )
                })
            }

            Message::OverlaySavePathPicked(Some(path)) => {
                self.dispatch_commit(CommitAction::Save, Some(path.display().to_string()))
            }

            Message::OverlaySavePathPicked(None) => Task::none(),

            Message::CommitFinished { action, result } => {
                self.committing = false;
                match result {
                    Ok(outcome) => {
                        self.refresh_open_dashboard();
                        if action == CommitAction::Copy {
                            if let Some(WindowKind::Dashboard(d)) = self
                                .dashboard_window_id
                                .and_then(|id| self.windows.get_mut(&id))
                            {
                                if d.show_first_use_guide {
                                    d.first_use_capture_copied = true;
                                }
                            }
                            if let Some(tray) = &self.tray {
                                tray.set_capture_copy_feedback(true);
                                self.capture_copy_feedback_at = Some(Instant::now());
                            }
                        }
                        if let Some(pin) = outcome.pin {
                            let t = self.open_pin_window(pin);
                            self.prune_unused_memory();
                            return t;
                        }
                        self.prune_unused_memory();
                        if outcome.restore_focus {
                            if let Some(hwnd) = outcome.previous_foreground_window {
                                self.state.platform.restore_foreground_window(hwnd);
                            }
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "capture commit failed");
                        self.prune_unused_memory();
                        if let Some(dash_id) = self.dashboard_window_id {
                            if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&dash_id) {
                                d.toast = Some(format!("Capture failed: {err}"));
                            }
                        }
                    }
                }
                Task::none()
            }

            Message::GroupNoticeTick => {
                if let Some(WindowKind::Dashboard(d)) = self
                    .dashboard_window_id
                    .and_then(|id| self.windows.get_mut(&id))
                {
                    if d.group_notice
                        .as_ref()
                        .is_some_and(|(start, _)| start.elapsed() >= Duration::from_secs(3))
                    {
                        d.group_notice = None;
                    }
                }
                Task::none()
            }
            Message::CaptureCopyFeedbackTick => {
                if self
                    .capture_copy_feedback_at
                    .is_some_and(|started| started.elapsed() >= Duration::from_millis(1_250))
                {
                    self.capture_copy_feedback_at = None;
                    if let Some(tray) = &self.tray {
                        tray.set_capture_copy_feedback(false);
                    }
                }
                Task::none()
            }

            Message::CancelCapture => {
                self.committing = false;
                let close_task = self.close_overlay_window();
                if let Some(hwnd) = cancel_capture_session(&self.state) {
                    self.state.platform.restore_foreground_window(hwnd);
                }
                self.prune_unused_memory();
                close_task
            }

            // Pin window events
            Message::PinWindowOpened(win_id, pin_id) => {
                let info = self.windows.get(&win_id).and_then(|wk| match wk {
                    WindowKind::Pin(p) if p.pin.id == pin_id => {
                        Some((p.pin.click_through, p.pin.opacity))
                    }
                    _ => None,
                });
                let mut tasks = vec![window::gain_focus(win_id)];
                if let Some((ct, opacity)) = info {
                    if opacity < 0.999 {
                        tasks.push(self.apply_pin_opacity(win_id, opacity));
                    }
                    if ct {
                        tasks.push(self.apply_pin_passthrough(win_id, true));
                    }
                }
                Task::batch(tasks)
            }
            Message::Pin(win_id, msg) => self.handle_pin_message(win_id, msg),
            Message::PinHoverChanged(win_id, entered) => {
                if !matches!(self.windows.get(&win_id), Some(WindowKind::Pin(_))) {
                    return Task::none();
                }
                if entered {
                    if let Some(prev) = self.hovered_pin_window {
                        if prev != win_id {
                            if let Some(WindowKind::Pin(old_pv)) = self.windows.get_mut(&prev) {
                                old_pv.hovered = false;
                            }
                        }
                    }
                    if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) {
                        pv.hovered = true;
                    }
                    self.hovered_pin_window = Some(win_id);
                    self.sync_context_escape();
                } else {
                    if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) {
                        pv.hovered = false;
                    }
                    self.clear_hovered_pin_if(win_id);
                }
                Task::none()
            }
            Message::CloseHoveredPin => {
                if self.overlay_window_id.is_some() {
                    return self.update(Message::CancelCapture);
                }
                let Some(win_id) = self.hovered_pin_window.take() else {
                    self.sync_context_escape();
                    return Task::none();
                };
                self.sync_context_escape();
                let pin_id = match self.windows.get(&win_id) {
                    Some(WindowKind::Pin(pv)) => pv.pin.id.clone(),
                    _ => return Task::none(),
                };
                let _ = ops::close_pin_record(&self.state, &pin_id);
                self.pin_windows.remove(&pin_id);
                self.windows.remove(&win_id);
                self.refresh_open_dashboard();
                self.prune_unused_memory();
                window::close(win_id)
            }
            Message::PinOcrFinished(win_id, res) => {
                if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) {
                    match res {
                        Ok(data) => {
                            let count = data.lines.len();
                            pv.ocr_data = Some(data);
                            let msg = format!(
                                "OCR: {count} {}",
                                tr(
                                    &pv.language,
                                    "行 — 拖动划选文字",
                                    "line(s) — drag to select"
                                )
                            );
                            pv.show_hud(msg);
                        }
                        Err(e) => {
                            pv.ocr_select_mode = false;
                            pv.show_hud(format!("OCR error: {e}"));
                        }
                    }
                }
                Task::none()
            }
            Message::PinBarcodesFinished(win_id, result) => {
                if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) {
                    pv.barcode_scanning = false;
                    let lang = &pv.language;
                    let status = match result {
                        Ok(codes) if codes.is_empty() => {
                            tr(lang, "未识别到条码", "No barcode found").to_string()
                        }
                        Ok(codes) => {
                            let text = codes
                                .iter()
                                .map(|code| code.text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n");
                            match self.state.platform.clipboard_write_text(&text) {
                                Ok(()) => format!(
                                    "{} · {}",
                                    tr(lang, "已复制条码", "Barcode copied"),
                                    text.chars().take(26).collect::<String>()
                                ),
                                Err(err) => format!(
                                    "{} · {err}",
                                    tr(lang, "复制条码失败", "Could not copy barcode")
                                ),
                            }
                        }
                        Err(err) => format!(
                            "{} · {err}",
                            tr(lang, "条码扫描失败", "Barcode scan failed")
                        ),
                    };
                    pv.show_hud(status);
                }
                Task::none()
            }
            Message::PinSavePathPicked(win_id, as_pdf, Some(path)) => {
                let doc_id = self.windows.get(&win_id).and_then(|wk| match wk {
                    WindowKind::Pin(p) => match &p.pin.content {
                        PinContent::Image { document_id, .. } => Some(document_id.clone()),
                        _ => None,
                    },
                    _ => None,
                });
                if let Some(did) = doc_id {
                    let msg = if as_pdf {
                        match ops::export_document_pdf(
                            &self.state,
                            &did,
                            &path,
                            PdfPagePreset::A4,
                            24.0,
                        ) {
                            Ok(s) => format!("PDF ({}p)", s.page_count),
                            Err(e) => e,
                        }
                    } else {
                        match ops::save_document_to_file(&self.state, &did, &path, None) {
                            Ok(_) => "Saved".into(),
                            Err(e) => e,
                        }
                    };
                    if let Some(WindowKind::Pin(pv)) = self.windows.get_mut(&win_id) {
                        pv.show_hud(msg);
                    }
                }
                Task::none()
            }
            Message::PinSavePathPicked(_, _, None) => Task::none(),
            Message::PinFromClipboard => match ops::pin_from_clipboard(&self.state) {
                Ok(pin) => {
                    let t = self.open_pin_window(pin);
                    self.refresh_open_dashboard();
                    t
                }
                Err(err) => {
                    warn!(error = %err, "pin_from_clipboard failed");
                    if let Some(dash_id) = self.dashboard_window_id {
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&dash_id) {
                            let lang = d.settings.language.clone();
                            d.toast = Some(format!(
                                "{}: {err}",
                                tr(&lang, "剪贴板贴图失败", "Pin from clipboard failed")
                            ));
                        }
                    }
                    Task::none()
                }
            },
            Message::RestoreLastClosedPin => {
                match ops::restore_last_closed_pin(&self.state, None) {
                    Ok(pin) => {
                        let t = self.open_pin_window(pin);
                        self.refresh_open_dashboard();
                        t
                    }
                    Err(err) => {
                        warn!(error = %err, "restore_last_closed_pin failed");
                        Task::none()
                    }
                }
            }
            Message::ToggleGroupVisibility => {
                let Ok((hidden, pins)) = ops::toggle_group_visibility(&self.state, None) else {
                    return Task::none();
                };
                let mut tasks = Vec::new();
                for p in pins {
                    if hidden {
                        if let Some(win_id) = self.pin_windows.remove(&p.id) {
                            self.clear_hovered_pin_if(win_id);
                            self.windows.remove(&win_id);
                            tasks.push(window::close(win_id));
                        }
                    } else if !p.hidden {
                        tasks.push(self.open_pin_window(p));
                    }
                }
                self.refresh_open_dashboard();
                Task::batch(tasks)
            }
            Message::LiveFrame(source, frame) => {
                let mut resizes = Vec::new();
                for (&wid, kind) in &mut self.windows {
                    let WindowKind::Pin(pv) = kind else { continue };
                    if !pv.is_live_window()
                        || ops::LiveSource::from_content(&pv.pin.content) != Some(source)
                    {
                        continue;
                    }
                    if let Some(iced_image::Handle::Rgba { width, height, .. }) = &frame {
                        let previous = pv.display_size();
                        pv.source_width = *width;
                        pv.source_height = *height;
                        pv.image_handle = frame.clone();
                        if previous != pv.display_size() {
                            resizes.push(window::resize(wid, pv.display_size()));
                        }
                    } else {
                        pv.source_closed = true;
                        pv.show_hud(
                            tr(
                                &pv.language,
                                "源窗口已关闭（画面已冻结）",
                                "Source window closed (frozen)",
                            )
                            .to_string(),
                        );
                    }
                }
                Task::batch(resizes)
            }

            // Dock
            Message::ToggleDock => {
                if let Some(did) = self.dock_window_id.take() {
                    self.windows.remove(&did);
                    let mut cfg = self.state.settings.read().clone();
                    cfg.show_floating_dock = false;
                    let _ = ops::save_settings(&self.state, cfg);
                    self.refresh_open_dashboard();
                    window::close(did)
                } else {
                    let mut cfg = self.state.settings.read().clone();
                    cfg.show_floating_dock = true;
                    let _ = ops::save_settings(&self.state, cfg);
                    let t = self.open_dock_window();
                    self.refresh_open_dashboard();
                    t
                }
            }
            Message::Dock(win_id, dmsg) => match dmsg {
                DockMessage::StartDrag => window::drag(win_id),
                DockMessage::Capture => self.update(Message::StartCapture {
                    capture_and_copy: false,
                    delay_seconds: 0,
                }),
                DockMessage::PinClipboard => self.update(Message::PinFromClipboard),
                DockMessage::RestoreLastClosed => self.update(Message::RestoreLastClosedPin),
                DockMessage::OpenDashboard => self.update(Message::OpenDashboard),
                DockMessage::HideDock => self.update(Message::ToggleDock),
            },

            // Dashboard (frameless window with merged integrated titlebar)
            Message::OpenDashboard => {
                if let Some(id) = self.dashboard_window_id {
                    self.refresh_open_dashboard();
                    return window::minimize(id, false).chain(window::gain_focus(id));
                }
                let dash_state = self.build_dashboard_state();
                #[cfg(target_os = "windows")]
                let platform_specific = window::settings::PlatformSpecific {
                    drag_and_drop: false,
                    skip_taskbar: false,
                    undecorated_shadow: true,
                    corner_preference: window::settings::platform::CornerPreference::Round,
                };
                #[cfg(not(target_os = "windows"))]
                let platform_specific = window::settings::PlatformSpecific::default();

                let settings = window::Settings {
                    size: Size::new(1040.0, 720.0),
                    min_size: Some(Size::new(820.0, 560.0)),
                    position: window::Position::Centered,
                    visible: true,
                    resizable: true,
                    decorations: cfg!(target_os = "macos"),
                    #[cfg(windows)]
                    icon: image::load_from_memory_with_format(
                        include_bytes!("../../../assets/icons/32x32.png"),
                        image::ImageFormat::Png,
                    )
                    .ok()
                    .and_then(|image| {
                        window::icon::from_rgba(
                            image.to_rgba8().into_raw(),
                            image.width(),
                            image.height(),
                        )
                        .ok()
                    }),
                    transparent: false,
                    exit_on_close_request: false,
                    platform_specific,
                    ..window::Settings::default()
                };
                let (win_id, open_task) = window::open(settings);
                self.dashboard_window_id = Some(win_id);
                self.windows
                    .insert(win_id, WindowKind::Dashboard(Box::new(dash_state)));
                open_task.discard()
            }
            Message::Dashboard(win_id, dmsg) => self.handle_dashboard_message(win_id, dmsg),
            Message::DashboardSavePathPicked(did, Some(path)) => {
                let res = ops::save_document_to_file(&self.state, &did, &path, None);
                if let Some(dash_id) = self.dashboard_window_id {
                    if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&dash_id) {
                        d.toast = Some(match res {
                            Ok(b) => format!("Saved ({:.1} KB)", b as f64 / 1024.0),
                            Err(e) => e,
                        });
                    }
                }
                Task::none()
            }
            Message::DashboardSavePathPicked(_, None) => Task::none(),
            Message::DashboardStudioResult(msg) => {
                if !msg.is_empty() {
                    if let Some(dash_id) = self.dashboard_window_id {
                        if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&dash_id) {
                            d.toast = Some(msg);
                        }
                    }
                }
                Task::none()
            }
            Message::DashboardOcrFinished(win_id, rev, result) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.ocr_running = false;
                    if rev != d.ocr_rev {
                        return Task::none();
                    }
                    let lang = &d.settings.language;
                    d.ocr_status = match result {
                        Ok(ocr) if ocr.full_text.trim().is_empty() => {
                            tr(lang, "未识别到文字", "No text found").into()
                        }
                        Ok(ocr) => {
                            d.ocr_text =
                                iced::widget::text_editor::Content::with_text(&ocr.full_text);
                            format!(
                                "{} · {}",
                                tr(lang, "识别完成", "Text extracted"),
                                ocr.engine_name
                            )
                        }
                        Err(error) => format!(
                            "{} · {error}",
                            tr(lang, "文字识别失败", "Text recognition failed")
                        ),
                    };
                }
                Task::none()
            }
            Message::DashboardAiFinished(win_id, rev, result) => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.ai_running = false;
                    if rev != d.ai_rev {
                        return Task::none();
                    }
                    let result = result.and_then(|rec| {
                        rec.result_json.ok_or_else(|| {
                            rec.error.unwrap_or_else(|| "No recognition result.".into())
                        })
                    });
                    let result = result.and_then(|value| {
                        match d.ai_kind {
                            AiTaskKind::Translate => {
                                d.translation_doc = Some(
                                    serde_json::from_value::<TranslationDocument>(value)
                                        .map_err(|e| e.to_string())?,
                                )
                            }
                            AiTaskKind::Table => {
                                d.table_doc = Some(
                                    serde_json::from_value::<TableDocument>(value)
                                        .map_err(|e| e.to_string())?,
                                )
                            }
                            AiTaskKind::Document => {
                                d.structured_doc = Some(
                                    serde_json::from_value::<StructuredDocument>(value)
                                        .map_err(|e| e.to_string())?,
                                )
                            }
                            AiTaskKind::Formula => {
                                let output: pxpaste_media::exporters::FormulaConversions =
                                    serde_json::from_value(value).map_err(|e| e.to_string())?;
                                d.formula_input = output.latex.clone();
                                d.formula_conv = Some(output);
                            }
                        }
                        Ok(())
                    });
                    let lang = &d.settings.language;
                    d.ai_status = match result {
                        Ok(()) => tr(lang, "处理完成", "Complete").into(),
                        Err(error) => {
                            format!("{} · {error}", tr(lang, "处理失败", "Recognition failed"))
                        }
                    };
                }
                Task::none()
            }
            Message::DashboardBarcodesFinished {
                win_id,
                doc_id,
                result,
            } => {
                if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&win_id) {
                    d.barcode_scanning = false;
                    if doc_id.as_ref().is_some_and(|id| *id != d.selected_doc_id) {
                        return Task::none();
                    }
                    if let Some(result) = result {
                        let lang = &d.settings.language;
                        match result {
                            Ok(codes) => {
                                d.barcode_status = codes
                                    .is_empty()
                                    .then(|| tr(lang, "未识别到条码", "No barcodes found").into());
                                d.barcodes = codes;
                            }
                            Err(err) => {
                                d.barcode_status = Some(format!(
                                    "{} · {err}",
                                    tr(lang, "条码扫描失败", "Barcode scan failed")
                                ));
                                d.barcodes.clear();
                            }
                        }
                    }
                }
                Task::none()
            }

            // Longshot
            Message::StartLongshot(region) => {
                let close_task = self.close_overlay_window();
                let target_hwnd = cancel_capture_session(&self.state);
                if let Some(win_id) = self.longshot_window_id {
                    return close_task.chain(window::gain_focus(win_id));
                }
                if self.longshot_starting {
                    return close_task;
                }
                self.longshot_starting = true;
                let session_id = self.state.current_capture_generation();
                let app_state = Arc::clone(&self.state);

                // Close overlay FIRST so DWM fully removes it before capturing frame 1!
                let init_task = Task::perform(
                    async move {
                        let (tx, rx) = iced::futures::channel::oneshot::channel();
                        std::thread::spawn(move || {
                            std::thread::sleep(Duration::from_millis(200));
                            if let Some(hwnd) = target_hwnd {
                                app_state.platform.restore_foreground_window(hwnd);
                                std::thread::sleep(Duration::from_millis(60));
                            }
                            let res = ops::start_long_screenshot(
                                &app_state,
                                session_id,
                                region,
                                StitchDirection::Vertical,
                                true,
                            );
                            let _ = tx.send(res);
                        });
                        rx.await
                            .unwrap_or_else(|_| Err("longshot initialization cancelled".into()))
                    },
                    move |result| Message::LongshotStarted {
                        region,
                        session_id,
                        result,
                    },
                );
                Task::batch([close_task, init_task])
            }
            Message::LongshotStarted {
                region,
                session_id,
                result,
            } => {
                self.longshot_starting = false;
                match result {
                    Ok((upd, preview)) => {
                        let lang = self.state.settings.read().language.clone();
                        let ls_state =
                            LongshotViewState::new(lang, session_id, true, preview, &upd);

                        // Place Longshot preview window OUTSIDE the selected scroll region so it
                        // never occludes the captured area or intercepts mouse wheel events!
                        let win_w = 420.0_f32;
                        let win_h = 620.0_f32;
                        let monitors = self.state.platform.enumerate_monitors().unwrap_or_default();
                        let vb = if monitors.is_empty() {
                            LogicalRect::new(0.0, 0.0, 1920.0, 1080.0)
                        } else {
                            pxpaste_core::geometry::virtual_desktop_bounds(&monitors)
                        };
                        let right_x = region.x + region.width + 16.0;
                        let left_x = region.x - win_w as f64 - 16.0;
                        let pos_x = if right_x + win_w as f64 <= vb.x + vb.width {
                            right_x
                        } else if left_x >= vb.x {
                            left_x
                        } else {
                            (vb.x + vb.width - win_w as f64 - 12.0).max(vb.x)
                        };
                        let pos_y = region.y.clamp(
                            vb.y + 12.0,
                            (vb.y + vb.height - win_h as f64 - 12.0).max(vb.y + 12.0),
                        );

                        let settings = window::Settings {
                            size: Size::new(win_w, win_h),
                            position: window::Position::Specific(Point::new(
                                pos_x as f32,
                                pos_y as f32,
                            )),
                            level: window::Level::AlwaysOnTop,
                            exit_on_close_request: false,
                            ..window::Settings::default()
                        };
                        let (win_id, open_task) = window::open(settings);
                        self.longshot_window_id = Some(win_id);
                        self.windows
                            .insert(win_id, WindowKind::Longshot(Box::new(ls_state)));
                        let (frame, outline) =
                            capture_frame::CaptureFrame::open(&self.state, region, vb, None, None);
                        self.longshot_frame = Some(frame);
                        #[cfg(windows)]
                        let open_task = open_task.then({
                            let state = Arc::clone(&self.state);
                            move |id| {
                                let state = Arc::clone(&state);
                                window::run(id, move |win| {
                                    if let Ok(handle) = win.window_handle() {
                                        if let RawWindowHandle::Win32(native) = handle.as_raw() {
                                            state
                                                .platform
                                                .exclude_recording_controls(native.hwnd.get());
                                        }
                                    }
                                })
                            }
                        });
                        Task::batch([outline, open_task.discard()])
                    }
                    Err(e) => {
                        warn!(error = %e, "start_long_screenshot failed");
                        if let Some(dash_id) = self.dashboard_window_id {
                            if let Some(WindowKind::Dashboard(d)) = self.windows.get_mut(&dash_id) {
                                d.toast = Some(format!("Longshot failed: {e}"));
                            }
                        }
                        Task::none()
                    }
                }
            }
            Message::Longshot(win_id, lmsg) => {
                if self.longshot_window_id != Some(win_id) {
                    return Task::none();
                }
                if matches!(
                    lmsg,
                    LongshotMessage::FinishSavePng | LongshotMessage::FinishSavePdf
                ) {
                    if let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&win_id) {
                        ls.saving = true;
                    }
                }
                match lmsg {
                    LongshotMessage::CaptureStep => {
                        if self.auto_scrolling_longshot() == Some(win_id) {
                            return Task::none();
                        }
                        self.capture_longshot_frame(win_id, Duration::ZERO)
                    }
                    LongshotMessage::StartAutoScroll => {
                        if let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&win_id) {
                            if !ls.step_in_flight {
                                ls.auto_scrolling = true;
                                ls.consecutive_duplicates = 0;
                            }
                        }
                        self.sync_context_escape();
                        Task::none()
                    }
                    LongshotMessage::StopAutoScroll => {
                        if let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&win_id) {
                            ls.auto_scrolling = false;
                            ls.consecutive_duplicates = 0;
                        }
                        self.sync_context_escape();
                        Task::none()
                    }
                    LongshotMessage::ToggleRollback(enabled) => {
                        ops::set_long_screenshot_rollback(&self.state, enabled);
                        if let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&win_id) {
                            ls.rollback_enabled = enabled;
                        }
                        Task::none()
                    }
                    LongshotMessage::FinishPin => {
                        let close_t = self.close_longshot_window();
                        match ops::finish_long_screenshot(&self.state, "pin", None, None) {
                            Ok((_, Some(pin))) => {
                                let open_p = self.open_pin_window(pin);
                                self.refresh_open_dashboard();
                                Task::batch([close_t, open_p])
                            }
                            _ => {
                                self.refresh_open_dashboard();
                                close_t
                            }
                        }
                    }
                    LongshotMessage::FinishCopy => {
                        let close_t = self.close_longshot_window();
                        let _ = ops::finish_long_screenshot(&self.state, "copy", None, None);
                        self.refresh_open_dashboard();
                        self.prune_unused_memory();
                        close_t
                    }
                    LongshotMessage::FinishSavePng => Task::perform(
                        async move {
                            rfd::AsyncFileDialog::new()
                                .set_file_name(format!(
                                    "pxpaste-long-{}.png",
                                    chrono::Utc::now().timestamp_millis()
                                ))
                                .add_filter("PNG Image", &["png"])
                                .save_file()
                                .await
                                .map(|h| h.path().to_path_buf())
                        },
                        |p| Message::LongshotSavePathPicked("save".into(), p),
                    ),
                    LongshotMessage::FinishSavePdf => Task::perform(
                        async move {
                            rfd::AsyncFileDialog::new()
                                .set_file_name(format!(
                                    "pxpaste-long-{}.pdf",
                                    chrono::Utc::now().timestamp_millis()
                                ))
                                .add_filter("PDF Document", &["pdf"])
                                .save_file()
                                .await
                                .map(|h| h.path().to_path_buf())
                        },
                        |p| Message::LongshotSavePathPicked("pdf".into(), p),
                    ),
                    LongshotMessage::Cancel => {
                        ops::cancel_long_screenshot(&self.state);
                        self.close_longshot_window()
                    }
                }
            }
            Message::LongshotManualTick => {
                if let Some(id) = self.longshot_window_id {
                    if self.auto_scrolling_longshot().is_none() {
                        return self.capture_longshot_frame(id, Duration::ZERO);
                    }
                }
                Task::none()
            }
            Message::LongshotAutoTick => {
                let Some(wid) = self.auto_scrolling_longshot() else {
                    return Task::none();
                };
                let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&wid) else {
                    return Task::none();
                };
                if ls.step_in_flight {
                    return Task::none();
                }
                // Send the wheel event on the update thread so a queued frame cannot scroll after Stop.
                if let Err(err) = ops::scroll_long_screenshot(&self.state, ls.session_id, -360) {
                    ls.auto_scrolling = false;
                    ls.status_text = err;
                    self.sync_context_escape();
                    return Task::none();
                }
                self.capture_longshot_frame(wid, Duration::from_millis(260))
            }
            Message::LongshotStepFinished(wid, res) => {
                if self.longshot_window_id == Some(wid) {
                    if let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&wid) {
                        ls.step_in_flight = false;
                        match res {
                            Ok((upd, preview)) => {
                                if ls.auto_scrolling
                                    && upd.status == StitchFrameStatus::DuplicateIgnored
                                {
                                    ls.consecutive_duplicates =
                                        ls.consecutive_duplicates.saturating_add(1);
                                } else {
                                    ls.consecutive_duplicates = 0;
                                }
                                let ended = ls.auto_scrolling && ls.consecutive_duplicates >= 2;
                                if ended {
                                    ls.auto_scrolling = false;
                                }
                                if preview.is_some()
                                    || ended
                                    || upd.status != StitchFrameStatus::DuplicateIgnored
                                {
                                    ls.apply_update(&upd, preview, ended);
                                }
                            }
                            Err(e) => {
                                ls.auto_scrolling = false;
                                ls.status_text = e;
                            }
                        }
                    }
                    self.sync_context_escape();
                }
                Task::none()
            }
            Message::LongshotSavePathPicked(action, Some(path)) => {
                let close_t = self.close_longshot_window();
                let _ = ops::finish_long_screenshot(
                    &self.state,
                    &action,
                    Some(&path),
                    Some(PdfPagePreset::A4),
                );
                self.refresh_open_dashboard();
                close_t
            }
            Message::LongshotSavePathPicked(_, None) => {
                if let Some(WindowKind::Longshot(ls)) = self
                    .longshot_window_id
                    .and_then(|id| self.windows.get_mut(&id))
                {
                    ls.saving = false;
                }
                Task::none()
            }

            // Recorder
            Message::StartRecordingRegion(region) => {
                if let Some(id) = self.overlay_window_id {
                    self.recording_after_close = Some((id, region));
                    let _ = cancel_capture_session(&self.state);
                    return self.close_overlay_window();
                }
                self.begin_recording(ops::RecordingSource::Region(region), region)
            }
            Message::DragRecordingBar(id) => window::drag(id),
            Message::RecordingTick => {
                let finished = self
                    .state
                    .active_recording
                    .lock()
                    .as_ref()
                    .is_some_and(|r| r.capture_thread.is_finished());
                if finished {
                    return self.update(Message::StopRecordingNow);
                }
                self.recording_frame
                    .as_mut()
                    .map_or_else(Task::none, |frame| frame.track(&self.state))
            }
            Message::StopRecordingNow => {
                let outline = self
                    .recording_frame
                    .take()
                    .map_or_else(Task::none, capture_frame::CaptureFrame::close);
                let close = self.recording_bar_id().map_or_else(Task::none, |id| {
                    self.windows.remove(&id);
                    window::close(id)
                });
                let next = match ops::stop_recording(&self.state) {
                    Ok(summary) => {
                        self.refresh_open_dashboard();
                        self.update(Message::OpenRecorderWith(summary))
                    }
                    Err(e) => {
                        warn!(error = %e, "stop_recording failed");
                        Task::none()
                    }
                };
                Task::batch([outline, close, next])
            }
            Message::OpenRecorderWith(summary) => {
                let first = ops::get_recording_frame(&self.state, 0, true).ok();
                let lang = self.state.settings.read().language.clone();
                let rec_state = RecorderViewState::new(lang, summary, first);
                if let Some(existing) = self.recorder_window_id {
                    self.windows
                        .insert(existing, WindowKind::Recorder(Box::new(rec_state)));
                    return window::gain_focus(existing);
                }
                let settings = window::Settings {
                    size: Size::new(860.0, 640.0),
                    position: window::Position::Centered,
                    exit_on_close_request: false,
                    ..window::Settings::default()
                };
                let (win_id, open_task) = window::open(settings);
                self.recorder_window_id = Some(win_id);
                self.windows
                    .insert(win_id, WindowKind::Recorder(Box::new(rec_state)));
                open_task.discard()
            }
            Message::Recorder(win_id, rmsg) => {
                if self.recorder_window_id != Some(win_id) {
                    return Task::none();
                }
                let Some(WindowKind::Recorder(rv)) = self.windows.get_mut(&win_id) else {
                    return Task::none();
                };
                match rmsg {
                    RecorderMessage::TogglePlay => {
                        rv.toggle_play();
                        Task::none()
                    }
                    RecorderMessage::ScrubChanged(idx) => {
                        rv.playing = false;
                        if let Ok(img) =
                            ops::get_recording_frame(&self.state, idx, rv.apply_overlays)
                        {
                            rv.set_frame(idx, img);
                        }
                        Task::none()
                    }
                    RecorderMessage::TrimInChanged(idx) => {
                        rv.playing = false;
                        rv.in_idx = idx.min(rv.out_idx);
                        if let Ok(img) =
                            ops::get_recording_frame(&self.state, rv.in_idx, rv.apply_overlays)
                        {
                            rv.set_frame(rv.in_idx, img);
                        }
                        Task::none()
                    }
                    RecorderMessage::TrimOutChanged(idx) => {
                        rv.playing = false;
                        rv.out_idx = idx.max(rv.in_idx);
                        if let Ok(img) =
                            ops::get_recording_frame(&self.state, rv.out_idx, rv.apply_overlays)
                        {
                            rv.set_frame(rv.out_idx, img);
                        }
                        Task::none()
                    }
                    RecorderMessage::ToggleOverlays(en) => {
                        rv.apply_overlays = en;
                        if let Ok(img) = ops::get_recording_frame(&self.state, rv.current_idx, en) {
                            rv.set_frame(rv.current_idx, img);
                        }
                        Task::none()
                    }
                    RecorderMessage::ExportFormat(fmt) => {
                        if self.exporting_session.is_some() {
                            return Task::none();
                        }
                        let sid = rv.summary.session_id.clone();
                        rv.playing = false;
                        let ext = fmt.clone();
                        Task::perform(
                            async move {
                                rfd::AsyncFileDialog::new()
                                    .set_file_name(format!(
                                        "pxpaste-rec-{}.{ext}",
                                        chrono::Utc::now().timestamp_millis()
                                    ))
                                    .add_filter(ext.to_uppercase(), &[ext.as_str()])
                                    .save_file()
                                    .await
                                    .map(|h| h.path().to_path_buf())
                            },
                            move |p| Message::RecorderExportPicked(sid.clone(), fmt.clone(), p),
                        )
                    }
                }
            }
            Message::RecorderPlayTick => {
                let Some(wid) = self.recorder_window_id else {
                    return Task::none();
                };
                let Some(WindowKind::Recorder(rv)) = self.windows.get_mut(&wid) else {
                    return Task::none();
                };
                if !rv.playing || rv.pending_frame.is_some() {
                    return Task::none();
                }
                let next = rv.playback_index();
                if next == rv.current_idx {
                    return Task::none();
                }
                let sid = rv.summary.session_id.clone();
                rv.pending_frame = Some(next);
                let state = Arc::clone(&self.state);
                let overlays = rv.apply_overlays;
                // Decode off the UI thread. Keep one request in flight and retain the
                // current texture until a complete RGBA frame is available.
                Task::perform(
                    async move {
                        ops::get_recording_frame(&state, next, overlays)
                            .ok()
                            .map(|img| {
                                iced_image::Handle::from_rgba(img.width, img.height, img.pixels)
                            })
                    },
                    move |frame| Message::RecorderFrameReady(wid, sid.clone(), next, frame),
                )
            }
            Message::RecorderFrameReady(wid, sid, idx, frame) => {
                if let Some(WindowKind::Recorder(rv)) = self.windows.get_mut(&wid) {
                    if rv.summary.session_id == sid && rv.pending_frame == Some(idx) {
                        rv.pending_frame = None;
                        if rv.playing {
                            if let Some(ready) = frame {
                                rv.current_idx = idx;
                                rv.previous_frame = rv.frame_handle.replace(ready);
                            }
                        }
                    }
                }
                Task::none()
            }
            Message::RecorderExportPicked(sid, fmt, Some(path)) => {
                let Some(WindowKind::Recorder(rv)) = self
                    .recorder_window_id
                    .and_then(|id| self.windows.get_mut(&id))
                else {
                    return Task::none();
                };
                if self.exporting_session.is_some() || rv.summary.session_id != sid {
                    return Task::none();
                }
                let Some(rec) = self
                    .state
                    .completed_recording
                    .lock()
                    .clone()
                    .filter(|rec| rec.session_id == sid)
                else {
                    return Task::none();
                };
                let trim = rv.trim_range_ms();
                let overlays = rv.apply_overlays;
                let state = self.state.clone();
                rv.export_status = tr(&rv.language, "正在导出…", "Exporting…").into();
                self.exporting_session = Some(sid.clone());
                let (tx, rx) = iced::futures::channel::oneshot::channel();
                let dest = path.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(ops::export_recording(
                        &state,
                        &rec,
                        &fmt,
                        Some(trim),
                        &dest,
                        overlays,
                    ));
                });
                Task::perform(
                    async move {
                        rx.await
                            .unwrap_or_else(|_| Err("Export interrupted".into()))
                    },
                    move |res| Message::RecorderExportDone(sid.clone(), path.clone(), res),
                )
            }
            Message::RecorderExportPicked(_, _, None) => Task::none(),
            Message::RecorderExportDone(sid, path, res) => {
                self.exporting_session = None;
                if let Some(WindowKind::Recorder(rv)) = self
                    .recorder_window_id
                    .and_then(|id| self.windows.get_mut(&id))
                {
                    if rv.summary.session_id == sid {
                        rv.export_status = match res {
                            Ok(b) => format!(
                                "{} {:.1} KB → {}",
                                tr(&rv.language, "已导出", "Exported"),
                                b as f64 / 1024.0,
                                path.display()
                            ),
                            Err(e) => {
                                format!("{} {e}", tr(&rv.language, "导出失败", "Export failed"))
                            }
                        };
                    }
                }
                Task::none()
            }

            // Keyboard handling
            Message::KeyPressed {
                win_id,
                key,
                modifiers,
                repeat,
            } => {
                if !repeat && modifiers == keyboard::Modifiers::COMMAND {
                    if let keyboard::Key::Character(ch) = key.as_ref() {
                        let mac = cfg!(target_os = "macos");
                        let dashboard = self.dashboard_window_id == Some(win_id);
                        match ch {
                            "q" | "Q" if mac => return self.update(Message::Quit),
                            "w" | "W" if mac && dashboard => {
                                return self.update(Message::WindowCloseRequested(win_id))
                            }
                            "m" | "M" if mac && dashboard => return window::minimize(win_id, true),
                            _ => {}
                        }
                        if let Some(WindowKind::Pin(pin)) = self.windows.get(&win_id) {
                            let action = match ch {
                                "w" | "W" if mac => Some(PinMessage::ClosePin),
                                "c" | "C" => Some(PinMessage::CopyPin),
                                "s" | "S"
                                    if matches!(pin.pin.content, PinContent::Image { .. }) =>
                                {
                                    Some(PinMessage::SaveAs)
                                }
                                _ => None,
                            };
                            if let Some(action) = action {
                                return self.handle_pin_message(win_id, action);
                            }
                        }
                    }
                }
                if self.overlay_window_id.is_some() {
                    return self.handle_overlay_key(key, modifiers);
                }
                if self.dashboard_window_id == Some(win_id)
                    && matches!(self.windows.get(&win_id), Some(WindowKind::Dashboard(d)) if d.active_tab == DashboardTab::History && !d.showing_recently_deleted)
                {
                    return self.handle_history_key(win_id, key, modifiers, repeat);
                }
                if self.longshot_window_id == Some(win_id) && !repeat {
                    match key.as_ref() {
                        keyboard::Key::Named(keyboard::key::Named::Space) => {
                            let action = if self.auto_scrolling_longshot() == Some(win_id) {
                                LongshotMessage::StopAutoScroll
                            } else {
                                LongshotMessage::CaptureStep
                            };
                            return self.update(Message::Longshot(win_id, action));
                        }
                        keyboard::Key::Named(keyboard::key::Named::Escape) => {
                            return self.update(Message::Longshot(
                                win_id,
                                LongshotMessage::StopAutoScroll,
                            ));
                        }
                        _ => {}
                    }
                }
                if self.hovered_pin_window.is_some()
                    && matches!(
                        key.as_ref(),
                        keyboard::Key::Named(keyboard::key::Named::Escape)
                    )
                {
                    return self.update(Message::CloseHoveredPin);
                }
                Task::none()
            }

            Message::WindowCloseRequested(win_id) => {
                if Some(win_id) == self.dashboard_window_id {
                    self.stop_key_recording();
                }
                if self.recording_bar_id() == Some(win_id) {
                    return self.update(Message::StopRecordingNow);
                }
                self.clear_hovered_pin_if(win_id);
                let removed = self.windows.remove(&win_id);
                if self.overlay_window_id == Some(win_id) {
                    self.overlay_window_id = None;
                    if !self.committing {
                        if let Some(hwnd) = cancel_capture_session(&self.state) {
                            self.state.platform.restore_foreground_window(hwnd);
                        }
                    }
                } else if self.dock_window_id == Some(win_id) {
                    self.dock_window_id = None;
                } else if self.dashboard_window_id == Some(win_id) {
                    self.dashboard_window_id = None;
                } else if self.longshot_window_id == Some(win_id) {
                    ops::cancel_long_screenshot(&self.state);
                    return self.close_longshot_window();
                } else if self.recorder_window_id == Some(win_id) {
                    self.recorder_window_id = None;
                } else if let Some(WindowKind::Pin(pv)) = removed {
                    self.pin_windows.remove(&pv.pin.id);
                    let _ = ops::close_pin_record(&self.state, &pv.pin.id);
                    self.refresh_open_dashboard();
                }
                self.prune_unused_memory();
                // If system tray failed to initialize and no windows remain, exit cleanly instead of stranding a hidden process.
                if self.tray.is_none() && self.windows.is_empty() {
                    return iced::exit();
                }
                window::close(win_id)
            }

            Message::WindowClosed(win_id) => {
                if Some(win_id) == self.dashboard_window_id {
                    self.stop_key_recording();
                }
                if self.recording_bar_id() == Some(win_id) {
                    return self.update(Message::StopRecordingNow);
                }
                if let Some((id, region)) = self.recording_after_close {
                    if id == win_id {
                        self.recording_after_close = None;
                        return self.update(Message::StartRecordingRegion(region));
                    }
                }
                self.clear_hovered_pin_if(win_id);
                let removed = self.windows.remove(&win_id);
                if self.overlay_window_id == Some(win_id) {
                    self.overlay_window_id = None;
                    if !self.committing {
                        if let Some(hwnd) = cancel_capture_session(&self.state) {
                            self.state.platform.restore_foreground_window(hwnd);
                        }
                    }
                } else if self.dock_window_id == Some(win_id) {
                    self.dock_window_id = None;
                } else if self.dashboard_window_id == Some(win_id) {
                    self.dashboard_window_id = None;
                } else if self.longshot_window_id == Some(win_id) {
                    ops::cancel_long_screenshot(&self.state);
                    return self.close_longshot_window();
                } else if self.recorder_window_id == Some(win_id) {
                    self.recorder_window_id = None;
                } else if let Some(WindowKind::Pin(pv)) = removed {
                    self.pin_windows.remove(&pv.pin.id);
                    let _ = ops::close_pin_record(&self.state, &pv.pin.id);
                    self.refresh_open_dashboard();
                }
                self.prune_unused_memory();
                Task::none()
            }

            Message::ToggleLanguage => {
                let mut settings = self.state.settings.read().clone();
                settings.language = if normalize_language(&settings.language) == "en-US" {
                    "zh-CN".to_string()
                } else {
                    "en-US".to_string()
                };
                if let Ok(saved) = ops::save_settings(&self.state, settings) {
                    self.sync_tray_and_language(&saved);
                }
                Task::none()
            }

            Message::ToggleTheme => {
                let mut settings = self.state.settings.read().clone();
                settings.theme_mode = if is_light_mode(&settings.theme_mode) {
                    "dark".to_string()
                } else {
                    "light".to_string()
                };
                if let Ok(saved) = ops::save_settings(&self.state, settings) {
                    self.sync_theme_everywhere(&saved.theme_mode);
                }
                Task::none()
            }

            Message::Quit => {
                if self.recording_bar_id().is_some() {
                    let _ = ops::stop_recording(&self.state);
                }
                self.close_session_pins();
                iced::exit()
            }
        }
    }

    fn close_longshot_window(&mut self) -> Task<Message> {
        if let Some(wid) = self.longshot_window_id.take() {
            self.windows.remove(&wid);
            self.sync_context_escape();
            let outline = self
                .longshot_frame
                .take()
                .map_or_else(Task::none, capture_frame::CaptureFrame::close);
            return Task::batch([outline, window::close(wid)]);
        }
        Task::none()
    }

    fn capture_longshot_frame(&mut self, win_id: window::Id, settle: Duration) -> Task<Message> {
        let Some(WindowKind::Longshot(ls)) = self.windows.get_mut(&win_id) else {
            return Task::none();
        };
        if ls.step_in_flight || ls.saving {
            return Task::none();
        }
        ls.step_in_flight = true;
        let session_id = ls.session_id;
        let state = Arc::clone(&self.state);
        Task::perform(
            async move {
                let (tx, rx) = iced::futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    if !settle.is_zero() {
                        std::thread::sleep(settle);
                    }
                    let _ = tx.send(ops::capture_long_screenshot_step(&state, session_id));
                });
                rx.await
                    .unwrap_or_else(|_| Err("longshot step aborted".into()))
            },
            move |result| Message::LongshotStepFinished(win_id, result),
        )
    }

    fn handle_history_key(
        &mut self,
        win_id: window::Id,
        key: keyboard::Key,
        modifiers: keyboard::Modifiers,
        repeat: bool,
    ) -> Task<Message> {
        use keyboard::key::Named;
        let Some(WindowKind::Dashboard(dashboard)) = self.windows.get_mut(&win_id) else {
            return Task::none();
        };
        match key.as_ref() {
            keyboard::Key::Named(Named::ArrowUp | Named::ArrowDown) if modifiers.is_empty() => {
                let page = dashboard.history_page;
                dashboard.move_history_selection(matches!(
                    key.as_ref(),
                    keyboard::Key::Named(Named::ArrowDown)
                ));
                let refresh = page != dashboard.history_page;
                let fraction = dashboard.history_scroll_fraction();
                if refresh {
                    self.refresh_history_thumbs(win_id);
                }
                scroll_history_to(fraction)
            }
            keyboard::Key::Named(Named::Enter) if !repeat && modifiers.is_empty() => {
                let doc = dashboard
                    .selected_history_entry()
                    .map(|h| h.document_id.clone());
                doc.map_or_else(Task::none, |did| {
                    self.handle_dashboard_message(win_id, DashboardMessage::CopyDoc(did))
                })
            }
            keyboard::Key::Character("c" | "C") if !repeat && modifiers.command() => {
                let doc = dashboard
                    .selected_history_entry()
                    .map(|h| h.document_id.clone());
                doc.map_or_else(Task::none, |did| {
                    self.handle_dashboard_message(win_id, DashboardMessage::CopyDoc(did))
                })
            }
            _ => Task::none(),
        }
    }

    fn handle_overlay_key(
        &mut self,
        key: keyboard::Key,
        modifiers: keyboard::Modifiers,
    ) -> Task<Message> {
        if matches!(
            key.as_ref(),
            keyboard::Key::Named(keyboard::key::Named::Escape)
        ) {
            if let Some(ov) = self.active_overlay_mut().filter(|ov| ov.picking) {
                ov.picking = false;
                return Task::none();
            }
        }
        let inline_open = self
            .active_overlay()
            .map(|ov| ov.inline_prompt.is_some())
            .unwrap_or(false);
        if matches!(
            key.as_ref(),
            keyboard::Key::Named(keyboard::key::Named::Escape)
        ) {
            if let Some(ov) = self.active_overlay_mut() {
                if ov.edit.is_some() {
                    ov.finish_edit(false);
                    return Task::none();
                }
            }
        }
        if inline_open {
            if matches!(
                key.as_ref(),
                keyboard::Key::Named(keyboard::key::Named::Escape)
            ) {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(false);
                    ov.inline_prompt = None;
                }
            }
            return Task::none();
        }

        let has_selection = self
            .active_overlay()
            .and_then(|ov| ov.effective_selection_bounds())
            .is_some();

        match key.as_ref() {
            keyboard::Key::Named(keyboard::key::Named::Escape) => {
                self.update(Message::CancelCapture)
            }
            keyboard::Key::Named(keyboard::key::Named::Shift) => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.color_as_rgb = !ov.color_as_rgb;
                }
                Task::none()
            }
            keyboard::Key::Named(keyboard::key::Named::Tab) if !has_selection => {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.control_snap_enabled = !ov.control_snap_enabled;
                    ov.snapped_control_rect = None;
                }
                Task::none()
            }
            keyboard::Key::Named(keyboard::key::Named::Enter) => {
                if let Some(ov) = self.active_overlay_mut() {
                    if ov.active_tool == OverlayTool::Polygon
                        && !ov.polygon_closed
                        && ov.polygon_points.len() >= 3
                    {
                        ov.polygon_closed = true;
                        ov.recompute_polygon_selection();
                        ov.active_tool = OverlayTool::Select;
                        return Task::none();
                    }
                }
                if has_selection {
                    self.dispatch_commit(CommitAction::Copy, None)
                } else {
                    Task::none()
                }
            }
            keyboard::Key::Character("c") | keyboard::Key::Character("C")
                if modifiers.command() && has_selection =>
            {
                self.dispatch_commit(CommitAction::Copy, None)
            }
            keyboard::Key::Character("c") | keyboard::Key::Character("C")
                if !modifiers.command() && !has_selection =>
            {
                if let Some(color_str) = self
                    .active_overlay()
                    .and_then(|ov| ov.sampled_color_string())
                {
                    if let Err(err) = self.state.platform.clipboard_write_text(&color_str) {
                        warn!(error = %err, "failed to copy sampled color");
                        return Task::none();
                    }
                    if let Some(ov) = self.active_overlay_mut() {
                        let msg = if ov.is_en() {
                            format!("Copied {color_str}")
                        } else {
                            format!("已复制 {color_str}")
                        };
                        ov.copied_color_feedback = Some((msg, Instant::now()));
                    }
                }
                Task::none()
            }
            keyboard::Key::Character("p") | keyboard::Key::Character("P")
                if !modifiers.command() && !has_selection =>
            {
                if let Some(pt) = self.active_overlay().and_then(|ov| ov.cursor_logical) {
                    if let Some(c) = self.active_overlay().and_then(|ov| {
                        pxpaste_core::geometry::sample_pixel_at_logical_point(
                            &ov.session.snapshots,
                            pt,
                        )
                    }) {
                        let cancel_t = self.update(Message::CancelCapture);
                        if let Ok(pin) = ops::pin_color(&self.state, c.r, c.g, c.b) {
                            let open_t = self.open_pin_window(pin);
                            self.refresh_open_dashboard();
                            return Task::batch([cancel_t, open_t]);
                        }
                        return cancel_t;
                    }
                }
                Task::none()
            }
            keyboard::Key::Character("s") | keyboard::Key::Character("S")
                if modifiers.command() && has_selection =>
            {
                self.update(Message::RequestOverlaySaveAs)
            }
            keyboard::Key::Character("t") | keyboard::Key::Character("T")
                if !modifiers.command() && has_selection =>
            {
                self.dispatch_commit(CommitAction::Pin, None)
            }
            keyboard::Key::Character("r") | keyboard::Key::Character("R")
                if !modifiers.command() && !has_selection =>
            {
                let hist = self.state.storage.lock().list_region_history(1);
                if let Ok(hist) = hist {
                    if let Some(entry) = hist.first() {
                        if let Some(ov) = self.active_overlay_mut() {
                            ov.selection = Some(entry.bounds);
                            ov.start_point =
                                PointF64::new(entry.bounds.x + 1.0, entry.bounds.y + 1.0);
                        }
                    }
                }
                Task::none()
            }
            keyboard::Key::Character("z") | keyboard::Key::Character("Z")
                if modifiers.command() =>
            {
                if let Some(ov) = self.active_overlay_mut() {
                    if modifiers.shift() {
                        ov.finish_edit(false);
                        ov.annotations.redo();
                    } else {
                        ov.finish_edit(true);
                        ov.annotations.undo();
                    }
                }
                Task::none()
            }
            keyboard::Key::Character("y") | keyboard::Key::Character("Y")
                if modifiers.command() =>
            {
                if let Some(ov) = self.active_overlay_mut() {
                    ov.finish_edit(false);
                    ov.annotations.redo();
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn view(&self, window_id: window::Id) -> Element<'_, Message> {
        if let Some(color) = self
            .recording_frame
            .iter()
            .chain(&self.longshot_frame)
            .find_map(|frame| frame.color(window_id))
        {
            return container(Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(color.into()),
                    ..Default::default()
                })
                .into();
        }
        let lang = self.state.settings.read().language.clone();
        match self.windows.get(&window_id) {
            Some(WindowKind::Overlay(ov)) => {
                view_overlay(ov).map(move |m| Message::Overlay(window_id, m))
            }
            Some(WindowKind::Pin(pv)) => view_pin(pv).map(move |m| Message::Pin(window_id, m)),
            Some(WindowKind::RecordingBar(start)) => {
                use iced::widget::{button, mouse_area, row, text};
                let seconds = start.elapsed().as_secs();
                let label = format!(
                    "{:02}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                );
                container(
                    row![
                        mouse_area(
                            container(
                                row![
                                    text("● REC")
                                        .size(12)
                                        .color(iced::Color::from_rgb8(255, 85, 95)),
                                    text(label).size(14).color(iced::Color::WHITE)
                                ]
                                .spacing(8)
                                .align_y(iced::Alignment::Center)
                            )
                            .center_y(40)
                        )
                        .on_press(Message::DragRecordingBar(window_id)),
                        button(text(tr(&lang, "■ 停止", "■ Stop")).size(13))
                            .style(button::danger)
                            .on_press(Message::StopRecordingNow),
                    ]
                    .spacing(10)
                    .align_y(iced::Alignment::Center),
                )
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .style(|_| container::Style {
                    background: Some(iced::Background::Color(iced::Color::from_rgb8(25, 30, 41))),
                    ..Default::default()
                })
                .into()
            }
            Some(WindowKind::Dock) => {
                // Borrow `&str` cleanly via `lang`
                let lang_static = if normalize_language(&lang) == "en-US" {
                    "en-US"
                } else {
                    "zh-CN"
                };
                view_dock(lang_static).map(move |m| Message::Dock(window_id, m))
            }
            Some(WindowKind::Dashboard(d)) => {
                view_dashboard(d, self.recording_key, &self.update_status)
                    .map(move |m| Message::Dashboard(window_id, m))
            }
            Some(WindowKind::Longshot(ls)) => {
                view_longshot(ls).map(move |m| Message::Longshot(window_id, m))
            }
            Some(WindowKind::Recorder(rv)) => {
                view_recorder(rv).map(move |m| Message::Recorder(window_id, m))
            }
            None => container(Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        }
    }
}

fn build_overlay_window_settings(
    virtual_bounds: LogicalRect,
    _phys_bounds: PhysicalRect,
) -> window::Settings {
    #[cfg(target_os = "windows")]
    let platform_specific = window::settings::PlatformSpecific {
        drag_and_drop: false,
        skip_taskbar: true,
        undecorated_shadow: false,
        corner_preference: window::settings::platform::CornerPreference::DoNotRound,
    };

    #[cfg(not(target_os = "windows"))]
    let platform_specific = window::settings::PlatformSpecific::default();

    window::Settings {
        size: Size::new(
            virtual_bounds.width.max(1.0) as f32,
            virtual_bounds.height.max(1.0) as f32,
        ),
        position: window::Position::Specific(Point::new(
            virtual_bounds.x as f32,
            virtual_bounds.y as f32,
        )),
        visible: true,
        resizable: false,
        decorations: false,
        transparent: false,
        level: window::Level::AlwaysOnTop,
        exit_on_close_request: false,
        platform_specific,
        ..window::Settings::default()
    }
}

fn native_signal_stream() -> impl iced::futures::Stream<Item = NativeSignal> {
    iced::stream::channel(64, |mut output: mpsc::Sender<NativeSignal>| async move {
        if let Some(mut rx) = take_signal_receiver() {
            while let Some(sig) = rx.next().await {
                let _ = output.try_send(sig);
            }
        }
        std::future::pending::<()>().await;
    })
}

// One bounded stream per source. Dropping the last pin disconnects its worker.
fn live_frames(source: &ops::LiveSource) -> mpsc::Receiver<Message> {
    let source = *source;
    let (mut tx, rx) = mpsc::channel(0);
    std::thread::spawn(move || {
        let backend = pxpaste_platform::create_platform_backend();
        let interval = Duration::from_secs_f64(1.0 / f64::from(source.fps));
        let mut previous = None;
        let mut idle = 0u8;
        while !tx.is_closed() {
            let start = Instant::now();
            match source.capture(backend.as_ref()) {
                Ok(Some(img)) => {
                    let same = pins::same_frame(previous.as_ref(), &img);
                    if same || pins::is_frame_all_black(&img.pixels) {
                        idle = idle.saturating_add(1);
                    } else {
                        idle = 0;
                        let handle =
                            iced_image::Handle::from_rgba(img.width, img.height, img.pixels);
                        if tx
                            .try_send(Message::LiveFrame(source, Some(handle.clone())))
                            .is_ok()
                        {
                            previous = Some(handle);
                        }
                    }
                }
                Ok(None) => {
                    if tx.try_send(Message::LiveFrame(source, None)).is_ok() {
                        break;
                    }
                }
                Err(_) => {
                    idle = idle.saturating_add(1);
                }
            }
            let delay = if idle >= 8 {
                interval.max(Duration::from_millis(200))
            } else {
                interval
            };
            std::thread::sleep(delay.saturating_sub(start.elapsed()));
        }
    });
    rx
}

async fn background_update<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.await
        .unwrap_or_else(|_| Err("Update interrupted".into()))
}

async fn studio_background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.await
        .unwrap_or_else(|_| Err("Worker was interrupted.".into()))
}

async fn scan_barcodes_in_background(
    scan: impl FnOnce() -> Result<Vec<DecodedBarcode>, String> + Send + 'static,
) -> Result<Vec<DecodedBarcode>, String> {
    let (tx, rx) = iced::futures::channel::oneshot::channel();
    std::thread::spawn(move || {
        let _ = tx.send(scan());
    });
    rx.await
        .unwrap_or_else(|_| Err("barcode scan was interrupted".into()))
}

fn main() -> iced::Result {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "pxpaste {}\n\
             Usage:\n  \
               pxpaste [--capture | --pin-clipboard | --dashboard] [--data-dir <PATH>]\n  \
               pxpaste --ocr <PNG_PATH> [LANG]\n  \
               pxpaste --decode-barcode <IMAGE_PATH>",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    if run_headless_cli_if_requested(&args) {
        return Ok(());
    }

    #[cfg(target_os = "windows")]
    let _instance_guard = match single_instance::InstanceGuard::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => return Ok(()),
        Err(err) => {
            eprintln!("PxPaste could not check for another running instance: {err}");
            std::process::exit(1);
        }
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let opts = parse_startup_options(&args);
    iced::daemon(
        move || DesktopApp::boot(opts.clone()),
        DesktopApp::update,
        DesktopApp::view,
    )
    .title(DesktopApp::title)
    .theme(DesktopApp::theme)
    .subscription(DesktopApp::subscription)
    .run()
}
