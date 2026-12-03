use std::collections::HashMap;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use pxpaste_core::settings::ShortcutSettings;
use tracing::{info, warn};

use crate::tray::{emit_signal, NativeSignal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    Capture,
    CaptureAndCopy,
    PinClipboard,
    RestoreLastClosed,
    TogglePinsVisibility,
    CloseHoveredPin,
}

pub struct NativeHotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    id_to_action: HashMap<u32, HotkeyAction>,
    pin_esc_hotkey: Option<HotKey>,
}

impl NativeHotkeys {
    /// Initializes the OS global hotkey manager on the main UI thread.
    pub fn new(shortcuts: &ShortcutSettings) -> Result<Self, String> {
        let manager =
            GlobalHotKeyManager::new().map_err(|e| format!("GlobalHotKeyManager::new: {e}"))?;

        GlobalHotKeyEvent::set_event_handler(Some(|ev: GlobalHotKeyEvent| {
            if ev.state == HotKeyState::Pressed {
                emit_signal(NativeSignal::HotkeyPressed(ev.id));
            }
        }));

        let mut this = Self {
            manager,
            registered: Vec::new(),
            id_to_action: HashMap::new(),
            pin_esc_hotkey: None,
        };
        this.apply_shortcuts(shortcuts);
        Ok(this)
    }

    /// Dynamically registers/unregisters `Esc` ONLY while the pointer is hovering a Pin window,
    /// allowing instant hover+Esc dismissal even when another OS app holds focus, while leaving
    /// `Esc` completely untouched everywhere else when not hovering a Pin.
    pub fn set_pin_escape_active(&mut self, active: bool) {
        if active {
            if self.pin_esc_hotkey.is_some() {
                return;
            }
            let hk = HotKey::new(None, Code::Escape);
            if self.manager.register(hk).is_ok() {
                self.id_to_action
                    .insert(hk.id(), HotkeyAction::CloseHoveredPin);
                self.pin_esc_hotkey = Some(hk);
            }
        } else if let Some(hk) = self.pin_esc_hotkey.take() {
            let _ = self.manager.unregister(hk);
            self.id_to_action.remove(&hk.id());
        }
    }

    pub fn apply_shortcuts(&mut self, shortcuts: &ShortcutSettings) {
        if !self.registered.is_empty() {
            let _ = self.manager.unregister_all(&self.registered);
            self.registered.clear();
            let esc_id = self.pin_esc_hotkey.map(|h| h.id());
            self.id_to_action.retain(|id, _| Some(*id) == esc_id);
        }

        let bindings = [
            (HotkeyAction::Capture, shortcuts.capture.as_str()),
            (
                HotkeyAction::CaptureAndCopy,
                shortcuts.capture_and_copy.as_str(),
            ),
            (HotkeyAction::PinClipboard, shortcuts.pin_clipboard.as_str()),
            (
                HotkeyAction::RestoreLastClosed,
                shortcuts.restore_last_closed.as_str(),
            ),
            (
                HotkeyAction::TogglePinsVisibility,
                shortcuts.toggle_pins_visibility.as_str(),
            ),
        ];

        for (action, raw) in bindings {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_hotkey(trimmed) {
                Ok(hk) => match self.manager.register(hk) {
                    Ok(()) => {
                        info!(
                            shortcut = trimmed,
                            ?action,
                            id = hk.id(),
                            "registered Iced global hotkey"
                        );
                        self.id_to_action.insert(hk.id(), action);
                        self.registered.push(hk);
                    }
                    Err(err) => {
                        warn!(shortcut = trimmed, ?action, error = %err, "failed to register global hotkey");
                    }
                },
                Err(err) => {
                    warn!(shortcut = trimmed, ?action, error = %err, "invalid shortcut string");
                }
            }
        }
    }

    pub fn action_for_id(&self, id: u32) -> Option<HotkeyAction> {
        self.id_to_action.get(&id).copied()
    }
}

pub fn parse_hotkey(spec: &str) -> Result<HotKey, String> {
    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for token in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        match token.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "shift" => mods |= Modifiers::SHIFT,
            "alt" | "option" => mods |= Modifiers::ALT,
            "cmd" | "command" | "super" | "meta" | "win" => mods |= Modifiers::SUPER,
            other => {
                let code = parse_code(other)
                    .ok_or_else(|| format!("unsupported key token '{token}' in '{spec}'"))?;
                key_code = Some(code);
            }
        }
    }

    let code = key_code.ok_or_else(|| format!("missing primary key in shortcut '{spec}'"))?;
    let mods_opt = (!mods.is_empty()).then_some(mods);
    Ok(HotKey::new(mods_opt, code))
}

fn parse_code(token: &str) -> Option<Code> {
    match token {
        "0" => Some(Code::Digit0),
        "1" => Some(Code::Digit1),
        "2" => Some(Code::Digit2),
        "3" => Some(Code::Digit3),
        "4" => Some(Code::Digit4),
        "5" => Some(Code::Digit5),
        "6" => Some(Code::Digit6),
        "7" => Some(Code::Digit7),
        "8" => Some(Code::Digit8),
        "9" => Some(Code::Digit9),
        "a" => Some(Code::KeyA),
        "b" => Some(Code::KeyB),
        "c" => Some(Code::KeyC),
        "d" => Some(Code::KeyD),
        "e" => Some(Code::KeyE),
        "f" => Some(Code::KeyF),
        "g" => Some(Code::KeyG),
        "h" => Some(Code::KeyH),
        "i" => Some(Code::KeyI),
        "j" => Some(Code::KeyJ),
        "k" => Some(Code::KeyK),
        "l" => Some(Code::KeyL),
        "m" => Some(Code::KeyM),
        "n" => Some(Code::KeyN),
        "o" => Some(Code::KeyO),
        "p" => Some(Code::KeyP),
        "q" => Some(Code::KeyQ),
        "r" => Some(Code::KeyR),
        "s" => Some(Code::KeyS),
        "t" => Some(Code::KeyT),
        "u" => Some(Code::KeyU),
        "v" => Some(Code::KeyV),
        "w" => Some(Code::KeyW),
        "x" => Some(Code::KeyX),
        "y" => Some(Code::KeyY),
        "z" => Some(Code::KeyZ),
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "space" => Some(Code::Space),
        "escape" | "esc" => Some(Code::Escape),
        "printscreen" | "prtsc" => Some(Code::PrintScreen),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_and_macos_default_shortcuts() {
        let win = parse_hotkey("Ctrl+Shift+1").expect("Ctrl+Shift+1");
        assert!(win.mods.contains(Modifiers::CONTROL | Modifiers::SHIFT));
        assert_eq!(win.key, Code::Digit1);

        let mac = parse_hotkey("Cmd+Shift+R").expect("Cmd+Shift+R");
        assert!(mac.mods.contains(Modifiers::SUPER | Modifiers::SHIFT));
        assert_eq!(mac.key, Code::KeyR);

        assert!(parse_hotkey("Ctrl+Shift+").is_err());
    }
}
