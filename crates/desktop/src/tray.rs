use std::sync::OnceLock;

use iced::futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use parking_lot::Mutex;
use pxpaste_core::settings::{normalize_language, AppSettings};
use tracing::warn;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::hotkeys::parse_hotkey;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeSignal {
    TrayCapture,
    TrayCaptureAndCopy,
    TrayPinClipboard,
    TrayRestoreLastClosed,
    TrayToggleGroupPins,
    TrayToggleDock,
    TrayToggleTheme,
    TrayToggleLanguage,
    TrayOpenDashboard,
    TrayQuit,
    HotkeyPressed(u32),
}

struct SignalBus {
    tx: UnboundedSender<NativeSignal>,
    rx: Mutex<Option<UnboundedReceiver<NativeSignal>>>,
}

static SIGNAL_BUS: OnceLock<SignalBus> = OnceLock::new();

fn bus() -> &'static SignalBus {
    SIGNAL_BUS.get_or_init(|| {
        let (tx, rx) = mpsc::unbounded();
        SignalBus {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

pub fn take_signal_receiver() -> Option<UnboundedReceiver<NativeSignal>> {
    bus().rx.lock().take()
}

pub fn emit_signal(signal: NativeSignal) {
    let _ = bus().tx.unbounded_send(signal);
}

const ID_CAPTURE: &str = "tray_capture";
const ID_CAPTURE_COPY: &str = "tray_capture_copy";
const ID_PIN_CLIP: &str = "tray_pin_clipboard";
const ID_RESTORE_PIN: &str = "tray_restore_pin";
const ID_TOGGLE_PINS: &str = "tray_toggle_pins";
const ID_TOGGLE_DOCK: &str = "tray_toggle_dock";
const ID_TOGGLE_THEME: &str = "tray_toggle_theme";
const ID_TOGGLE_LANG: &str = "tray_toggle_lang";
const ID_OPEN_DASHBOARD: &str = "tray_open_dashboard";
const ID_QUIT: &str = "tray_quit";

struct TrayText {
    capture: &'static str,
    capture_copy: &'static str,
    pin_clip: &'static str,
    restore_pin: &'static str,
    toggle_pins: &'static str,
    toggle_dock: &'static str,
    toggle_theme: &'static str,
    switch_lang: &'static str,
    open_main: &'static str,
    quit: &'static str,
    tooltip: &'static str,
}

fn tray_text(lang: &str) -> TrayText {
    if normalize_language(lang) == "en-US" {
        TrayText {
            capture: "Capture Region",
            capture_copy: "Capture && Copy",
            pin_clip: "Pin from Clipboard",
            restore_pin: "Restore Last Closed Pin",
            toggle_pins: "Show / Hide Group Pins",
            toggle_dock: "Show / Hide Floating Dock",
            toggle_theme: "Toggle Light / Dark Theme",
            switch_lang: "Language: 简体中文",
            open_main: "Open PxPaste",
            quit: "Quit PxPaste",
            tooltip: "PxPaste — Screenshot, OCR & Pin",
        }
    } else {
        TrayText {
            capture: "区域截图",
            capture_copy: "截图并复制",
            pin_clip: "剪贴板贴图",
            restore_pin: "恢复上次关闭的贴图",
            toggle_pins: "显示 / 隐藏分组贴图",
            toggle_dock: "显示 / 隐藏悬浮工具栏",
            toggle_theme: "切换日间 / 夜间模式",
            switch_lang: "切换语言: English",
            open_main: "打开主面板",
            quit: "退出 PxPaste",
            tooltip: "PxPaste — 截图、OCR 与桌面贴图",
        }
    }
}

fn build_menu(settings: &AppSettings) -> Result<Menu, String> {
    let txt = tray_text(&settings.language);
    let shortcuts = &settings.shortcuts;
    let menu = Menu::new();
    let shortcut_item = |id, label: &str, shortcut: &str| {
        let shortcut = shortcut.trim();
        let text = if parse_hotkey(shortcut).is_ok() {
            format!("{label} ({shortcut})")
        } else {
            label.to_owned()
        };
        MenuItem::with_id(MenuId::new(id), text, true, None)
    };
    let capture = shortcut_item(ID_CAPTURE, txt.capture, &shortcuts.capture);
    let capture_copy = shortcut_item(
        ID_CAPTURE_COPY,
        txt.capture_copy,
        &shortcuts.capture_and_copy,
    );
    let pin_clip = shortcut_item(ID_PIN_CLIP, txt.pin_clip, &shortcuts.pin_clipboard);
    let restore_pin = shortcut_item(
        ID_RESTORE_PIN,
        txt.restore_pin,
        &shortcuts.restore_last_closed,
    );
    let toggle_pins = shortcut_item(
        ID_TOGGLE_PINS,
        txt.toggle_pins,
        &shortcuts.toggle_pins_visibility,
    );
    let toggle_dock = MenuItem::with_id(MenuId::new(ID_TOGGLE_DOCK), txt.toggle_dock, true, None);
    let sep1 = PredefinedMenuItem::separator();
    let toggle_theme =
        MenuItem::with_id(MenuId::new(ID_TOGGLE_THEME), txt.toggle_theme, true, None);
    let toggle_lang = MenuItem::with_id(MenuId::new(ID_TOGGLE_LANG), txt.switch_lang, true, None);
    let open_main = MenuItem::with_id(MenuId::new(ID_OPEN_DASHBOARD), txt.open_main, true, None);
    let sep2 = PredefinedMenuItem::separator();
    let quit = MenuItem::with_id(MenuId::new(ID_QUIT), txt.quit, true, None);

    menu.append_items(&[
        &capture,
        &capture_copy,
        &pin_clip,
        &restore_pin,
        &toggle_pins,
        &toggle_dock,
        &sep1,
        &toggle_theme,
        &toggle_lang,
        &open_main,
        &sep2,
        &quit,
    ])
    .map_err(|e| format!("failed to populate tray menu: {e}"))?;
    Ok(menu)
}

fn load_tray_icon(copied: bool) -> Result<Icon, String> {
    const ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/32x32.png");
    let mut decoded = image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png)
        .map_err(|e| format!("decode tray icon png: {e}"))?
        .to_rgba8();
    let (w, h) = decoded.dimensions();
    if copied && w == 32 && h == 32 {
        // A small badge in the notification area acknowledges copying without
        // opening a window, taking focus, or delaying the user's next paste.
        for y in 15..32 {
            for x in 15..32 {
                let dx = x as i32 - 23;
                let dy = y as i32 - 23;
                if dx * dx + dy * dy <= 64 {
                    decoded.put_pixel(x, y, image::Rgba([4, 120, 87, 255]));
                }
            }
        }
        for (x, y) in [
            (19, 23),
            (20, 24),
            (21, 25),
            (22, 26),
            (23, 25),
            (24, 24),
            (25, 23),
            (26, 22),
            (27, 21),
        ] {
            decoded.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
            decoded.put_pixel(x, y + 1, image::Rgba([255, 255, 255, 255]));
        }
    }
    Icon::from_rgba(decoded.into_raw(), w, h).map_err(|e| format!("Icon::from_rgba: {e}"))
}

pub struct NativeTray {
    tray: TrayIcon,
}

impl NativeTray {
    /// Initializes the OS system tray icon on the main UI thread.
    pub fn new(settings: &AppSettings) -> Result<Self, String> {
        let menu = build_menu(settings)?;
        let icon = load_tray_icon(false)?;
        let txt = tray_text(&settings.language);

        MenuEvent::set_event_handler(Some(|ev: MenuEvent| match ev.id.0.as_str() {
            ID_CAPTURE => emit_signal(NativeSignal::TrayCapture),
            ID_CAPTURE_COPY => emit_signal(NativeSignal::TrayCaptureAndCopy),
            ID_PIN_CLIP => emit_signal(NativeSignal::TrayPinClipboard),
            ID_RESTORE_PIN => emit_signal(NativeSignal::TrayRestoreLastClosed),
            ID_TOGGLE_PINS => emit_signal(NativeSignal::TrayToggleGroupPins),
            ID_TOGGLE_DOCK => emit_signal(NativeSignal::TrayToggleDock),
            ID_TOGGLE_THEME => emit_signal(NativeSignal::TrayToggleTheme),
            ID_TOGGLE_LANG => emit_signal(NativeSignal::TrayToggleLanguage),
            ID_OPEN_DASHBOARD => emit_signal(NativeSignal::TrayOpenDashboard),
            ID_QUIT => emit_signal(NativeSignal::TrayQuit),
            _ => {}
        }));

        TrayIconEvent::set_event_handler(Some(|ev: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                emit_signal(NativeSignal::TrayOpenDashboard);
            }
        }));

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip(txt.tooltip)
            .with_icon(icon)
            .build()
            .map_err(|e| format!("TrayIconBuilder::build failed: {e}"))?;

        Ok(Self { tray })
    }

    pub fn set_capture_copy_feedback(&self, copied: bool) {
        if let Err(err) = load_tray_icon(copied).and_then(|icon| {
            self.tray
                .set_icon(Some(icon))
                .map_err(|err| err.to_string())
        }) {
            warn!(error = %err, "failed to update the tray copy indicator");
        }
    }

    pub fn refresh(&self, settings: &AppSettings) {
        let txt = tray_text(&settings.language);
        match build_menu(settings) {
            Ok(menu) => self.tray.set_menu(Some(Box::new(menu))),
            Err(err) => warn!(error = %err, "failed to rebuild tray menu"),
        }
        let _ = self.tray.set_tooltip(Some(txt.tooltip));
    }
}
