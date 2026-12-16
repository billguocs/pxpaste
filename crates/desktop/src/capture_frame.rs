use iced::{window, Color, Point, Size, Task};
use pxpaste_app::state::AppState;
use pxpaste_core::geometry::LogicalRect;
#[cfg(windows)]
use raw_window_handle::RawWindowHandle;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::Message;

const THICKNESS: f64 = 3.0;

// Four thin surfaces keep the captured area free of a full-size overlay or GPU texture.
pub struct CaptureFrame {
    ids: [window::Id; 4],
    region: LogicalRect,
    screen: LogicalRect,
    started: Option<Instant>,
    target: Option<u64>,
    last_track: Instant,
}

fn edges(r: LogicalRect, screen: LogicalRect) -> [LogicalRect; 4] {
    let t = THICKNESS;
    let mut left = r.x - t;
    let mut top = r.y - t;
    let mut right = r.right();
    let mut bottom = r.bottom();
    if r.x >= screen.x {
        left = left.max(screen.x);
    }
    if r.y >= screen.y {
        top = top.max(screen.y);
    }
    if r.right() <= screen.right() {
        right = right.min(screen.right() - t);
    }
    if r.bottom() <= screen.bottom() {
        bottom = bottom.min(screen.bottom() - t);
    }
    let w = (right - left + t).max(t);
    let h = (bottom - top + t).max(t);
    [
        LogicalRect::new(left, top, w, t),
        LogicalRect::new(left, bottom, w, t),
        LogicalRect::new(left, top, t, h),
        LogicalRect::new(right, top, t, h),
    ]
}

impl CaptureFrame {
    pub fn open(
        state: &Arc<AppState>,
        region: LogicalRect,
        screen: LogicalRect,
        started: Option<Instant>,
        target: Option<u64>,
    ) -> (Self, Task<Message>) {
        let mut tasks = Vec::new();
        let ids = edges(region, screen).map(|rect| {
            let (id, open) = window::open(window::Settings {
                size: Size::new(rect.width as f32, rect.height as f32),
                position: window::Position::Specific(Point::new(rect.x as f32, rect.y as f32)),
                decorations: false,
                visible: !cfg!(windows),
                resizable: false,
                closeable: false,
                minimizable: false,
                level: window::Level::AlwaysOnTop,
                exit_on_close_request: false,
                #[cfg(windows)]
                platform_specific: window::settings::PlatformSpecific {
                    skip_taskbar: true,
                    corner_preference: window::settings::platform::CornerPreference::DoNotRound,
                    ..Default::default()
                },
                ..Default::default()
            });
            let state = Arc::clone(state);
            tasks.push(open.then(move |id| {
                window::enable_mouse_passthrough(id).chain(place(&state, id, rect, true))
            }));
            id
        });
        (
            Self {
                ids,
                region,
                screen,
                started,
                target,
                last_track: Instant::now(),
            },
            Task::batch(tasks),
        )
    }

    pub fn color(&self, id: window::Id) -> Option<Color> {
        if !self.ids.contains(&id) {
            return None;
        }
        Some(match self.started {
            None => crate::overlay::SELECTION_COLOR,
            Some(start) => {
                let wave =
                    (start.elapsed().as_secs_f32() * std::f32::consts::TAU / 1.6).cos() * 0.5 + 0.5;
                Color::from_rgb(0.72 + 0.28 * wave, 0.05 + 0.22 * wave, 0.09 + 0.20 * wave)
            }
        })
    }

    pub fn track(&mut self, state: &Arc<AppState>) -> Task<Message> {
        let Some(target) = self.target else {
            return Task::none();
        };
        if self.last_track.elapsed() < Duration::from_millis(150) {
            return Task::none();
        }
        self.last_track = Instant::now();
        let Some(region) = state.platform.recording_window_bounds(target) else {
            return Task::none();
        };
        if self.region == region || region.is_empty() {
            return Task::none();
        }
        self.region = region;
        Task::batch(
            self.ids
                .into_iter()
                .zip(edges(region, self.screen))
                .map(|(id, r)| place(state, id, r, false)),
        )
    }

    pub fn close(self) -> Task<Message> {
        Task::batch(self.ids.map(window::close))
    }
}

#[cfg(windows)]
fn place(state: &Arc<AppState>, id: window::Id, rect: LogicalRect, initial: bool) -> Task<Message> {
    let state = Arc::clone(state);
    window::run(id, move |win| {
        if let Ok(handle) = win.window_handle() {
            if let RawWindowHandle::Win32(native) = handle.as_raw() {
                let hwnd = native.hwnd.get();
                if initial {
                    let _ = state.platform.set_window_click_through(hwnd, true);
                    let _ = state.platform.set_window_opacity(hwnd, 1.0);
                    state.platform.exclude_recording_controls(hwnd);
                }
                state.platform.position_capture_edge(hwnd, rect);
            }
        }
    })
    .discard()
}
#[cfg(not(windows))]
fn place(_: &Arc<AppState>, id: window::Id, r: LogicalRect, initial: bool) -> Task<Message> {
    if initial {
        #[cfg(target_os = "macos")]
        return configure_mac(id);
        #[cfg(not(target_os = "macos"))]
        return Task::none();
    }
    Task::batch([
        window::move_to(id, Point::new(r.x as f32, r.y as f32)),
        window::resize(id, Size::new(r.width as f32, r.height as f32)),
    ])
}

#[cfg(target_os = "macos")]
pub fn configure_mac(id: window::Id) -> Task<Message> {
    window::run(id, |win| {
        if let Ok(handle) = win.window_handle() {
            if let raw_window_handle::RawWindowHandle::AppKit(native) = handle.as_raw() {
                // window::run holds a valid NSView on the AppKit thread for this callback.
                let view = unsafe { native.ns_view.cast::<objc2_app_kit::NSView>().as_ref() };
                if let Some(window) = view.window() {
                    window.setSharingType(objc2_app_kit::NSWindowSharingType::None);
                    window.setHasShadow(false);
                }
            }
        }
    })
    .discard()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edges_clear_capture_and_stay_visible_at_screen_limits() {
        let screen = LogicalRect::new(-1200.0, 0.0, 1200.0, 800.0);
        let region = LogicalRect::new(-1000.0, 50.0, 340.0, 210.0);
        for edge in edges(region, screen) {
            assert!(edge.intersect(&region).is_none());
        }
        for edge in edges(screen, screen) {
            assert_eq!(edge.intersect(&screen), Some(edge));
        }
    }
}
