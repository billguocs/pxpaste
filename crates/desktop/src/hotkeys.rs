use std::collections::{HashMap, HashSet};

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
    ContextEscape,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CaptureShortcutStatus {
    Registered,
    Disabled,
    Invalid,
    Rejected,
    #[default]
    Unavailable,
}

pub struct NativeHotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    id_to_action: HashMap<u32, HotkeyAction>,
    context_escape: Option<HotKey>,
    pub rejected_shortcuts: Vec<String>,
    capture_status: CaptureShortcutStatus,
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
            context_escape: None,
            rejected_shortcuts: Vec::new(),
            capture_status: CaptureShortcutStatus::Disabled,
        };
        this.apply_shortcuts(shortcuts);
        Ok(this)
    }

    pub fn escape_key_id() -> u32 {
        HotKey::new(None, Code::Escape).id()
    }

    /// Keeps Escape available when a hovered pin or auto-scroll needs it without app focus.
    pub fn set_context_escape_active(&mut self, active: bool) {
        if active {
            let hk = HotKey::new(None, Code::Escape);
            if self.id_to_action.contains_key(&hk.id()) {
                return;
            }
            if self.manager.register(hk).is_ok() {
                self.id_to_action
                    .insert(hk.id(), HotkeyAction::ContextEscape);
                self.context_escape = Some(hk);
            }
        } else if let Some(hk) = self.context_escape.take() {
            let _ = self.manager.unregister(hk);
            self.id_to_action.remove(&hk.id());
        }
    }

    pub fn suspend(&mut self) {
        self.set_context_escape_active(false);
        if !self.registered.is_empty() {
            let _ = self.manager.unregister_all(&self.registered);
            self.registered.clear();
            self.id_to_action.clear();
        }
    }
    pub fn apply_shortcuts(&mut self, shortcuts: &ShortcutSettings) {
        self.suspend();
        self.rejected_shortcuts.clear();
        self.capture_status = CaptureShortcutStatus::Disabled;
        for (action, raw) in bindings(shortcuts) {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            match parse_hotkey(trimmed) {
                Ok(hk) if self.id_to_action.contains_key(&hk.id()) => {
                    warn!(
                        shortcut = trimmed,
                        ?action,
                        "binding duplicates an active shortcut"
                    );
                }
                Ok(hk) => match self.manager.register(hk) {
                    Ok(()) => {
                        if action == HotkeyAction::Capture {
                            self.capture_status = CaptureShortcutStatus::Registered;
                        }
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
                        self.rejected_shortcuts.push(trimmed.to_owned());
                        if action == HotkeyAction::Capture {
                            self.capture_status = CaptureShortcutStatus::Rejected;
                        }
                        warn!(shortcut = trimmed, ?action, error = %err, "failed to register global hotkey");
                    }
                },
                Err(err) => {
                    if action == HotkeyAction::Capture {
                        self.capture_status = CaptureShortcutStatus::Invalid;
                    }
                    warn!(shortcut = trimmed, ?action, error = %err, "invalid shortcut string");
                }
            }
        }
    }

    // Reserve new keys before persisting. Keep old registrations alive until
    // commit, including keys being swapped between two actions.
    pub fn commit_bindings<T>(
        &mut self,
        shortcuts: &ShortcutSettings,
        lang: &str,
        save: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let mut actions = HashMap::new();
        let mut added = Vec::new();
        let result = (|| {
            for (action, raw) in bindings(shortcuts) {
                if raw.trim().is_empty() {
                    continue;
                }
                let key = parse_hotkey(raw)?;
                if !self.id_to_action.contains_key(&key.id()) {
                    self.manager.register(key).map_err(|_| {
                        format!(
                            "{} {raw}",
                            crate::i18n::tr(
                                lang,
                                "快捷键被占用或系统不支持：",
                                "Shortcut in use or unsupported:"
                            )
                        )
                    })?;
                    added.push(key);
                }
                actions.insert(key.id(), action);
            }
            save()
        })();
        if result.is_err() {
            for key in added {
                let _ = self.manager.unregister(key);
            }
            return result;
        }
        self.registered.retain(|key| {
            if actions.contains_key(&key.id()) {
                true
            } else {
                let _ = self.manager.unregister(*key);
                false
            }
        });
        self.registered.extend(added);
        self.capture_status = if shortcuts.capture.trim().is_empty() {
            CaptureShortcutStatus::Disabled
        } else {
            CaptureShortcutStatus::Registered
        };
        self.rejected_shortcuts.clear();
        self.id_to_action = actions;
        result
    }

    pub fn capture_status(&self) -> CaptureShortcutStatus {
        self.capture_status
    }

    pub fn action_for_id(&self, id: u32) -> Option<HotkeyAction> {
        self.id_to_action.get(&id).copied()
    }
}

fn bindings(shortcuts: &ShortcutSettings) -> [(HotkeyAction, &str); 5] {
    [
        (HotkeyAction::Capture, &shortcuts.capture),
        (HotkeyAction::CaptureAndCopy, &shortcuts.capture_and_copy),
        (HotkeyAction::PinClipboard, &shortcuts.pin_clipboard),
        (
            HotkeyAction::RestoreLastClosed,
            &shortcuts.restore_last_closed,
        ),
        (
            HotkeyAction::TogglePinsVisibility,
            &shortcuts.toggle_pins_visibility,
        ),
    ]
}

#[derive(Debug, PartialEq, Eq)]
pub enum ShortcutEditError {
    Invalid(String),
    Duplicate(String),
}

