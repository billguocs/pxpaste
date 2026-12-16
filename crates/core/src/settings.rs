use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::pin::DEFAULT_GROUP_ID;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Png,
    Jpeg,
    Tiff,
    Webp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShortcutSettings {
    pub capture: String,
    pub capture_and_copy: String,
    pub pin_clipboard: String,
    pub restore_last_closed: String,
    pub toggle_pins_visibility: String,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        #[cfg(target_os = "macos")]
        {
            Self {
                capture: "Cmd+Shift+1".to_string(),
                capture_and_copy: "Cmd+Option+3".to_string(),
                pin_clipboard: "Cmd+Shift+2".to_string(),
                restore_last_closed: "Cmd+Shift+R".to_string(),
                toggle_pins_visibility: "Cmd+Shift+H".to_string(),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Self {
                capture: "Ctrl+Shift+1".to_string(),
                capture_and_copy: "Ctrl+Shift+3".to_string(),
                pin_clipboard: "Ctrl+Shift+2".to_string(),
                restore_last_closed: "Ctrl+Shift+R".to_string(),
                toggle_pins_visibility: "Ctrl+Shift+H".to_string(),
            }
        }
    }
}

/// M3: Configurable script/CLI action invoked from capture toolbar or pin menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScriptAction {
    pub id: String,
    pub name: String,
    /// Shell executable path (e.g. `powershell`, `python`, `/bin/sh`).
    pub command: String,
    /// Arguments template; `{file}` is replaced with exported temporary PNG path,
    /// `{text}` with OCR text if available.
    pub args: Vec<String>,
    pub enabled: bool,
}

/// M6 #14: Global mouse gesture action mapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseGestureAction {
    PinImage,
    CopyImage,
    CopyTextOcr,
    SaveImage,
    Translate,
    RecognizeTable,
    RecognizeFormula,
    RecognizeDocument,
    LongScreenshot,
    RecordRegion,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseGestureBinding {
    pub id: String,
    pub modifiers: String,
    pub mouse_button: String,
    pub action: MouseGestureAction,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalMouseGestureConfig {
    pub enabled: bool,
    pub bindings: Vec<MouseGestureBinding>,
    /// Process executable names where global mouse gestures are ignored.
    pub ignored_apps: Vec<String>,
}

impl Default for GlobalMouseGestureConfig {
    fn default() -> Self {
        #[cfg(target_os = "macos")]
        let bindings = Vec::new(); // Per spec 5.3 #14: macOS starts from empty bindings
        #[cfg(not(target_os = "macos"))]
        let bindings = vec![
            MouseGestureBinding {
                id: "gesture-pin".to_string(),
                modifiers: "Ctrl+Alt".to_string(),
                mouse_button: "RightDrag".to_string(),
                action: MouseGestureAction::PinImage,
                enabled: true,
            },
            MouseGestureBinding {
                id: "gesture-ocr".to_string(),
                modifiers: "Ctrl+Shift".to_string(),
                mouse_button: "RightDrag".to_string(),
                action: MouseGestureAction::CopyTextOcr,
                enabled: true,
            },
            MouseGestureBinding {
                id: "gesture-formula".to_string(),
                modifiers: "Alt+Shift".to_string(),
                mouse_button: "RightDrag".to_string(),
                action: MouseGestureAction::RecognizeFormula,
                enabled: true,
            },
        ];

        Self {
            enabled: false,
            bindings,
            ignored_apps: vec![
                "photoshop.exe".to_string(),
                "blender.exe".to_string(),
                "figma.exe".to_string(),
            ],
        }
    }
}

/// M6 #1–4: Configurable AI recognition & translation provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiProviderConfig {
    /// `"offline_local"` (deterministic local/offline mode) or `"openai_compatible"`
    pub mode: String,
    pub endpoint_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout_secs: u64,
}

impl Default for AiProviderConfig {
    fn default() -> Self {
        Self {
            mode: "offline_local".to_string(),
            endpoint_url: "https://api.openai.com/v1/chat/completions".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            timeout_secs: 30,
        }
    }
}

fn default_language() -> String {
    "zh-CN".to_string()
}

pub fn normalize_language(lang: &str) -> String {
    let lower = lang.trim().to_ascii_lowercase();
    if lower.starts_with("en") {
        "en-US".to_string()
    } else {
        "zh-CN".to_string()
    }
}

fn default_theme_mode() -> String {
    "dark".to_string()
}

pub fn normalize_theme_mode(mode: &str) -> String {
    let lower = mode.trim().to_ascii_lowercase();
    if lower == "light" {
        "light".to_string()
    } else {
        "dark".to_string()
    }
}

fn default_ocr_language() -> String {
    "auto".to_string()
}

fn default_ocr_model_profile() -> String {
    "system".to_string()
}

fn default_true() -> bool {
    true
}

fn default_capture_history_limit() -> NonZeroU32 {
    NonZeroU32::new(500).unwrap()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_language")]
    pub language: String,
    #[serde(default = "default_theme_mode")]
    pub theme_mode: String,
    #[serde(default = "default_true")]
    pub auto_update_check: bool,
    pub shortcuts: ShortcutSettings,
    pub default_export_format: ExportFormat,
    pub jpeg_quality: u8,
    pub default_pin_opacity: f64,
    pub active_group_id: String,
    pub restore_pins_on_startup: bool,
    pub copy_color_uppercase_hex: bool,
    #[serde(default = "default_capture_history_limit")]
    pub capture_history_limit: NonZeroU32,
    #[serde(default = "default_ocr_language")]
    pub ocr_language: String,
    #[serde(default = "default_ocr_model_profile")]
    pub ocr_model_profile: String,
    #[serde(default = "default_true")]
    pub arrow_double_click_note: bool,
    #[serde(default = "default_true")]
    pub pin_text_selection_menu: bool,
    #[serde(default)]
    pub delayed_capture_seconds: u8,
    #[serde(default)]
    pub show_floating_dock: bool,
    #[serde(default)]
    pub script_actions: Vec<ScriptAction>,
    #[serde(default)]
    pub global_mouse_gestures: GlobalMouseGestureConfig,
    #[serde(default)]
    pub ai_provider: AiProviderConfig,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: default_language(),
            theme_mode: default_theme_mode(),
            auto_update_check: true,
            shortcuts: ShortcutSettings::default(),
            default_export_format: ExportFormat::Png,
            jpeg_quality: 92,
            default_pin_opacity: 1.0,
            active_group_id: DEFAULT_GROUP_ID.to_string(),
            restore_pins_on_startup: true,
            copy_color_uppercase_hex: true,
            capture_history_limit: default_capture_history_limit(),
            ocr_language: default_ocr_language(),
            ocr_model_profile: default_ocr_model_profile(),
            arrow_double_click_note: true,
            pin_text_selection_menu: true,
            delayed_capture_seconds: 0,
            show_floating_dock: false,
            script_actions: Vec::new(),
            global_mouse_gestures: GlobalMouseGestureConfig::default(),
            ai_provider: AiProviderConfig::default(),
        }
    }
}
