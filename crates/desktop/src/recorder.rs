use iced::widget::{
    button, checkbox, column, container, image as iced_image, row, slider, text, Space,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};
use pxpaste_app::ops::RecordingSummary;
use pxpaste_core::document::RgbaImage;

use crate::i18n::tr;
use crate::theme_ui::palette;

#[derive(Debug, Clone)]
pub enum RecorderMessage {
    TogglePlay,
    ScrubChanged(usize),
    TrimInChanged(usize),
    TrimOutChanged(usize),
    ToggleOverlays(bool),
    ExportFormat(String),
}

pub struct RecorderViewState {
    pub language: String,
    pub summary: RecordingSummary,
    pub current_idx: usize,
    pub in_idx: usize,
    pub out_idx: usize,
    pub playing: bool,
    pub apply_overlays: bool,
    pub frame_handle: Option<iced_image::Handle>,
    pub export_status: String,
}

impl RecorderViewState {
    pub fn new(
        language: String,
        summary: RecordingSummary,
        first_frame: Option<RgbaImage>,
    ) -> Self {
        let max_idx = summary.frame_count.saturating_sub(1);
        let handle =
            first_frame.map(|f| iced_image::Handle::from_rgba(f.width, f.height, f.pixels));
        Self {
            language,
            summary,
            current_idx: 0,
            in_idx: 0,
            out_idx: max_idx,
            playing: false,
            apply_overlays: true,
            frame_handle: handle,
            export_status: String::new(),
        }
    }

    pub fn set_frame(&mut self, idx: usize, img: RgbaImage) {
        self.current_idx = idx;
        self.frame_handle = Some(iced_image::Handle::from_rgba(
            img.width, img.height, img.pixels,
        ));
    }

    pub fn trim_range_ms(&self) -> pxpaste_media::recorder::TrimRange {
        let max_idx = self.summary.frame_count.saturating_sub(1).max(1) as f64;
        let start_ms =
            ((self.in_idx as f64 / max_idx) * self.summary.duration_ms as f64).round() as u64;
        let end_ms =
            ((self.out_idx as f64 / max_idx) * self.summary.duration_ms as f64).round() as u64;
        pxpaste_media::recorder::TrimRange { start_ms, end_ms }
    }
}

