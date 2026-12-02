use iced::widget::{button, container, mouse_area, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};

use crate::i18n::tr;

#[derive(Debug, Clone)]
pub enum DockMessage {
    StartDrag,
    Capture,
    PinClipboard,
    RestoreLastClosed,
    OpenDashboard,
    HideDock,
}

pub fn view_dock(lang: &str) -> Element<'_, DockMessage> {
    let drag_handle = mouse_area(
        container(text("⋮⋮").size(14).color(Color::from_rgb8(148, 163, 184))).padding([4, 6]),
    )
    .on_press(DockMessage::StartDrag);

    let dock_row = row![
        drag_handle,
        dock_btn(tr(lang, "截图", "Cap"), true, DockMessage::Capture),
        dock_btn(tr(lang, "贴图", "Pin"), false, DockMessage::PinClipboard),
        dock_btn(
            tr(lang, "恢复", "Undo"),
            false,
            DockMessage::RestoreLastClosed
        ),
        dock_btn(tr(lang, "主面板", "App"), false, DockMessage::OpenDashboard),
        dock_btn("✕", false, DockMessage::HideDock),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    container(dock_row)
        .width(Length::Fill)
        .height(Length::Fill)
        .center_x(Length::Fill)
        .center_y(Length::Fill)
        .padding([6, 10])
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.94))),
            border: Border {
                color: Color::from_rgba8(148, 163, 184, 0.35),
                width: 1.0,
                radius: 22.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn dock_btn<'a>(label: &'a str, accent: bool, msg: DockMessage) -> Element<'a, DockMessage> {
    button(text(label).size(12))
        .padding([4, 9])
        .on_press(msg)
        .style(move |_theme: &Theme, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if accent {
                if hovered {
                    Color::from_rgb8(59, 130, 246)
                } else {
                    Color::from_rgb8(37, 99, 235)
                }
            } else if hovered {
                Color::from_rgba8(51, 65, 85, 0.95)
            } else {
                Color::from_rgba8(30, 41, 59, 0.85)
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: Color::from_rgb8(248, 250, 252),
                border: Border {
                    color: Color::from_rgba8(148, 163, 184, 0.25),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}
