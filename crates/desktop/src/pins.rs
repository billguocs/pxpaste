use std::time::Instant;

use iced::mouse;
use iced::widget::{
    button, canvas, column, container, image as iced_image, mouse_area, opaque, pin, row,
    scrollable, stack, text, Space,
};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme,
};
use pxpaste_core::annotation::{AnnotationKind, AnnotationObject};
use pxpaste_core::document::RgbaImage;
use pxpaste_core::geometry::{LogicalRect, PointF64};
use pxpaste_core::pin::{PinContent, PinGroup, PinItem};
use pxpaste_media::ocr::OcrResult;

use crate::i18n::tr;
use crate::overlay_draw::{rgba_to_iced, PALETTE};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinTool {
    Rect,
    Arrow,
    Highlighter,
    Mosaic,
    Blur,
    Erase,
    AutoMosaic,
    Step,
}

#[derive(Debug, Clone)]
pub enum PinMessage {
    StartDrag,
    DoubleClicked,
    WheelScrolled { delta_y: f32, ctrl: bool },
    RightClicked(Point),
    CloseMenu,
    CanvasPressed(PointF64),
    CanvasMoved(PointF64),
    CanvasReleased,
    SelectTool(PinTool),
    SelectColor(usize),
    ToggleAnnotate,
    ToggleOcrSelect,
    ScanBarcodes,
    CopyPin,
    CopyText(String),
    CopyFormulaFormat(String),
    SaveAs,
    SavePdf,
    ResetZoom,
    ToggleClickThrough,
    MoveToGroup(String),
    Undo,
    Redo,
    ClosePin,
}

pub struct PinViewState {
    pub pin: PinItem,
    pub language: String,
    pub groups: Vec<PinGroup>,
    pub image_handle: Option<iced_image::Handle>,
    pub source_width: u32,
    pub source_height: u32,
    pub annotating: bool,
    pub ocr_select_mode: bool,
    pub ocr_data: Option<OcrResult>,
    pub selected_ocr_text: String,
    pub selected_ocr_boxes: Vec<LogicalRect>,
    pub ocr_drag_start: Option<PointF64>,
    pub active_tool: PinTool,
    pub active_color_idx: usize,
    pub step_counter: u32,
    pub drag_start_doc: Option<PointF64>,
    pub draft_ann: Option<AnnotationObject>,
    pub drag_rect_doc: Option<LogicalRect>,
    pub menu_open: bool,
    pub menu_pos: Point,
    pub hud: Option<(String, Instant)>,
    pub source_closed: bool,
}

impl PinViewState {
    pub fn new(
        pin: PinItem,
        initial_image: Option<RgbaImage>,
        groups: Vec<PinGroup>,
        language: String,
    ) -> Self {
        let (sw, sh, handle) = if let Some(img) = initial_image {
            let w = img.width;
            let h = img.height;
            (w, h, Some(iced_image::Handle::from_rgba(w, h, img.pixels)))
        } else {
            (
                pin.base_width.round().max(1.0) as u32,
                pin.base_height.round().max(1.0) as u32,
                None,
            )
        };

        Self {
            pin,
            language,
            groups,
            image_handle: handle,
            source_width: sw,
            source_height: sh,
            annotating: false,
            ocr_select_mode: false,
            ocr_data: None,
            selected_ocr_text: String::new(),
            selected_ocr_boxes: Vec::new(),
            ocr_drag_start: None,
            active_tool: PinTool::Rect,
            active_color_idx: 0,
            step_counter: 1,
            drag_start_doc: None,
            draft_ann: None,
            drag_rect_doc: None,
            menu_open: false,
            menu_pos: Point::ORIGIN,
            hud: None,
            source_closed: false,
        }
    }

    pub fn set_image(&mut self, img: RgbaImage) {
        self.source_width = img.width;
        self.source_height = img.height;
        self.image_handle = Some(iced_image::Handle::from_rgba(
            img.width, img.height, img.pixels,
        ));
    }

    pub fn show_hud(&mut self, msg: impl Into<String>) {
        self.hud = Some((msg.into(), Instant::now()));
    }

    pub fn is_live_window(&self) -> bool {
        matches!(self.pin.content, PinContent::LiveWindow { .. }) && !self.source_closed
    }

