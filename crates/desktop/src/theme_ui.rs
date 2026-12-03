use iced::{Color, Theme};
use pxpaste_core::settings::normalize_theme_mode;

#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub is_light: bool,
    pub window_bg: Color,
    pub sidebar_bg: Color,
    pub titlebar_bg: Color,
    pub card_bg: Color,
    pub surface_alt: Color,
    pub border: Color,
    pub border_subtle: Color,
    pub text_primary: Color,
    pub text_secondary: Color,
    pub text_muted: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub btn_bg: Color,
    pub btn_hover: Color,
    pub btn_text: Color,
    pub danger_bg: Color,
    pub danger_hover: Color,
    pub toast_bg: Color,
    pub window_ctrl_hover: Color,
    pub window_close_hover: Color,
}

pub fn is_light_mode(mode: &str) -> bool {
    normalize_theme_mode(mode) == "light"
}

pub fn iced_theme_for_mode(mode: &str) -> Theme {
    if is_light_mode(mode) {
        Theme::Light
    } else {
        Theme::Dark
    }
}

pub fn palette(is_light: bool) -> UiPalette {
    if is_light {
        UiPalette {
            is_light: true,
            window_bg: Color::from_rgb8(244, 247, 251),
            sidebar_bg: Color::from_rgb8(236, 241, 248),
            titlebar_bg: Color::from_rgb8(229, 235, 244),
            card_bg: Color::from_rgb8(255, 255, 255),
            surface_alt: Color::from_rgb8(241, 245, 249),
            border: Color::from_rgba8(15, 23, 42, 0.14),
            border_subtle: Color::from_rgba8(15, 23, 42, 0.08),
            text_primary: Color::from_rgb8(15, 23, 42),
            text_secondary: Color::from_rgb8(51, 65, 85),
            text_muted: Color::from_rgb8(100, 116, 139),
            accent: Color::from_rgb8(37, 99, 235),
            accent_text: Color::from_rgb8(29, 78, 216),
            btn_bg: Color::from_rgb8(226, 232, 240),
            btn_hover: Color::from_rgb8(203, 213, 225),
            btn_text: Color::from_rgb8(15, 23, 42),
            danger_bg: Color::from_rgb8(220, 38, 38),
            danger_hover: Color::from_rgb8(185, 28, 28),
            toast_bg: Color::from_rgb8(37, 99, 235),
            window_ctrl_hover: Color::from_rgba8(15, 23, 42, 0.09),
            window_close_hover: Color::from_rgb8(220, 38, 38),
        }
    } else {
        UiPalette {
            is_light: false,
            window_bg: Color::from_rgb8(15, 18, 26),
            sidebar_bg: Color::from_rgb8(18, 21, 30),
            titlebar_bg: Color::from_rgb8(13, 16, 24),
            card_bg: Color::from_rgb8(22, 27, 40),
            surface_alt: Color::from_rgb8(18, 23, 35),
            border: Color::from_rgba8(148, 163, 184, 0.2),
            border_subtle: Color::from_rgba8(148, 163, 184, 0.12),
            text_primary: Color::from_rgb8(248, 250, 252),
            text_secondary: Color::from_rgb8(203, 213, 225),
            text_muted: Color::from_rgb8(148, 163, 184),
            accent: Color::from_rgb8(37, 99, 235),
            accent_text: Color::from_rgb8(147, 197, 253),
            btn_bg: Color::from_rgb8(30, 41, 59),
            btn_hover: Color::from_rgb8(51, 65, 85),
            btn_text: Color::from_rgb8(241, 245, 249),
            danger_bg: Color::from_rgb8(185, 28, 28),
            danger_hover: Color::from_rgb8(220, 38, 38),
            toast_bg: Color::from_rgb8(30, 64, 175),
            window_ctrl_hover: Color::from_rgba8(248, 250, 252, 0.1),
            window_close_hover: Color::from_rgb8(220, 38, 38),
        }
    }
}