impl ShortcutEditError {
    pub fn message(&self, lang: &str) -> String {
        use crate::i18n::tr;
        match self {
            Self::Invalid(key) => format!(
                "{} {key}",
                tr(lang, "快捷键格式无效：", "Invalid shortcut:")
            ),
            Self::Duplicate(key) => format!(
                "{} {key}",
                tr(lang, "多个操作使用了相同的快捷键：", "Duplicate shortcut:")
            ),
        }
    }
}

pub fn validate_shortcut_edit(shortcuts: &ShortcutSettings) -> Result<(), ShortcutEditError> {
    let mut ids = HashSet::new();
    for (_, raw) in bindings(shortcuts) {
        let shortcut = raw.trim();
        if shortcut.is_empty() {
            continue;
        }
        let key =
            parse_hotkey(shortcut).map_err(|_| ShortcutEditError::Invalid(shortcut.to_string()))?;
        if !ids.insert(key.id()) {
            return Err(ShortcutEditError::Duplicate(shortcut.to_string()));
        }
    }
    Ok(())
}

pub fn recorded_key(
    physical: iced::keyboard::key::Physical,
    mods: iced::keyboard::Modifiers,
) -> Option<String> {
    use iced::keyboard::key::{Code as K, Physical};
    let Physical::Code(code) = physical else {
        return Some(String::new());
    };
    if matches!(
        code,
        K::ControlLeft
            | K::ControlRight
            | K::AltLeft
            | K::AltRight
            | K::ShiftLeft
            | K::ShiftRight
            | K::SuperLeft
            | K::SuperRight
    ) {
        return None;
    }
    let mut parts = Vec::new();
    if mods.control() {
        parts.push("Ctrl");
    }
    if mods.logo() {
        parts.push(if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Win"
        });
    }
    if mods.alt() {
        parts.push(if cfg!(target_os = "macos") {
            "Option"
        } else {
            "Alt"
        });
    }
    if mods.shift() {
        parts.push("Shift");
    }
    let name = format!("{code:?}");
    parts.push(
        name.strip_prefix("Key")
            .or_else(|| name.strip_prefix("Digit"))
            .unwrap_or(&name),
    );
    Some(parts.join("+"))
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
                if key_code.replace(code).is_some() {
                    return Err(format!("more than one primary key in shortcut '{spec}'"));
                }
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
        "enter" => Some(Code::Enter),
        "tab" => Some(Code::Tab),
        "backspace" => Some(Code::Backspace),
        "delete" => Some(Code::Delete),
        "insert" => Some(Code::Insert),
        "home" => Some(Code::Home),
        "end" => Some(Code::End),
        "pageup" => Some(Code::PageUp),
        "pagedown" => Some(Code::PageDown),
        "arrowup" => Some(Code::ArrowUp),
        "arrowdown" => Some(Code::ArrowDown),
        "arrowleft" => Some(Code::ArrowLeft),
        "arrowright" => Some(Code::ArrowRight),
        "minus" => Some(Code::Minus),
        "equal" => Some(Code::Equal),
        "comma" => Some(Code::Comma),
        "period" => Some(Code::Period),
        "slash" => Some(Code::Slash),
        "backslash" => Some(Code::Backslash),
        "semicolon" => Some(Code::Semicolon),
        "quote" => Some(Code::Quote),
        "backquote" => Some(Code::Backquote),
        "bracketleft" => Some(Code::BracketLeft),
        "bracketright" => Some(Code::BracketRight),
        "escape" | "esc" => Some(Code::Escape),
        "printscreen" | "prtsc" => Some(Code::PrintScreen),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_uses_physical_keys_and_ignores_modifiers_alone() {
        use iced::keyboard::{
            key::{Code as K, Physical},
            Modifiers as M,
        };
        assert_eq!(recorded_key(Physical::Code(K::ShiftLeft), M::SHIFT), None);
        for (key, name) in [
            (K::KeyA, "A"),
            (K::Digit2, "2"),
            (K::F12, "F12"),
            (K::ArrowUp, "ArrowUp"),
        ] {
            let shortcut = recorded_key(Physical::Code(key), M::CTRL | M::SHIFT).unwrap();
            assert_eq!(shortcut, format!("Ctrl+Shift+{name}"));
            assert!(parse_hotkey(&shortcut).is_ok());
        }
    }
    #[test]
    fn parses_windows_and_macos_default_shortcuts() {
        let win = parse_hotkey("Ctrl+Shift+1").expect("Ctrl+Shift+1");
        assert!(win.mods.contains(Modifiers::CONTROL | Modifiers::SHIFT));
        assert_eq!(win.key, Code::Digit1);

        let mac = parse_hotkey("Cmd+Shift+R").expect("Cmd+Shift+R");
        assert!(mac.mods.contains(Modifiers::SUPER | Modifiers::SHIFT));
        assert_eq!(mac.key, Code::KeyR);

        assert!(parse_hotkey("Ctrl+Shift+").is_err());
        assert!(parse_hotkey("Ctrl+A+B").is_err());
    }

    #[test]
    fn equivalent_shortcuts_cannot_be_assigned_to_multiple_actions() {
        let mut shortcuts = ShortcutSettings {
            capture: "Ctrl+Alt+F5".into(),
            capture_and_copy: " option + control + f5 ".into(),
            ..ShortcutSettings::default()
        };
        assert_eq!(
            validate_shortcut_edit(&shortcuts),
            Err(ShortcutEditError::Duplicate("option + control + f5".into()))
        );
        shortcuts.capture_and_copy.clear();
        assert_eq!(validate_shortcut_edit(&shortcuts), Ok(()));
        shortcuts.capture = "Ctrl+Nonsense".into();
        assert_eq!(
            validate_shortcut_edit(&shortcuts),
            Err(ShortcutEditError::Invalid("Ctrl+Nonsense".into()))
        );
    }
}
