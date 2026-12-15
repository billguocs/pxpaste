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
    play_start: std::time::Instant,
    play_offset: u64,
    pub pending_frame: Option<usize>,
    pub previous_frame: Option<iced_image::Handle>,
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
            play_start: std::time::Instant::now(),
            play_offset: 0,
            pending_frame: None,
            previous_frame: None,
            apply_overlays: true,
            frame_handle: handle,
            export_status: String::new(),
        }
    }

    pub fn set_frame(&mut self, idx: usize, img: RgbaImage) {
        self.pending_frame = None;
        self.previous_frame = self.frame_handle.take();
        self.current_idx = idx;
        self.frame_handle = Some(iced_image::Handle::from_rgba(
            img.width, img.height, img.pixels,
        ));
    }

    pub fn toggle_play(&mut self) {
        self.playing = !self.playing;
        self.pending_frame = None;
        if self.playing {
            let start = if self.current_idx < self.in_idx || self.current_idx >= self.out_idx {
                self.in_idx
            } else {
                self.current_idx
            };
            self.play_offset =
                self.summary.timestamps[start] - self.summary.timestamps[self.in_idx];
            self.play_start = std::time::Instant::now();
        }
    }

    pub fn playback_index(&self) -> usize {
        let times = &self.summary.timestamps[self.in_idx..=self.out_idx];
        let elapsed = self.play_offset + self.play_start.elapsed().as_millis() as u64;
        self.in_idx + frame_at(times, elapsed, self.summary.fps)
    }

    pub fn trim_range_ms(&self) -> pxpaste_media::recorder::TrimRange {
        pxpaste_media::recorder::TrimRange {
            start_ms: self.summary.timestamps[self.in_idx],
            end_ms: self.summary.timestamps[self.out_idx],
        }
    }
}

fn frame_at(times: &[u64], elapsed: u64, fps: u32) -> usize {
    let first = times[0];
    let last = times[times.len() - 1];
    let period = last
        .saturating_sub(first)
        .saturating_add((1000 / u64::from(fps.max(1))).max(1));
    let at = first.saturating_add(elapsed % period);
    times.partition_point(|&t| t <= at).saturating_sub(1)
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
        let image = |h: &iced_image::Handle| {
            iced_image::Image::new(h.clone())
                .width(Length::Fill)
                .height(Length::Fill)
        };
        if let Some(previous) = &state.previous_frame {
            iced::widget::stack![image(previous), image(handle)]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            image(handle).into()
        }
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

#[cfg(test)]
mod tests {
    #[test]
    fn playback_follows_irregular_timestamps_and_loops_the_trimmed_range() {
        let times = [180, 215, 310, 350];
        assert_eq!(super::frame_at(&times, 90, 25), 1);
        assert_eq!(super::frame_at(&times, 130, 25), 2);
        assert_eq!(super::frame_at(&times, 205, 25), 3);
        assert_eq!(super::frame_at(&times, 210, 25), 0);
    }
}