    pub fn active_color(&self) -> pxpaste_core::annotation::RgbaColor {
        PALETTE[self.active_color_idx % PALETTE.len()]
    }
}

#[derive(Default)]
struct PinCanvasState {
    last_click_at: Option<Instant>,
    last_click_pos: Option<Point>,
    ctrl_held: bool,
}

struct PinImageCanvas<'a> {
    state: &'a PinViewState,
}

impl canvas::Program<PinMessage> for PinImageCanvas<'_> {
    type State = PinCanvasState;

    fn update(
        &self,
        cs: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<PinMessage>> {
        match event {
            canvas::Event::Keyboard(iced::keyboard::Event::ModifiersChanged(mods)) => {
                cs.ctrl_held = mods.command();
                None
            }
            canvas::Event::Mouse(me) => match me {
                mouse::Event::WheelScrolled { delta } => {
                    let dy = match delta {
                        mouse::ScrollDelta::Lines { y, .. } => *y,
                        mouse::ScrollDelta::Pixels { y, .. } => *y / 24.0,
                    };
                    if dy.abs() > 0.001 {
                        Some(
                            canvas::Action::publish(PinMessage::WheelScrolled {
                                delta_y: dy,
                                ctrl: cs.ctrl_held,
                            })
                            .and_capture(),
                        )
                    } else {
                        None
                    }
                }
                mouse::Event::ButtonPressed(mouse::Button::Right) => {
                    let pos = cursor.position_in(bounds)?;
                    Some(canvas::Action::publish(PinMessage::RightClicked(pos)).and_capture())
                }
                mouse::Event::ButtonPressed(mouse::Button::Left) => {
                    let pos = cursor.position_in(bounds)?;
                    if self.state.menu_open {
                        return Some(canvas::Action::publish(PinMessage::CloseMenu).and_capture());
                    }
                    if self.state.annotating || self.state.ocr_select_mode {
                        let doc_pt = PointF64::new(
                            (pos.x as f64 / bounds.width.max(1.0) as f64)
                                * self.state.source_width as f64,
                            (pos.y as f64 / bounds.height.max(1.0) as f64)
                                * self.state.source_height as f64,
                        );
                        return Some(
                            canvas::Action::publish(PinMessage::CanvasPressed(doc_pt))
                                .and_capture(),
                        );
                    }
                    let now = Instant::now();
                    let is_dbl = cs
                        .last_click_at
                        .zip(cs.last_click_pos)
                        .map(|(t, p)| {
                            now.duration_since(t).as_millis() < 320
                                && (p.x - pos.x).hypot(p.y - pos.y) < 8.0
                        })
                        .unwrap_or(false);
                    cs.last_click_at = Some(now);
                    cs.last_click_pos = Some(pos);
                    if is_dbl {
                        Some(canvas::Action::publish(PinMessage::DoubleClicked).and_capture())
                    } else {
                        Some(canvas::Action::publish(PinMessage::StartDrag).and_capture())
                    }
                }
                mouse::Event::CursorMoved { .. } => {
                    if !self.state.annotating && !self.state.ocr_select_mode {
                        return None;
                    }
                    let pos = cursor.position_in(bounds)?;
                    let doc_pt = PointF64::new(
                        (pos.x as f64 / bounds.width.max(1.0) as f64)
                            * self.state.source_width as f64,
                        (pos.y as f64 / bounds.height.max(1.0) as f64)
                            * self.state.source_height as f64,
                    );
                    Some(canvas::Action::publish(PinMessage::CanvasMoved(doc_pt)))
                }
                mouse::Event::ButtonReleased(mouse::Button::Left) => {
                    if !self.state.annotating && !self.state.ocr_select_mode {
                        return None;
                    }
                    Some(canvas::Action::publish(PinMessage::CanvasReleased).and_capture())
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        if self.state.image_handle.is_none() {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::from_rgb8(15, 18, 26));
        }

        let sx = bounds.width as f64 / self.state.source_width.max(1) as f64;
        let sy = bounds.height as f64 / self.state.source_height.max(1) as f64;

        // OCR lines & selected words overlay
        if self.state.ocr_select_mode {
            if let Some(ref ocr) = self.state.ocr_data {
                for line in &ocr.lines {
                    frame.stroke_rectangle(
                        Point::new((line.bounds.x * sx) as f32, (line.bounds.y * sy) as f32),
                        Size::new(
                            (line.bounds.width * sx) as f32,
                            (line.bounds.height * sy) as f32,
                        ),
                        canvas::Stroke::default()
                            .with_color(Color::from_rgba8(56, 189, 248, 0.45))
                            .with_width(1.0),
                    );
                }
                for b in &self.state.selected_ocr_boxes {
                    frame.fill_rectangle(
                        Point::new((b.x * sx) as f32, (b.y * sy) as f32),
                        Size::new((b.width * sx) as f32, (b.height * sy) as f32),
                        Color::from_rgba8(59, 130, 246, 0.35),
                    );
                }
            }
        }

        // Draft erase / auto-mosaic rectangle
        if let Some(rect) = self.state.drag_rect_doc {
            let color = if self.state.active_tool == PinTool::Erase {
                Color::from_rgb8(244, 63, 94)
            } else {
                Color::from_rgb8(245, 158, 11)
            };
            frame.stroke_rectangle(
                Point::new((rect.x * sx) as f32, (rect.y * sy) as f32),
                Size::new((rect.width * sx) as f32, (rect.height * sy) as f32),
                canvas::Stroke::default().with_color(color).with_width(2.0),
            );
        }

        // Draft annotation preview
        if let Some(ref ann) = self.state.draft_ann {
            let col = rgba_to_iced(ann.color, ann.opacity);
            match &ann.kind {
                AnnotationKind::Rect {
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | AnnotationKind::Mosaic {
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | AnnotationKind::Blur {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    frame.stroke_rectangle(
                        Point::new((*x * sx) as f32, (*y * sy) as f32),
                        Size::new((*width * sx) as f32, (*height * sy) as f32),
                        canvas::Stroke::default().with_color(col).with_width(2.2),
                    );
                }
                AnnotationKind::Arrow { x1, y1, x2, y2, .. } => {
                    let p1 = Point::new((*x1 * sx) as f32, (*y1 * sy) as f32);
                    let p2 = Point::new((*x2 * sx) as f32, (*y2 * sy) as f32);
                    frame.stroke(
                        &canvas::Path::line(p1, p2),
                        canvas::Stroke::default().with_color(col).with_width(2.5),
                    );
                }
                AnnotationKind::Freehand { points, .. } if points.len() >= 2 => {
                    let path = canvas::Path::new(|b| {
                        for (i, pt) in points.iter().enumerate() {
                            let lp = Point::new((pt.x * sx) as f32, (pt.y * sy) as f32);
                            if i == 0 {
                                b.move_to(lp);
                            } else {
                                b.line_to(lp);
                            }
                        }
                    });
                    frame.stroke(
                        &path,
                        canvas::Stroke::default()
                            .with_color(rgba_to_iced(ann.color, 0.4))
                            .with_width(12.0),
                    );
                }
                _ => {}
            }
        }

        // Crisp border indicator
        let border_col = if self.state.pin.click_through {
            Color::from_rgba8(245, 158, 11, 0.85)
        } else if self.state.annotating || self.state.ocr_select_mode {
            Color::from_rgb8(56, 189, 248)
        } else {
            Color::from_rgba8(148, 163, 184, 0.4)
        };
        frame.stroke_rectangle(
            Point::new(0.5, 0.5),
            Size::new(
                (bounds.width - 1.0).max(1.0),
                (bounds.height - 1.0).max(1.0),
            ),
            canvas::Stroke::default()
                .with_color(border_col)
                .with_width(if self.state.annotating { 2.0 } else { 1.0 }),
        );

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        _bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.state.annotating || self.state.ocr_select_mode {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::Grab
        }
    }
}

pub fn view_pin(state: &PinViewState) -> Element<'_, PinMessage> {
    let lang = &state.language;
    let mut layers: Vec<Element<'_, PinMessage>> = match &state.pin.content {
        PinContent::Image { .. } | PinContent::LiveWindow { .. } => {
            let overlay_canvas: Element<'_, PinMessage> = canvas(PinImageCanvas { state })
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
            if let Some(ref handle) = state.image_handle {
                let bg_img: Element<'_, PinMessage> = container(
                    iced_image::Image::new(handle.clone())
                        .width(Length::Fill)
                        .height(Length::Fill)
                        .content_fit(iced::ContentFit::Fill)
                        .opacity(state.pin.opacity as f32),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgb8(15, 18, 26))),
                    ..Default::default()
                })
                .into();
                vec![bg_img, overlay_canvas]
            } else {
                vec![overlay_canvas]
            }
        }
        PinContent::Text {
            text: content,
            font_size,
        } => {
            let body = container(
                scrollable(
                    text(content.as_str())
                        .size(*font_size as f32)
                        .color(Color::from_rgb8(241, 245, 249)),
                )
                .width(Length::Fill)
                .height(Length::Fill),
            )
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| card_style());
            vec![wrap_card_events(body.into())]
        }
        PinContent::Color {
            r,
            g,
            b,
            hex,
            rgb,
            hsl,
        } => {
            let swatch_color = Color::from_rgb8(*r, *g, *b);
            let card = column![
                container(Space::new())
                    .width(Length::Fill)
                    .height(Length::FillPortion(2))
                    .style(move |_| container::Style {
                        background: Some(Background::Color(swatch_color)),
                        ..Default::default()
                    }),
                container(
                    column![
                        pin_small_btn(hex, PinMessage::CopyText(hex.clone())),
                        pin_small_btn(rgb, PinMessage::CopyText(rgb.clone())),
                        pin_small_btn(hsl, PinMessage::CopyText(hsl.clone())),
                    ]
                    .spacing(4)
                )
                .padding(8)
                .width(Length::Fill)
                .style(|_| card_style()),
            ]
            .width(Length::Fill)
            .height(Length::Fill);
            vec![wrap_card_events(card.into())]
        }
        PinContent::Files { paths } => {
            let mut list = column![text(format!(
                "{} ({})",
                tr(lang, "已贴图文件", "Pinned Files"),
                paths.len()
            ))
            .size(13)
            .color(Color::from_rgb8(147, 197, 253))]
            .spacing(4);
            for p in paths {
                list = list.push(
                    text(p.as_str())
                        .size(11.5)
                        .color(Color::from_rgb8(226, 232, 240)),
                );
            }
            let body = container(scrollable(list))
                .padding(10)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_| card_style());
            vec![wrap_card_events(body.into())]
        }
        PinContent::Formula { latex, font_size } => {
            let body = container(
                column![
                    text(tr(lang, "LaTeX 公式贴图", "LaTeX Formula Pin"))
                        .size(11.5)
                        .color(Color::from_rgb8(147, 197, 253)),
                    scrollable(
                        text(latex.as_str())
                            .size(*font_size as f32)
                            .color(Color::from_rgb8(248, 250, 252))
                    )
                    .height(Length::Fill),
                    row![
                        pin_small_btn("LaTeX", PinMessage::CopyText(latex.clone())),
                        pin_small_btn("Word OMML", PinMessage::CopyFormulaFormat("omml".into())),
                        pin_small_btn("Typst", PinMessage::CopyFormulaFormat("typst".into())),
                    ]
                    .spacing(6),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| card_style());
            vec![wrap_card_events(body.into())]
        }
        PinContent::Html { plain_fallback, .. } => {
            let body = container(scrollable(
                text(plain_fallback.as_str())
                    .size(13)
                    .color(Color::from_rgb8(241, 245, 249)),
            ))
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| card_style());
            vec![wrap_card_events(body.into())]
        }
        PinContent::Animated { blob_path, .. } => {
            let body = container(
                text(format!("Animated: {blob_path}"))
                    .size(12)
                    .color(Color::from_rgb8(226, 232, 240)),
            )
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| card_style());
            vec![wrap_card_events(body.into())]
        }
    };

    // HUD pill (zoom / opacity / status)
    if let Some((ref msg, ts)) = state.hud {
        if ts.elapsed().as_millis() < 1800 || state.source_closed {
            let hud = container(text(msg.as_str()).size(12).color(Color::WHITE))
                .padding([4, 9])
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.88))),
                    border: Border {
                        color: Color::from_rgba8(148, 163, 184, 0.35),
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..Default::default()
                });
            layers.push(pin(hud).x(8.0).y(8.0).into());
        }
    }

    // Annotation mini-toolbar on Image Pin
    if state.annotating && matches!(state.pin.content, PinContent::Image { .. }) {
        let tools = [
            (PinTool::Rect, tr(lang, "矩形", "Rect")),
            (PinTool::Arrow, tr(lang, "箭头", "Arrow")),
            (PinTool::Highlighter, tr(lang, "荧光", "Mark")),
            (PinTool::Mosaic, tr(lang, "马赛克", "Mosaic")),
            (PinTool::Blur, tr(lang, "模糊", "Blur")),
            (PinTool::Erase, tr(lang, "消除", "Erase")),
            (PinTool::AutoMosaic, tr(lang, "同款码", "AutoM")),
            (PinTool::Step, tr(lang, "序号", "1.2")),
        ];
        let mut bar = row![].spacing(4).align_y(Alignment::Center);
        for (tool, lbl) in tools {
            bar = bar.push(pin_tool_btn(
                lbl,
                state.active_tool == tool,
                PinMessage::SelectTool(tool),
            ));
        }
        for (idx, col) in PALETTE.iter().take(5).enumerate() {
            let c = rgba_to_iced(*col, 1.0);
            let active = idx == state.active_color_idx;
            bar = bar.push(
                button(Space::new().width(12).height(12))
                    .padding(0)
                    .on_press(PinMessage::SelectColor(idx))
                    .style(move |_, _| button::Style {
                        background: Some(Background::Color(c)),
                        border: Border {
                            color: if active {
                                Color::from_rgb8(56, 189, 248)
                            } else {
                                Color::WHITE
                            },
                            width: if active { 2.0 } else { 0.8 },
                            radius: 6.0.into(),
                        },
                        ..Default::default()
                    }),
            );
        }
        bar = bar
            .push(pin_small_btn(tr(lang, "撤销", "Undo"), PinMessage::Undo))
            .push(pin_small_btn(tr(lang, "重做", "Redo"), PinMessage::Redo))
            .push(pin_tool_btn(
                tr(lang, "完成", "Done"),
                true,
                PinMessage::ToggleAnnotate,
            ));

        let bar_card = container(bar).padding([5, 8]).style(|_| card_style());
        let bar_y = (state.pin.display_height() as f32 - 42.0).max(6.0);
        layers.push(pin(opaque(bar_card)).x(6.0).y(bar_y).into());
    }

    // OCR quick copy bar when words selected
    if state.ocr_select_mode && !state.selected_ocr_text.is_empty() {
        let qbar = container(
            row![
                pin_tool_btn(
                    tr(lang, "复制划选文字", "Copy Selected Text"),
                    true,
                    PinMessage::CopyText(state.selected_ocr_text.clone()),
                ),
                pin_small_btn(
                    tr(lang, "退出划词", "Exit OCR"),
                    PinMessage::ToggleOcrSelect
                ),
            ]
            .spacing(6),
        )
        .padding([5, 8])
        .style(|_| card_style());
        layers.push(pin(opaque(qbar)).x(8.0).y(36.0).into());
    }

    // Floating Right-Click Context Menu
    if state.menu_open {
        let is_img = matches!(state.pin.content, PinContent::Image { .. });
        let mut items = column![menu_btn(
            tr(lang, "复制 (Ctrl+C)", "Copy (Ctrl+C)"),
            false,
            PinMessage::CopyPin
        )]
        .spacing(2);

        if is_img {
            items = items
                .push(menu_btn(
                    tr(lang, "另存为... (Ctrl+S)", "Save As... (Ctrl+S)"),
                    false,
                    PinMessage::SaveAs,
                ))
                .push(menu_btn(
                    tr(lang, "导出 PDF...", "Export PDF..."),
                    false,
                    PinMessage::SavePdf,
                ))
                .push(menu_btn(
                    if state.annotating {
                        tr(lang, "退出标注模式", "Stop Annotating")
                    } else {
                        tr(lang, "标注 / 消除 / 同款马赛克", "Annotate / Erase / AutoM")
                    },
                    false,
                    PinMessage::ToggleAnnotate,
                ))
                .push(menu_btn(
                    if state.ocr_select_mode {
                        tr(lang, "退出 OCR 划词", "Exit OCR Text Select")
                    } else {
                        tr(lang, "识别并划选文字 (OCR)", "Select Text (OCR)")
                    },
                    false,
                    PinMessage::ToggleOcrSelect,
                ))
                .push(menu_btn(
                    tr(lang, "识别二维码 / 条码", "Scan QR / Barcodes"),
                    false,
                    PinMessage::ScanBarcodes,
                ));
        }

        items = items
            .push(menu_btn(
                tr(lang, "重置缩放 (100%)", "Reset Zoom (100%)"),
                false,
                PinMessage::ResetZoom,
            ))
            .push(menu_btn(
                if state.pin.click_through {
                    tr(lang, "关闭鼠标穿透", "Disable Click-Through")
                } else {
                    tr(lang, "开启鼠标穿透", "Enable Click-Through")
                },
                false,
                PinMessage::ToggleClickThrough,
            ));

        if state.groups.len() > 1 {
            for g in &state.groups {
                let mark = if g.id == state.pin.group_id {
                    " ✓"
                } else {
                    ""
                };
                items = items.push(menu_btn(
                    format!("{}: {}{mark}", tr(lang, "分组", "Group"), g.name),
                    false,
                    PinMessage::MoveToGroup(g.id.clone()),
                ));
            }
        }

        items = items.push(menu_btn(
            tr(lang, "关闭贴图 (Esc)", "Close Pin (Esc)"),
            true,
            PinMessage::ClosePin,
        ));

        let menu_card = container(items)
            .width(Length::Fixed(196.0))
            .padding(6)
            .style(|_| container::Style {
                background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.96))),
                border: Border {
                    color: Color::from_rgba8(148, 163, 184, 0.4),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            });

        let mx = state
            .menu_pos
            .x
            .clamp(4.0, (state.pin.display_width() as f32 - 202.0).max(4.0));
        let my = state
            .menu_pos
            .y
            .clamp(4.0, (state.pin.display_height() as f32 - 220.0).max(4.0));
        layers.push(pin(opaque(menu_card)).x(mx).y(my).into());
    }

    stack(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn wrap_card_events<'a>(inner: Element<'a, PinMessage>) -> Element<'a, PinMessage> {
    mouse_area(inner)
        .on_press(PinMessage::StartDrag)
        .on_double_click(PinMessage::DoubleClicked)
        .on_right_press(PinMessage::RightClicked(Point::new(12.0, 12.0)))
        .into()
}

