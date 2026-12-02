use iced::widget::{
    button, checkbox, column, container, image as iced_image, row, scrollable, text, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use pxpaste_app::state::downscale_rgba_fit;
use pxpaste_core::document::RgbaImage;
use pxpaste_media::stitch::StitchUpdate;

use crate::i18n::tr;

#[derive(Debug, Clone)]
pub enum LongshotMessage {
    CaptureStep,
    ToggleAutoScroll,
    ToggleRollback(bool),
    FinishPin,
    FinishCopy,
    FinishSavePng,
    FinishSavePdf,
    Cancel,
}

pub struct LongshotViewState {
    pub language: String,
    pub target_hwnd: Option<u64>,
    pub rollback_enabled: bool,
    pub auto_scrolling: bool,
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
        target_hwnd: Option<u64>,
        rollback_enabled: bool,
        initial: RgbaImage,
        upd: &StitchUpdate,
    ) -> Self {
        let mut s = Self {
            language,
            target_hwnd,
            rollback_enabled,
            auto_scrolling: false,
            step_in_flight: false,
            consecutive_duplicates: 0,
            status_text: String::new(),
            preview_handle: None,
            total_width: initial.width,
            total_height: initial.height,
        };
        s.apply_update(upd, initial, false);
        s
    }

    pub fn apply_update(&mut self, upd: &StitchUpdate, preview: RgbaImage, end_reached: bool) {
        self.total_width = preview.width;
        self.total_height = preview.height;
        // Downscale display preview to keep UI RAM & GPU texture size tiny even for 20,000px-tall captures.
        let disp = downscale_rgba_fit(&preview, 640, 2400);
        self.preview_handle = Some(iced_image::Handle::from_rgba(
            disp.width,
            disp.height,
            disp.pixels,
        ));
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
            text(tr(lang, "长截图拼接器", "Long Screenshot Stitcher"))
                .size(15)
                .color(Color::WHITE),
            text(state.status_text.as_str())
                .size(11.5)
                .color(Color::from_rgb8(148, 163, 184)),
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
                "滚动目标窗口后按空格采帧，或点击自动滚动",
                "Scroll target window then press Space or Auto-Scroll",
            ))
            .size(13)
            .color(Color::from_rgb8(148, 163, 184))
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
    .style(|_| container::Style {
        background: Some(Background::Color(Color::from_rgb8(9, 11, 16))),
        border: Border {
            color: Color::from_rgba8(148, 163, 184, 0.25),
            width: 1.0,
            radius: 8.0.into(),
        },
        ..Default::default()
    });

    let actions = row![
        ls_btn(
            tr(lang, "采集一帧 (空格)", "Capture Frame (Space)"),
            true,
            false,
            LongshotMessage::CaptureStep
        ),
        ls_btn(
            if state.auto_scrolling {
                tr(lang, "停止自动滚动", "Stop Auto-Scroll")
            } else {
                tr(lang, "开始自动滚动", "Start Auto-Scroll")
            },
            false,
            false,
            LongshotMessage::ToggleAutoScroll
        ),
        Space::new().width(Length::Fill),
        ls_btn(
            tr(lang, "贴图", "Pin"),
            false,
            false,
            LongshotMessage::FinishPin
        ),
        ls_btn(
            tr(lang, "复制", "Copy"),
            false,
            false,
            LongshotMessage::FinishCopy
        ),
        ls_btn(
            tr(lang, "保存 PNG", "Save PNG"),
            false,
            false,
            LongshotMessage::FinishSavePng
        ),
        ls_btn(
            tr(lang, "保存 PDF", "Save PDF"),
            false,
            false,
            LongshotMessage::FinishSavePdf
        ),
        ls_btn(
            tr(lang, "取消", "Cancel"),
            false,
            true,
            LongshotMessage::Cancel
        ),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    container(column![header, preview_box, actions].spacing(10))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(12)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgb8(15, 17, 23))),
            ..Default::default()
        })
        .into()
}

fn ls_btn<'a>(
    label: &'a str,
    primary: bool,
    danger: bool,
    msg: LongshotMessage,
) -> Element<'a, LongshotMessage> {
    button(text(label).size(12))
        .padding([5, 9])
        .on_press(msg)
        .style(move |_theme: &Theme, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if primary {
                if hovered {
                    Color::from_rgb8(59, 130, 246)
                } else {
                    Color::from_rgb8(37, 99, 235)
                }
            } else if danger {
                if hovered {
                    Color::from_rgb8(220, 38, 38)
                } else {
                    Color::from_rgb8(153, 27, 27)
                }
            } else if hovered {
                Color::from_rgb8(51, 65, 85)
            } else {
                Color::from_rgb8(30, 41, 59)
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: Color::from_rgb8(248, 250, 252),
                border: Border {
                    color: Color::from_rgba8(148, 163, 184, 0.25),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}
