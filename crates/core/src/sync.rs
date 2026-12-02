use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::settings::{normalize_language, AppSettings, ExportFormat, ShortcutSettings};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncFieldEntry {
    pub value: serde_json::Value,
    pub revision: u64,
    pub updated_at: DateTime<Utc>,
}

/// M6 #13: Whitelisted cloud sync payload.
/// Device-local paths, pins, and pin groups are intentionally excluded from this structure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CloudSyncEnvelope {
    pub account_id: String,
    pub platform_key: String,
    /// Whitelisted general preference fields with per-field revisions.
    pub general_fields: BTreeMap<String, SyncFieldEntry>,
    /// Per-OS shortcut bindings (`"windows"` / `"macos"`), never overwriting another OS's keymap.
    pub platform_shortcuts: BTreeMap<String, SyncFieldEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncConflict {
    pub field: String,
    pub local_value: serde_json::Value,
    pub local_revision: u64,
    pub remote_value: serde_json::Value,
    pub remote_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncMergeResult {
    pub merged: CloudSyncEnvelope,
    pub conflicts: Vec<SyncConflict>,
    pub applied_remote_fields: Vec<String>,
}

/// Whitelisted general preference keys allowed to sync across devices.
pub const SYNC_WHITELIST_KEYS: &[&str] = &[
    "language",
    "default_export_format",
    "jpeg_quality",
    "default_pin_opacity",
    "restore_pins_on_startup",
    "copy_color_uppercase_hex",
    "ocr_language",
    "ocr_model_profile",
    "arrow_double_click_note",
    "pin_text_selection_menu",
    "delayed_capture_seconds",
    "show_floating_dock",
];

/// Builds a whitelisted sync envelope from local `AppSettings`, excluding local-only fields
/// (`active_group_id`, local pins, pin groups, API secrets, local script paths).
pub fn extract_sync_envelope(
    account_id: impl Into<String>,
    platform_key: impl Into<String>,
    settings: &AppSettings,
    base_revision: u64,
) -> CloudSyncEnvelope {
    let now = Utc::now();
    let platform = platform_key.into();
    let mut general = BTreeMap::new();
    let mut insert = |k: &str, v: serde_json::Value| {
        general.insert(
            k.to_string(),
            SyncFieldEntry {
                value: v,
                revision: base_revision,
                updated_at: now,
            },
        );
    };

    insert("language", serde_json::json!(settings.language));
    insert(
        "default_export_format",
        serde_json::to_value(settings.default_export_format).unwrap_or_default(),
    );
    insert("jpeg_quality", serde_json::json!(settings.jpeg_quality));
    insert(
        "default_pin_opacity",
        serde_json::json!(settings.default_pin_opacity),
    );
    insert(
        "restore_pins_on_startup",
        serde_json::json!(settings.restore_pins_on_startup),
    );
    insert(
        "copy_color_uppercase_hex",
        serde_json::json!(settings.copy_color_uppercase_hex),
    );
    insert("ocr_language", serde_json::json!(settings.ocr_language));
    insert(
        "ocr_model_profile",
        serde_json::json!(settings.ocr_model_profile),
    );
    insert(
        "arrow_double_click_note",
        serde_json::json!(settings.arrow_double_click_note),
    );
    insert(
        "pin_text_selection_menu",
        serde_json::json!(settings.pin_text_selection_menu),
    );
    insert(
        "delayed_capture_seconds",
        serde_json::json!(settings.delayed_capture_seconds),
    );
    insert(
        "show_floating_dock",
        serde_json::json!(settings.show_floating_dock),
    );

    let mut platform_shortcuts = BTreeMap::new();
    platform_shortcuts.insert(
        platform.clone(),
        SyncFieldEntry {
            value: serde_json::to_value(&settings.shortcuts).unwrap_or_default(),
            revision: base_revision,
            updated_at: now,
        },
    );

    CloudSyncEnvelope {
        account_id: account_id.into(),
        platform_key: platform,
        general_fields: general,
        platform_shortcuts,
    }
}

/// Three-way field merge: non-conflicting higher revisions apply cleanly; concurrent modifications
/// at the same revision with different values preserve BOTH values as explicit conflicts.
pub fn merge_sync_envelopes(
    local: &CloudSyncEnvelope,
    remote: &CloudSyncEnvelope,
) -> SyncMergeResult {
    // Account isolation: never merge payloads belonging to different accounts
    if local.account_id != remote.account_id {
        return SyncMergeResult {
            merged: local.clone(),
            conflicts: Vec::new(),
            applied_remote_fields: Vec::new(),
        };
    }

    let mut merged = local.clone();
    let mut conflicts = Vec::new();
    let mut applied = Vec::new();

    for (key, r_entry) in &remote.general_fields {
        if !SYNC_WHITELIST_KEYS.contains(&key.as_str()) {
            continue;
        }
        match merged.general_fields.get(key) {
            None => {
                merged.general_fields.insert(key.clone(), r_entry.clone());
                applied.push(key.clone());
            }
            Some(l_entry) if l_entry.value == r_entry.value => {
                if r_entry.revision > l_entry.revision {
                    merged.general_fields.insert(key.clone(), r_entry.clone());
                }
            }
            Some(l_entry) if r_entry.revision > l_entry.revision => {
                merged.general_fields.insert(key.clone(), r_entry.clone());
                applied.push(key.clone());
            }
            Some(l_entry) if r_entry.revision == l_entry.revision => {
                conflicts.push(SyncConflict {
                    field: key.clone(),
                    local_value: l_entry.value.clone(),
                    local_revision: l_entry.revision,
                    remote_value: r_entry.value.clone(),
                    remote_revision: r_entry.revision,
                });
            }
            Some(_) => {}
        }
    }

    // Merge per-platform shortcuts without clobbering other OSes
    for (plat, r_sc) in &remote.platform_shortcuts {
        match merged.platform_shortcuts.get(plat) {
            None => {
                merged.platform_shortcuts.insert(plat.clone(), r_sc.clone());
                if plat == &local.platform_key {
                    applied.push(format!("shortcuts.{plat}"));
                }
            }
            Some(l_sc) if r_sc.revision > l_sc.revision => {
                merged.platform_shortcuts.insert(plat.clone(), r_sc.clone());
                if plat == &local.platform_key {
                    applied.push(format!("shortcuts.{plat}"));
                }
            }
            Some(l_sc) if r_sc.revision == l_sc.revision && l_sc.value != r_sc.value => {
                conflicts.push(SyncConflict {
                    field: format!("shortcuts.{plat}"),
                    local_value: l_sc.value.clone(),
                    local_revision: l_sc.revision,
                    remote_value: r_sc.value.clone(),
                    remote_revision: r_sc.revision,
                });
            }
            Some(_) => {}
        }
    }

    SyncMergeResult {
        merged,
        conflicts,
        applied_remote_fields: applied,
    }
}

/// Applies a merged sync envelope back onto local `AppSettings`, keeping device-local fields intact.
pub fn apply_sync_envelope(settings: &mut AppSettings, envelope: &CloudSyncEnvelope) {
    if let Some(v) = envelope
        .general_fields
        .get("language")
        .and_then(|e| e.value.as_str())
    {
        settings.language = normalize_language(v);
    }
    if let Some(v) = envelope.general_fields.get("default_export_format") {
        if let Ok(fmt) = serde_json::from_value::<ExportFormat>(v.value.clone()) {
            settings.default_export_format = fmt;
        }
    }
    if let Some(v) = envelope
        .general_fields
        .get("jpeg_quality")
        .and_then(|e| e.value.as_u64())
    {
        settings.jpeg_quality = (v as u8).clamp(40, 100);
    }
    if let Some(v) = envelope
        .general_fields
        .get("default_pin_opacity")
        .and_then(|e| e.value.as_f64())
    {
        settings.default_pin_opacity = v.clamp(0.15, 1.0);
    }
    if let Some(v) = envelope
        .general_fields
        .get("restore_pins_on_startup")
        .and_then(|e| e.value.as_bool())
    {
        settings.restore_pins_on_startup = v;
    }
    if let Some(v) = envelope
        .general_fields
        .get("copy_color_uppercase_hex")
        .and_then(|e| e.value.as_bool())
    {
        settings.copy_color_uppercase_hex = v;
    }
    if let Some(v) = envelope
        .general_fields
        .get("ocr_language")
        .and_then(|e| e.value.as_str())
    {
        settings.ocr_language = v.to_string();
    }
    if let Some(v) = envelope
        .general_fields
        .get("ocr_model_profile")
        .and_then(|e| e.value.as_str())
    {
        settings.ocr_model_profile = v.to_string();
    }
    if let Some(v) = envelope
        .general_fields
        .get("arrow_double_click_note")
        .and_then(|e| e.value.as_bool())
    {
        settings.arrow_double_click_note = v;
    }
    if let Some(v) = envelope
        .general_fields
        .get("pin_text_selection_menu")
        .and_then(|e| e.value.as_bool())
    {
        settings.pin_text_selection_menu = v;
    }
    if let Some(v) = envelope
        .general_fields
        .get("delayed_capture_seconds")
        .and_then(|e| e.value.as_u64())
    {
        settings.delayed_capture_seconds = (v as u8).min(15);
    }
    if let Some(v) = envelope
        .general_fields
        .get("show_floating_dock")
        .and_then(|e| e.value.as_bool())
    {
        settings.show_floating_dock = v;
    }

    if let Some(sc_entry) = envelope.platform_shortcuts.get(&envelope.platform_key) {
        if let Ok(sc) = serde_json::from_value::<ShortcutSettings>(sc_entry.value.clone()) {
            settings.shortcuts = sc;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_whitelist_merges_distinct_edits_detects_conflicts_and_isolates_accounts() {
        let win_cfg = AppSettings {
            active_group_id: "local-secret-group".into(),
            jpeg_quality: 80,
            ..Default::default()
        };
        let local = extract_sync_envelope("acct-1", "windows", &win_cfg, 2);

        // Local-only active_group_id must NEVER appear in sync payload
        assert!(!local.general_fields.contains_key("active_group_id"));
        assert!(!local.general_fields.contains_key("ai_provider"));

        let mac_cfg = AppSettings {
            jpeg_quality: 95, // Conflict at rev 2!
            ocr_language: "ja".into(),
            ..Default::default()
        };
        let mut remote = extract_sync_envelope("acct-1", "macos", &mac_cfg, 2);
        remote
            .general_fields
            .get_mut("ocr_language")
            .unwrap()
            .revision = 3; // Newer rev -> auto-merge

        let res = merge_sync_envelopes(&local, &remote);
        assert!(res
            .applied_remote_fields
            .contains(&"ocr_language".to_string()));
        assert!(res.conflicts.iter().any(|c| c.field == "jpeg_quality"));

        // Different account must NOT merge
        let other_acct = extract_sync_envelope("acct-2", "macos", &mac_cfg, 99);
        let isolated = merge_sync_envelopes(&local, &other_acct);
        assert!(isolated.applied_remote_fields.is_empty());
        assert!(isolated.conflicts.is_empty());
    }
}