fn card_style() -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba8(18, 22, 32, 0.95))),
        border: Border {
            color: Color::from_rgba8(148, 163, 184, 0.32),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

fn pin_small_btn<'a>(label: impl Into<String>, msg: PinMessage) -> Element<'a, PinMessage> {
    pin_tool_btn(label, false, msg)
}

fn pin_tool_btn<'a>(
    label: impl Into<String>,
    active: bool,
    msg: PinMessage,
) -> Element<'a, PinMessage> {
    button(text(label.into()).size(11.5))
        .padding([3, 7])
        .on_press(msg)
        .style(move |_theme: &Theme, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if active {
                Color::from_rgb8(37, 99, 235)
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
                    radius: 4.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn menu_btn<'a>(
    label: impl Into<String>,
    danger: bool,
    msg: PinMessage,
) -> Element<'a, PinMessage> {
    button(text(label.into()).size(12))
        .width(Length::Fill)
        .padding([5, 8])
        .on_press(msg)
        .style(move |_theme: &Theme, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if hovered {
                if danger {
                    Color::from_rgb8(185, 28, 28)
                } else {
                    Color::from_rgb8(37, 99, 235)
                }
            } else {
                Color::TRANSPARENT
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if danger && !hovered {
                    Color::from_rgb8(252, 165, 165)
                } else {
                    Color::from_rgb8(241, 245, 249)
                },
                border: Border {
                    radius: 5.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })
        .into()
}
