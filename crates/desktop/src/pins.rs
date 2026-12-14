use std::time::Instant;

use iced::mouse;
use iced::widget::{
    button, canvas, column, container, float, image as iced_image, mouse_area, opaque, pin, row,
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
use crate::theme_ui::{palette, UiPalette};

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
    pub is_light: bool,
    pub hovered: bool,
    pub groups: Vec<PinGroup>,
    pub image_handle: Option<iced_image::Handle>,
    pub last_frame_sig: Option<(u32, u32, u64)>,
    pub source_width: u32,
    pub source_height: u32,
    pub annotating: bool,
    pub ocr_select_mode: bool,
    pub barcode_scanning: bool,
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
        is_light: bool,
    ) -> Self {
        let (sw, sh, handle, sig) = if let Some(img) = initial_image {
            let w = img.width;
            let h = img.height;
            let sig = Some((w, h, fast_frame_hash(&img.pixels)));
            (
                w,
                h,
                Some(iced_image::Handle::from_rgba(w, h, img.pixels)),
                sig,
            )
        } else {
            (
                pin.base_width.round().max(1.0) as u32,
                pin.base_height.round().max(1.0) as u32,
                None,
                None,
            )
        };

        Self {
            pin,
            language,
            is_light,
            hovered: false,
            groups,
            image_handle: handle,
            last_frame_sig: sig,
            source_width: sw,
            source_height: sh,
            annotating: false,
            ocr_select_mode: false,
            barcode_scanning: false,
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

    pub fn display_size(&self) -> Size {
        if matches!(self.pin.content, PinContent::LiveWindow { .. }) {
            let (w, h) = PinItem::live_size(self.source_width, self.source_height, self.pin.zoom);
            Size::new(w as f32, h as f32)
        } else {
            Size::new(
                self.pin.display_width().max(60.0) as f32,
                self.pin.display_height().max(40.0) as f32,
            )
        }
    }

    pub fn set_image(&mut self, img: RgbaImage) {
        self.source_width = img.width;
        self.source_height = img.height;
        self.last_frame_sig = Some((img.width, img.height, fast_frame_hash(&img.pixels)));
        self.image_handle = Some(iced_image::Handle::from_rgba(
            img.width, img.height, img.pixels,
        ));
    }

    /// Updates a live-window pin frame while rejecting transient blank DWM glitch frames
    /// and skipping GPU texture re-uploads when pixel content is unchanged (prevents flicker).
    pub fn set_live_frame(&mut self, img: RgbaImage) -> bool {
        if self.image_handle.is_some() && is_frame_all_black(&img.pixels) {
            return false;
        }
        let sig = (img.width, img.height, fast_frame_hash(&img.pixels));
        if self.last_frame_sig == Some(sig) {
            return false;
        }
        self.source_width = img.width;
        self.source_height = img.height;
        self.last_frame_sig = Some(sig);
        self.image_handle = Some(iced_image::Handle::from_rgba(
            img.width, img.height, img.pixels,
        ));
        true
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

        // Crisp border indicator (lights up subtly on hover to indicate Esc will close this pin)
        let border_col = if self.state.pin.click_through {
            Color::from_rgba8(245, 158, 11, 0.85)
        } else if self.state.annotating || self.state.ocr_select_mode || self.state.hovered {
            Color::from_rgb8(56, 189, 248)
        } else {
            Color::from_rgba8(148, 163, 184, 0.45)
        };
        let border_w = if self.state.annotating || self.state.hovered {
            2.0
        } else {
            1.0
        };
        frame.stroke_rectangle(
            Point::new(0.5, 0.5),
            Size::new(
                (bounds.width - 1.0).max(1.0),
                (bounds.height - 1.0).max(1.0),
            ),
            canvas::Stroke::default()
                .with_color(border_col)
                .with_width(border_w),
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
    let pal = palette(state.is_light);
    let hovered = state.hovered;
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
                        .content_fit(
                            if matches!(state.pin.content, PinContent::LiveWindow { .. }) {
                                iced::ContentFit::Contain
                            } else {
                                iced::ContentFit::Fill
                            },
                        )
                        .opacity(state.pin.opacity as f32),
                )
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(pal.window_bg)),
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
                        .color(pal.text_primary),
                )
                .width(Length::Fill)
                .height(Length::Fill),
            )
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| card_style(pal, hovered));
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
                        pin_small_btn(hex, pal, PinMessage::CopyText(hex.clone())),
                        pin_small_btn(rgb, pal, PinMessage::CopyText(rgb.clone())),
                        pin_small_btn(hsl, pal, PinMessage::CopyText(hsl.clone())),
                    ]
                    .spacing(4)
                )
                .padding(8)
                .width(Length::Fill)
                .style(move |_| card_style(pal, hovered)),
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
            .color(pal.accent_text)]
            .spacing(4);
            for p in paths {
                list = list.push(text(p.as_str()).size(11.5).color(pal.text_secondary));
            }
            let body = container(scrollable(list))
                .padding(10)
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| card_style(pal, hovered));
            vec![wrap_card_events(body.into())]
        }
        PinContent::Formula { latex, font_size } => {
            let body = container(
                column![
                    text(tr(lang, "LaTeX 公式贴图", "LaTeX Formula Pin"))
                        .size(11.5)
                        .color(pal.accent_text),
                    scrollable(
                        text(latex.as_str())
                            .size(*font_size as f32)
                            .color(pal.text_primary)
                    )
                    .height(Length::Fill),
                    row![
                        pin_small_btn("LaTeX", pal, PinMessage::CopyText(latex.clone())),
                        pin_small_btn(
                            "Word OMML",
                            pal,
                            PinMessage::CopyFormulaFormat("omml".into())
                        ),
                        pin_small_btn("Typst", pal, PinMessage::CopyFormulaFormat("typst".into())),
                    ]
                    .spacing(6),
                ]
                .spacing(8),
            )
            .padding(12)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| card_style(pal, hovered));
            vec![wrap_card_events(body.into())]
        }
        PinContent::Html { plain_fallback, .. } => {
            let body = container(scrollable(
                text(plain_fallback.as_str())
                    .size(13)
                    .color(pal.text_primary),
            ))
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| card_style(pal, hovered));
            vec![wrap_card_events(body.into())]
        }
        PinContent::Animated { blob_path, .. } => {
            let body = container(
                text(format!("Animated: {blob_path}"))
                    .size(12)
                    .color(pal.text_secondary),
            )
            .padding(10)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| card_style(pal, hovered));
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
                pal,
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
            .push(pin_small_btn(
                tr(lang, "撤销", "Undo"),
                pal,
                PinMessage::Undo,
            ))
            .push(pin_small_btn(
                tr(lang, "重做", "Redo"),
                pal,
                PinMessage::Redo,
            ))
            .push(pin_tool_btn(
                tr(lang, "完成", "Done"),
                true,
                pal,
                PinMessage::ToggleAnnotate,
            ));

        let bar_card = container(bar)
            .padding([5, 8])
            .style(move |_| card_style(pal, false));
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
                    pal,
                    PinMessage::CopyText(state.selected_ocr_text.clone()),
                ),
                pin_small_btn(
                    tr(lang, "退出划词", "Exit OCR"),
                    pal,
                    PinMessage::ToggleOcrSelect
                ),
            ]
            .spacing(6),
        )
        .padding([5, 8])
        .style(move |_| card_style(pal, false));
        layers.push(pin(opaque(qbar)).x(8.0).y(36.0).into());
    }

    // Floating Right-Click Context Menu
    if state.menu_open {
        let is_img = matches!(state.pin.content, PinContent::Image { .. });
        let mut items = column![menu_btn(
            if cfg!(target_os = "macos") {
                tr(lang, "复制 (⌘C)", "Copy (⌘C)")
            } else {
                tr(lang, "复制 (Ctrl+C)", "Copy (Ctrl+C)")
            },
            false,
            pal,
            PinMessage::CopyPin
        )]
        .spacing(2);

        if is_img {
            items = items
                .push(menu_btn(
                    if cfg!(target_os = "macos") {
                        tr(lang, "另存为… (⌘S)", "Save As… (⌘S)")
                    } else {
                        tr(lang, "另存为... (Ctrl+S)", "Save As... (Ctrl+S)")
                    },
                    false,
                    pal,
                    PinMessage::SaveAs,
                ))
                .push(menu_btn(
                    tr(lang, "导出 PDF...", "Export PDF..."),
                    false,
                    pal,
                    PinMessage::SavePdf,
                ))
                .push(menu_btn(
                    if state.annotating {
                        tr(lang, "退出标注模式", "Stop Annotating")
                    } else {
                        tr(lang, "标注 / 消除 / 同款马赛克", "Annotate / Erase / AutoM")
                    },
                    false,
                    pal,
                    PinMessage::ToggleAnnotate,
                ))
                .push(menu_btn(
                    if state.ocr_select_mode {
                        tr(lang, "退出 OCR 划词", "Exit OCR Text Select")
                    } else {
                        tr(lang, "识别并划选文字 (OCR)", "Select Text (OCR)")
                    },
                    false,
                    pal,
                    PinMessage::ToggleOcrSelect,
                ))
                .push(menu_btn(
                    tr(lang, "识别二维码 / 条码", "Scan QR / Barcodes"),
                    false,
                    pal,
                    PinMessage::ScanBarcodes,
                ));
        }

        items = items
            .push(menu_btn(
                tr(lang, "重置缩放 (100%)", "Reset Zoom (100%)"),
                false,
                pal,
                PinMessage::ResetZoom,
            ))
            .push(menu_btn(
                if state.pin.click_through {
                    tr(lang, "关闭鼠标穿透", "Disable Click-Through")
                } else {
                    tr(lang, "开启鼠标穿透", "Enable Click-Through")
                },
                false,
                pal,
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
                    pal,
                    PinMessage::MoveToGroup(g.id.clone()),
                ));
            }
        }

        items = items.push(menu_btn(
            tr(lang, "关闭贴图 (Esc)", "Close Pin (Esc)"),
            true,
            pal,
            PinMessage::ClosePin,
        ));

        let menu_card = container(scrollable(items).height(Length::Shrink))
            .width(Length::Fixed(196.0))
            .padding(6)
            .style(move |_| container::Style {
                background: Some(Background::Color(pal.card_bg)),
                border: Border {
                    color: pal.border,
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            });

        // Position after layout so group rows and wrapped labels are included.
        let pos = state.menu_pos;
        layers.push(
            float(opaque(menu_card))
                .translate(move |bounds, viewport| {
                    iced::Vector::new(
                        menu_offset(pos.x, bounds.width, viewport.width) - bounds.x,
                        menu_offset(pos.y, bounds.height, viewport.height) - bounds.y,
                    )
                })
                .into(),
        );
    }

    stack(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn fast_frame_hash(pixels: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    // Sample ~2,048 evenly spaced 4-byte pixels for <0.02ms frame change detection.
    let total_px = pixels.len() / 4;
    let step = (total_px / 2048).max(1) * 4;
    let mut idx = 0usize;
    while idx + 3 < pixels.len() {
        let word = u32::from_le_bytes([
            pixels[idx],
            pixels[idx + 1],
            pixels[idx + 2],
            pixels[idx + 3],
        ]);
        h ^= word as u64;
        h = h.wrapping_mul(0x100000001b3);
        idx += step;
    }
    h ^ (pixels.len() as u64)
}

fn is_frame_all_black(pixels: &[u8]) -> bool {
    if pixels.is_empty() {
        return true;
    }
    let step = ((pixels.len() / 4) / 256).max(1) * 4;
    let mut idx = 0usize;
    while idx + 2 < pixels.len() {
        if pixels[idx] > 2 || pixels[idx + 1] > 2 || pixels[idx + 2] > 2 {
            return false;
        }
        idx += step;
    }
    true
}

fn wrap_card_events<'a>(inner: Element<'a, PinMessage>) -> Element<'a, PinMessage> {
    mouse_area(inner)
        .on_press(PinMessage::StartDrag)
        .on_double_click(PinMessage::DoubleClicked)
        .on_right_press(PinMessage::RightClicked(Point::new(12.0, 12.0)))
        .into()
}

