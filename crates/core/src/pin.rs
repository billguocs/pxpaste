use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const DEFAULT_GROUP_ID: &str = "default";
pub const DEFAULT_GROUP_NAME: &str = "Default";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinGroup {
    pub id: String,
    pub name: String,
    pub hidden: bool,
    pub created_at: DateTime<Utc>,
}

impl PinGroup {
    pub fn default_group() -> Self {
        Self {
            id: DEFAULT_GROUP_ID.to_string(),
            name: DEFAULT_GROUP_NAME.to_string(),
            hidden: false,
            created_at: Utc::now(),
        }
    }

    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            hidden: false,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PinContent {
    Image {
        document_id: String,
        source_width: u32,
        source_height: u32,
        scale_factor: f64,
    },
    Text {
        text: String,
        font_size: f64,
    },
    Color {
        r: u8,
        g: u8,
        b: u8,
        hex: String,
        rgb: String,
        hsl: String,
    },
    Files {
        paths: Vec<String>,
    },
    Html {
        html: String,
        plain_fallback: String,
    },
    Formula {
        latex: String,
        font_size: f64,
    },
    Animated {
        blob_path: String,
        width: u32,
        height: u32,
        format: String,
    },
    LiveWindow {
        window_id: u64,
        title: String,
        crop_x: i32,
        crop_y: i32,
        crop_w: u32,
        crop_h: u32,
        fps: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinItem {
    pub id: String,
    pub group_id: String,
    pub content: PinContent,
    /// Window top-left in logical desktop coordinates.
    pub x: f64,
    pub y: f64,
    /// Base logical width & height at zoom = 1.0.
    pub base_width: f64,
    pub base_height: f64,
    pub zoom: f64,
    pub opacity: f64,
    pub click_through: bool,
    pub hidden: bool,
    pub closed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PinItem {
    #[allow(clippy::too_many_arguments)]
    pub fn new_image(
        group_id: impl Into<String>,
        document_id: String,
        source_width: u32,
        source_height: u32,
        scale_factor: f64,
        x: f64,
        y: f64,
        opacity: f64,
    ) -> Self {
        let now = Utc::now();
        let safe_scale = if scale_factor > 0.1 {
            scale_factor
        } else {
            1.0
        };
        let base_width = (source_width as f64 / safe_scale).max(48.0);
        let base_height = (source_height as f64 / safe_scale).max(48.0);
        Self {
            id: Uuid::new_v4().to_string(),
            group_id: group_id.into(),
            content: PinContent::Image {
                document_id,
                source_width,
                source_height,
                scale_factor: safe_scale,
            },
            x,
            y,
            base_width,
            base_height,
            zoom: 1.0,
            opacity: opacity.clamp(0.15, 1.0),
            click_through: false,
            hidden: false,
            closed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn new_text(
        group_id: impl Into<String>,
        text: String,
        x: f64,
        y: f64,
        opacity: f64,
    ) -> Self {
        let now = Utc::now();
        let lines = text.lines().count().max(1);
        let max_chars = text.lines().map(|l| l.chars().count()).max().unwrap_or(10);
        let base_width = ((max_chars as f64 * 9.0) + 44.0).clamp(200.0, 620.0);
        let base_height = ((lines as f64 * 24.0) + 48.0).clamp(96.0, 520.0);
        Self {
            id: Uuid::new_v4().to_string(),
            group_id: group_id.into(),
            content: PinContent::Text {
                text,
                font_size: 14.0,
            },
            x,
            y,
            base_width,
            base_height,
            zoom: 1.0,
            opacity: opacity.clamp(0.15, 1.0),
            click_through: false,
            hidden: false,
            closed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn new_color(
        group_id: impl Into<String>,
        r: u8,
        g: u8,
        b: u8,
        x: f64,
        y: f64,
        opacity: f64,
    ) -> Self {
        let now = Utc::now();
        let hex = format!("#{r:02X}{g:02X}{b:02X}");
        let rgb = format!("rgb({r}, {g}, {b})");
        let hsl = rgb_to_hsl_string(r, g, b);
        Self {
            id: Uuid::new_v4().to_string(),
            group_id: group_id.into(),
            content: PinContent::Color {
                r,
                g,
                b,
                hex,
                rgb,
                hsl,
            },
            x,
            y,
            base_width: 240.0,
            base_height: 156.0,
            zoom: 1.0,
            opacity: opacity.clamp(0.15, 1.0),
            click_through: false,
            hidden: false,
            closed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn new_files(
        group_id: impl Into<String>,
        paths: Vec<String>,
        x: f64,
        y: f64,
        opacity: f64,
    ) -> Self {
        let now = Utc::now();
        let h = ((paths.len() as f64 * 26.0) + 64.0).clamp(110.0, 420.0);
        Self {
            id: Uuid::new_v4().to_string(),
            group_id: group_id.into(),
            content: PinContent::Files { paths },
            x,
            y,
            base_width: 380.0,
            base_height: h,
            zoom: 1.0,
            opacity: opacity.clamp(0.15, 1.0),
            click_through: false,
            hidden: false,
            closed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn new_formula(
        group_id: impl Into<String>,
        latex: String,
        x: f64,
        y: f64,
        opacity: f64,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            group_id: group_id.into(),
            content: PinContent::Formula {
                latex,
                font_size: 18.0,
            },
            x,
            y,
            base_width: 360.0,
            base_height: 140.0,
            zoom: 1.0,
            opacity: opacity.clamp(0.15, 1.0),
            click_through: false,
            hidden: false,
            closed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn live_size(width: u32, height: u32, zoom: f64) -> (f64, f64) {
        let w = width.max(1) as f64;
        let h = height.max(1) as f64;
        let fit = (960.0 / w).min(720.0 / h).min(1.0);
        let min_scale = (60.0 / w).max(48.0 / h);
        let scale = (fit * zoom).max(min_scale).min(4096.0 / w.max(h));
        (w * scale, h * scale)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_live_window(
        group_id: impl Into<String>,
        window_id: u64,
        title: String,
        crop_x: i32,
        crop_y: i32,
        crop_w: u32,
        crop_h: u32,
        x: f64,
        y: f64,
        opacity: f64,
    ) -> Self {
        let (base_width, base_height) = Self::live_size(crop_w, crop_h, 1.0);
        let now = Utc::now();
        Self {
            id: Uuid::new_v4().to_string(),
            group_id: group_id.into(),
            content: PinContent::LiveWindow {
                window_id,
                title,
                crop_x,
                crop_y,
                crop_w,
                crop_h,
                fps: 15,
            },
            x,
            y,
            base_width,
            base_height,
            zoom: 1.0,
            opacity: opacity.clamp(0.15, 1.0),
            click_through: false,
            hidden: false,
            closed_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn display_width(&self) -> f64 {
        (self.base_width * self.zoom).clamp(48.0, 4096.0)
    }

    pub fn display_height(&self) -> f64 {
        (self.base_height * self.zoom).clamp(48.0, 4096.0)
    }

    pub fn is_open(&self) -> bool {
        self.closed_at.is_none()
    }

    pub fn document_id(&self) -> Option<&str> {
        match &self.content {
            PinContent::Image { document_id, .. } => Some(document_id.as_str()),
            _ => None,
        }
    }
}

pub fn rgb_to_hsl_string(r: u8, g: u8, b: u8) -> String {
    let rf = r as f64 / 255.0;
    let gf = g as f64 / 255.0;
    let bf = b as f64 / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;
    let d = max - min;
    let (h, s) = if d.abs() < 1e-6 {
        (0.0, 0.0)
    } else {
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - rf).abs() < 1e-6 {
            (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
        } else if (max - gf).abs() < 1e-6 {
            (bf - rf) / d + 2.0
        } else {
            (rf - gf) / d + 4.0
        };
        h *= 60.0;
        (h, s)
    };
    format!(
        "hsl({}, {}%, {}%)",
        h.round() as u32,
        (s * 100.0).round() as u32,
        (l * 100.0).round() as u32
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub document_id: String,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub action: String,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod live_size_tests {
    use super::PinItem;

    #[test]
    fn preserves_window_aspect_at_all_zoom_levels() {
        for (w, h) in [(1920, 1080), (800, 1600), (3440, 1440), (100, 80)] {
            for zoom in [0.2, 1.0, 6.0] {
                let (x, y) = PinItem::live_size(w, h, zoom);
                assert!((x / y - w as f64 / h as f64).abs() < 1e-9);
                assert!(x <= 4096.0 && y <= 4096.0);
            }
        }
        assert_eq!(PinItem::live_size(1920, 1080, 1.0), (960.0, 540.0));
    }
}
