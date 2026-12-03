use iced::widget::{button, container, mouse_area, row, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Theme};

use crate::i18n::tr;
use crate::theme_ui::palette;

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
        container(text("⋮⋮").size(14).style(|theme: &Theme| text::Style {
            color: Some(palette(matches!(theme, Theme::Light)).text_muted),
        }))
        .padding([4, 6]),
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
        .style(|theme: &Theme| {
            let p = palette(matches!(theme, Theme::Light));
            container::Style {
                background: Some(Background::Color(p.card_bg)),
                border: Border {
                    color: p.border,
                    width: 1.0,
                    radius: 22.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn dock_btn<'a>(label: &'a str, accent: bool, msg: DockMessage) -> Element<'a, DockMessage> {
    button(text(label).size(12))
        .padding([4, 9])
        .on_press(msg)
        .style(move |theme: &Theme, status| {
            let p = palette(matches!(theme, Theme::Light));
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if accent {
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
                text_color: if accent { Color::WHITE } else { p.btn_text },
                border: Border {
                    color: p.border,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}