fn card_style(pal: UiPalette, hovered: bool) -> container::Style {
    container::Style {
        background: Some(Background::Color(pal.card_bg)),
        border: Border {
            color: if hovered {
                Color::from_rgb8(56, 189, 248)
            } else {
                pal.border
            },
            width: if hovered { 1.8 } else { 1.0 },
            radius: 6.0.into(),
        },
        ..Default::default()
    }
}

fn pin_small_btn<'a>(
    label: impl Into<String>,
    pal: UiPalette,
    msg: PinMessage,
) -> Element<'a, PinMessage> {
    pin_tool_btn(label, false, pal, msg)
}

fn pin_tool_btn<'a>(
    label: impl Into<String>,
    active: bool,
    pal: UiPalette,
    msg: PinMessage,
) -> Element<'a, PinMessage> {
    button(text(label.into()).size(11.5))
        .padding([3, 7])
        .on_press(msg)
        .style(move |_theme: &Theme, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let bg = if active {
                pal.accent
            } else if hovered {
                pal.btn_hover
            } else {
                pal.btn_bg
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if active { Color::WHITE } else { pal.btn_text },
                border: Border {
                    color: pal.border,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..Default::default()
            }
        })
        .into()
}

fn menu_offset(cursor: f32, menu: f32, window: f32) -> f32 {
    let space = (window - menu).max(0.0);
    let margin = 4.0_f32.min(space / 2.0);
    cursor.clamp(margin, space - margin)
}

fn menu_btn<'a>(
    label: impl Into<String>,
    danger: bool,
    pal: UiPalette,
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
                    pal.danger_bg
                } else {
                    pal.accent
                }
            } else {
                Color::TRANSPARENT
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: if hovered {
                    Color::WHITE
                } else if danger {
                    if pal.is_light {
                        Color::from_rgb8(220, 38, 38)
                    } else {
                        Color::from_rgb8(252, 165, 165)
                    }
                } else {
                    pal.text_primary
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

#[cfg(test)]
mod tests {
    use super::menu_offset;

    #[test]
    fn pin_menu_stays_inside_window() {
        assert_eq!(menu_offset(599.0, 256.0, 600.0), 340.0);
        assert_eq!(menu_offset(599.0, 340.0, 600.0), 256.0);
        assert_eq!(menu_offset(120.0, 256.0, 600.0), 120.0);
        assert_eq!(menu_offset(47.0, 48.0, 48.0), 0.0);
        assert_eq!(menu_offset(47.0, 46.0, 48.0), 1.0);
    }
}