pub fn view_recorder(state: &RecorderViewState) -> Element<'_, RecorderMessage> {
    let lang = &state.language;
    let max_idx = state.summary.frame_count.saturating_sub(1);
    let meta = format!(
        "{}×{} · {} {} · {:.2}s · {} fps · {}={}",
        state.summary.width,
        state.summary.height,
        state.summary.frame_count,
        tr(lang, "帧", "frames"),
        state.summary.duration_ms as f64 / 1000.0,
        state.summary.fps,
        tr(lang, "音频", "audio"),
        if state.summary.has_audio {
            tr(lang, "有", "yes")
        } else {
            tr(lang, "无", "no")
        }
    );

    let header = row![
        column![
            text(tr(lang, "录屏回放与首尾剪辑", "Recording Playback & Trim"))
                .size(16)
                .style(|theme: &Theme| text::Style {
                    color: Some(palette(matches!(theme, Theme::Light)).text_primary),
                }),
            text(meta).size(12).style(|theme: &Theme| text::Style {
                color: Some(palette(matches!(theme, Theme::Light)).text_muted),
            }),
        ]
        .spacing(2),
        Space::new().width(Length::Fill),
        checkbox(state.apply_overlays)
            .label(tr(lang, "显示按键/点击特效", "Show Key/Mouse Overlays"))
            .on_toggle(RecorderMessage::ToggleOverlays)
            .text_size(12),
    ]
    .align_y(Alignment::Center);

    let frame_view: Element<'_, RecorderMessage> = if let Some(ref handle) = state.frame_handle {
        iced_image::Image::new(handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        text(tr(lang, "正在加载帧...", "Loading frame..."))
            .style(|theme: &Theme| text::Style {
                color: Some(palette(matches!(theme, Theme::Light)).text_muted),
            })
            .into()
    };

    let stage = container(frame_view)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .padding(8)
        .style(|theme: &Theme| {
            let p = palette(matches!(theme, Theme::Light));
            container::Style {
                background: Some(Background::Color(p.surface_alt)),
                border: Border {
                    color: p.border,
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }
        });

    let scrub_max = max_idx.max(1) as u32;
    let controls_card = container(
        column![
            row![
                rec_btn(
                    if state.playing {
                        tr(lang, "暂停", "Pause")
                    } else {
                        tr(lang, "播放", "Play")
                    },
                    true,
                    RecorderMessage::TogglePlay
                ),
                slider(0..=scrub_max, state.current_idx as u32, |v| {
                    RecorderMessage::ScrubChanged(v as usize)
                })
                .width(Length::Fill),
                text(format!(
                    "{} / {}",
                    state.current_idx + 1,
                    state.summary.frame_count
                ))
                .size(12)
                .style(|theme: &Theme| text::Style {
                    color: Some(palette(matches!(theme, Theme::Light)).text_secondary),
                }),
            ]
            .spacing(10)
            .align_y(Alignment::Center),
            row![
                column![
                    text(format!(
                        "{} ({})",
                        tr(lang, "起始帧", "Trim In"),
                        state.in_idx
                    ))
                    .size(12)
                    .style(|theme: &Theme| text::Style {
                        color: Some(palette(matches!(theme, Theme::Light)).text_muted),
                    }),
                    slider(0..=scrub_max, state.in_idx as u32, |v| {
                        RecorderMessage::TrimInChanged(v as usize)
                    }),
                ]
                .width(Length::Fill)
                .spacing(4),
                column![
                    text(format!(
                        "{} ({})",
                        tr(lang, "结束帧", "Trim Out"),
                        state.out_idx
                    ))
                    .size(12)
                    .style(|theme: &Theme| text::Style {
                        color: Some(palette(matches!(theme, Theme::Light)).text_muted),
                    }),
                    slider(0..=scrub_max, state.out_idx as u32, |v| {
                        RecorderMessage::TrimOutChanged(v as usize)
                    }),
                ]
                .width(Length::Fill)
                .spacing(4),
            ]
            .spacing(14),
        ]
        .spacing(10),
    )
    .padding(12)
    .style(|theme: &Theme| {
        let p = palette(matches!(theme, Theme::Light));
        container::Style {
            background: Some(Background::Color(p.card_bg)),
            border: Border {
                color: p.border,
                width: 1.0,
                radius: 8.0.into(),
            },
            ..Default::default()
        }
    });

    let footer = row![
        text(state.export_status.as_str())
            .size(12)
            .style(|theme: &Theme| text::Style {
                color: Some(palette(matches!(theme, Theme::Light)).text_muted),
            }),
        Space::new().width(Length::Fill),
        rec_btn(
            tr(lang, "导出 GIF", "Export GIF"),
            false,
            RecorderMessage::ExportFormat("gif".into())
        ),
        rec_btn(
            tr(lang, "导出 WebP", "Export WebP"),
            false,
            RecorderMessage::ExportFormat("webp".into())
        ),
        rec_btn(
            tr(lang, "导出 MP4", "Export MP4"),
            true,
            RecorderMessage::ExportFormat("mp4".into())
        ),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    container(column![header, stage, controls_card, footer].spacing(12))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(16)
        .style(|theme: &Theme| {
            let p = palette(matches!(theme, Theme::Light));
            container::Style {
                background: Some(Background::Color(p.window_bg)),
                ..Default::default()
            }
        })
        .into()
}

fn rec_btn<'a>(
    label: &'a str,
    primary: bool,
    msg: RecorderMessage,
) -> Element<'a, RecorderMessage> {
    button(text(label).size(12.5))
        .padding([6, 12])
        .on_press(msg)
        .style(move |theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if primary {
                if hovered {
                    Color::from_rgb8(59, 130, 246)
                } else {
                    p.accent
                }
            } else if hovered {
                p.btn_hover
            } else {
                p.btn_bg
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if primary { Color::WHITE } else { p.btn_text },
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
