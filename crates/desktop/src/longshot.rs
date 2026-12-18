use iced::widget::{
    button, checkbox, column, container, image as iced_image, row, scrollable, text, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use pxpaste_app::state::downscale_rgba_fit;
use pxpaste_core::document::RgbaImage;
use pxpaste_media::stitch::StitchUpdate;

use crate::i18n::tr;
use crate::theme_ui::palette;

#[derive(Debug, Clone)]
pub enum LongshotMessage {
    CaptureStep,
    StartAutoScroll,
    StopAutoScroll,
    ToggleRollback(bool),
    FinishPin,
    FinishCopy,
    FinishSavePng,
    FinishSavePdf,
    Cancel,
}

pub struct LongshotViewState {
    pub language: String,
    pub session_id: u64,
    pub rollback_enabled: bool,
    pub auto_scrolling: bool,
    pub saving: bool,
    pub step_in_flight: bool,
    pub consecutive_duplicates: u8,
    pub status_text: String,
    pub preview_handle: Option<iced_image::Handle>,
    pub total_width: u32,
    pub total_height: u32,
}

impl LongshotViewState {
    pub fn new(
        language: String,
        session_id: u64,
        rollback_enabled: bool,
        initial: RgbaImage,
        upd: &StitchUpdate,
    ) -> Self {
        let mut s = Self {
            language,
            session_id,
            rollback_enabled,
            auto_scrolling: false,
            saving: false,
            step_in_flight: false,
            consecutive_duplicates: 0,
            status_text: String::new(),
            preview_handle: None,
            total_width: initial.width,
            total_height: initial.height,
        };
        s.apply_update(upd, Some(initial), false);
        s
    }

    pub fn apply_update(
        &mut self,
        upd: &StitchUpdate,
        preview: Option<RgbaImage>,
        end_reached: bool,
    ) {
        if let Some(preview) = preview {
            self.total_width = preview.width;
            self.total_height = preview.height;
            // Downscale display preview to keep UI RAM & GPU texture size tiny even for 20,000px-tall captures.
            let disp = downscale_rgba_fit(&preview, 640, 2400);
            self.preview_handle = Some(iced_image::Handle::from_rgba(
                disp.width,
                disp.height,
                disp.pixels,
            ));
        }
        let suffix = if end_reached {
            tr(&self.language, "（已到达底部）", " (end reached)")
        } else {
            ""
        };
        self.status_text = format!(
            "{:?} · {}×{}px · frames={} · conf={:.0}% · Δ={}px{suffix}",
            upd.status,
            upd.total_width,
            upd.total_height,
            upd.frame_count,
            upd.confidence * 100.0,
            upd.delta_px
        );
    }
}

pub fn view_longshot(state: &LongshotViewState) -> Element<'_, LongshotMessage> {
    let lang = &state.language;
    let header = row![
        column![
            text(tr(
                lang,
                "在选区内缓慢滚动即可拼接",
                "Scroll slowly inside the selection to stitch"
            ))
            .size(15)
            .style(|theme: &Theme| text::Style {
                color: Some(palette(matches!(theme, Theme::Light)).text_primary),
            }),
            text(state.status_text.as_str())
                .size(11.5)
                .style(|theme: &Theme| text::Style {
                    color: Some(palette(matches!(theme, Theme::Light)).text_muted),
                }),
        ]
        .spacing(2),
        Space::new().width(Length::Fill),
        checkbox(state.rollback_enabled)
            .label(tr(lang, "回滚裁剪", "Rollback Trim"))
            .on_toggle(LongshotMessage::ToggleRollback)
            .text_size(12),
    ]
    .align_y(Alignment::Center)
    .spacing(8);

    let preview_content: Element<'_, LongshotMessage> =
        if let Some(ref handle) = state.preview_handle {
            iced_image::Image::new(handle.clone())
                .width(Length::Fill)
                .into()
        } else {
            text(tr(
                lang,
                "在选区内缓慢滚动即可自动拼接",
                "Scroll slowly inside the selection to stitch automatically",
            ))
            .size(13)
            .style(|theme: &Theme| text::Style {
                color: Some(palette(matches!(theme, Theme::Light)).text_muted),
            })
            .into()
        };

    let preview_box = container(
        scrollable(preview_content)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(8)
    .style(|theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.surface_alt)),
            border: Border {
                color: p.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    });

    let can_capture = !state.auto_scrolling && !state.saving;
    let capture_controls = row![
        ls_btn(
            tr(lang, "采集一帧 (空格)", "Capture Frame (Space)"),
            true,
            false,
            can_capture.then_some(LongshotMessage::CaptureStep)
        ),
        ls_btn(
            if state.auto_scrolling {
                tr(lang, "停止滚动 (Esc)", "Stop Scrolling (Esc)")
            } else {
                tr(lang, "开始自动滚动", "Start Auto-Scroll")
            },
            false,
            state.auto_scrolling,
            if state.auto_scrolling {
                Some(LongshotMessage::StopAutoScroll)
            } else {
                can_capture.then_some(LongshotMessage::StartAutoScroll)
            }
        ),
    ]
    .spacing(6);

    let export_controls = row![
        ls_btn(
            tr(lang, "贴图", "Pin"),
            false,
            false,
            can_capture.then_some(LongshotMessage::FinishPin)
        ),
        ls_btn(
            tr(lang, "复制", "Copy"),
            false,
            false,
            can_capture.then_some(LongshotMessage::FinishCopy)
        ),
        ls_btn(
            tr(lang, "保存 PNG", "Save PNG"),
            false,
            false,
            can_capture.then_some(LongshotMessage::FinishSavePng)
        ),
        ls_btn(
            tr(lang, "保存 PDF", "Save PDF"),
            false,
            false,
            can_capture.then_some(LongshotMessage::FinishSavePdf)
        ),
        ls_btn(
            tr(lang, "取消", "Cancel"),
            false,
            true,
            Some(LongshotMessage::Cancel)
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    container(column![header, capture_controls, preview_box, export_controls].spacing(10))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(|theme: &Theme| {
            let p = palette(matches!(theme, Theme::Light));
            container::Style {
                background: Some(Background::Color(p.window_bg)),
                ..Default::default()
            }
        })
        .into()
}

fn ls_btn<'a>(
    label: &'a str,
    primary: bool,
    danger: bool,
    msg: Option<LongshotMessage>,
) -> Element<'a, LongshotMessage> {
    button(text(label).size(12))
        .padding([5, 9])
        .on_press_maybe(msg)
        .style(move |theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if primary {
                if hovered {
                    Color::from_rgb8(59, 130, 246)
                } else {
                    p.accent
                }
            } else if danger {
                if hovered {
                    p.danger_hover
                } else {
                    p.danger_bg
                }
            } else if hovered {
                p.btn_hover
            } else {
                p.btn_bg
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if matches!(status, button::Status::Disabled) {
                    p.text_muted
                } else if primary || danger {
                    Color::WHITE
                } else {
                    p.btn_text
                },
                border: Border {
                    color: p.border,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}
