use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use iced::mouse;
use iced::widget::{
    button, canvas, column, container, image as iced_image, mouse_area, opaque, pin, row, stack,
    text, text_input, Id, Space,
};
use iced::{
    Alignment, Background, Border, Color, Element, Length, Point, Rectangle, Renderer, Size, Theme,
};
use pxpaste_app::capture::record_capture_first_frame;
use pxpaste_app::state::AppState;
use pxpaste_core::annotation::{AnnotationHistory, AnnotationKind, AnnotationObject, RgbaColor};
use pxpaste_core::document::{CaptureSession, WindowCandidate};
use pxpaste_core::geometry::{
    sample_pixel_at_logical_point, selection_canvas, LogicalRect, MonitorInfo, PhysicalRect,
    PointF64, SelectionCanvas, SelectionShape,
};
use pxpaste_core::settings::normalize_language;

use crate::overlay_draw::{
    draw_annotations_preview, draw_magnifier_hud, draw_selection_handles, hit_test_handle,
    rgba_to_iced, HandleId, PALETTE,
};

pub const SELECTION_COLOR: Color = Color::from_rgb8(56, 189, 248);

pub fn inline_input_id() -> Id {
    Id::new("pxpaste-inline-text-input")
}

/// Frozen per-monitor RGBA texture uploaded once per capture session.
pub struct FrozenMonitorLayer {
    pub monitor: MonitorInfo,
    pub handle: iced_image::Handle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayTool {
    Select,
    MultiRect,
    Polygon,
    Rect,
    Ellipse,
    Arrow,
    Highlighter,
    Mosaic,
    Blur,
    Spotlight,
    Magnifier,
    Step,
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragMode {
    None,
    CreatingSelection,
    MovingSelection,
    ResizingSelection(HandleId),
    DrawingAnnotation,
    EditingAnnotation,
    AddingMultiRect,
}

#[derive(Debug, Clone)]
pub struct InlinePrompt {
    pub value: String,
    pub local_pos: Point,
    pub doc_pos: PointF64,
    pub is_watermark: bool,
}

#[derive(Debug, Clone)]
pub enum OverlayMessage {
    PointerPressed { local: Point, logical: PointF64 },
    PointerMoved { local: Point, logical: PointF64 },
    PointerReleased { logical: PointF64 },
    RightClicked,
    DoubleClicked { logical: PointF64 },
    SelectTool(OverlayTool),
    PickColor,
    SelectColor(usize),
    StepNumberChanged(String),
    ToolSizeChanged(String),
    ToolSizeSubmitted,
    ToolSizeScrolled(mouse::ScrollDelta),
    OpenWatermarkPrompt,
    InlineTextChanged(String),
    InlineTextSubmit,
    InlineTextCancel,
    Undo,
    Redo,
    ActionLongshot,
    ActionRecord,
    ActionPin,
    ActionSave,
    ActionCopy,
    ActionCancel,
}

pub struct OverlayViewState {
    pub app_state: Arc<AppState>,
    pub session_id: String,
    pub generation: u64,
    pub virtual_bounds: LogicalRect,
    pub physical_bounds: PhysicalRect,
    pub viewport_size: Size,
    pub capture_and_copy: bool,
    pub language: String,
    pub monitors: Vec<FrozenMonitorLayer>,
    pub session: Arc<CaptureSession>,
    pub bg_cache: canvas::Cache,

    // Selection & snapping state
    pub selection: Option<LogicalRect>,
    pub extra_rects: Vec<LogicalRect>,
    pub draft_extra_rect: Option<LogicalRect>,
    pub polygon_points: Vec<PointF64>,
    pub polygon_closed: bool,
    pub start_point: PointF64,
    pub drag_mode: DragMode,
    pub drag_anchor: Option<PointF64>,
    pub drag_initial_selection: Option<LogicalRect>,
    pub hovered_window: Option<WindowCandidate>,
    pub control_snap_enabled: bool,
    pub snapped_control_rect: Option<LogicalRect>,
    pub last_control_probe: Option<Instant>,
    pub cursor_local: Option<Point>,
    pub cursor_logical: Option<PointF64>,

    // Color picker & magnifier state
    pub color_as_rgb: bool,
    pub copied_color_feedback: Option<(String, Instant)>,

    // Annotation tools & history
    pub active_tool: OverlayTool,
    pub picking: bool,
    pub sampled: Option<RgbaColor>,
    pub active_color_idx: usize,
    pub tool_size: crate::tool_size::ToolSize,
    pub step_counter: u32,
    pub annotations: AnnotationHistory,
    pub edit: Option<crate::overlay_edit::Edit>,
    pub draft_annotation: Option<AnnotationObject>,
    pub inline_prompt: Option<InlinePrompt>,

    pub first_frame_reported: AtomicBool,
}

impl OverlayViewState {
    pub fn from_session(
        app_state: Arc<AppState>,
        session: Arc<CaptureSession>,
        generation: u64,
        physical_bounds: PhysicalRect,
        capture_and_copy: bool,
        language: String,
    ) -> Self {
        let monitors = session
            .snapshots
            .iter()
            .map(|snap| FrozenMonitorLayer {
                monitor: snap.monitor.clone(),
                handle: iced_image::Handle::from_rgba(
                    snap.image.width,
                    snap.image.height,
                    snap.image.pixels.clone(),
                ),
            })
            .collect();

        Self {
            app_state,
            session_id: session.id.clone(),
            generation,
            virtual_bounds: session.virtual_bounds,
            physical_bounds,
            viewport_size: Size::new(
                session.virtual_bounds.width.max(1.0) as f32,
                session.virtual_bounds.height.max(1.0) as f32,
            ),
            capture_and_copy,
            language,
            monitors,
            start_point: PointF64::new(session.virtual_bounds.x, session.virtual_bounds.y),
            session,
            bg_cache: canvas::Cache::new(),
            selection: None,
            extra_rects: Vec::new(),
            draft_extra_rect: None,
            polygon_points: Vec::new(),
            polygon_closed: false,
            drag_mode: DragMode::None,
            drag_anchor: None,
            drag_initial_selection: None,
            hovered_window: None,
            control_snap_enabled: false,
            snapped_control_rect: None,
            last_control_probe: None,
            cursor_local: None,
            cursor_logical: None,
            color_as_rgb: false,
            copied_color_feedback: None,
            active_tool: OverlayTool::Select,
            picking: false,
            sampled: None,
            active_color_idx: 0,
            tool_size: crate::tool_size::ToolSize::default(),
            step_counter: 1,
            annotations: AnnotationHistory::default(),
            edit: None,
            draft_annotation: None,
            inline_prompt: None,
            first_frame_reported: AtomicBool::new(false),
        }
    }

    pub fn is_en(&self) -> bool {
        normalize_language(&self.language) == "en-US"
    }

    pub fn active_color(&self) -> RgbaColor {
        self.sampled
            .unwrap_or(PALETTE[self.active_color_idx % PALETTE.len()])
    }

    pub fn sync_draft_size(&mut self) {
        if let Some(draft) = self.draft_annotation.as_mut() {
            draft.stroke_width = self.tool_size.value(self.active_tool);
            match &mut draft.kind {
                AnnotationKind::Magnifier { zoom, .. } => *zoom = self.tool_size.zoom,
                AnnotationKind::Mosaic { block_size, .. } => {
                    *block_size = self.tool_size.mosaic as u32
                }
                AnnotationKind::Blur { radius, .. } => *radius = self.tool_size.blur as u32,
                _ => {}
            }
        }
    }

    pub fn local_to_logical(&self, pos: Point, bounds: Rectangle) -> PointF64 {
        let vb = self.virtual_bounds;
        let w = bounds.width.max(1.0) as f64;
        let h = bounds.height.max(1.0) as f64;
        PointF64::new(
            vb.x + (pos.x as f64 / w) * vb.width,
            vb.y + (pos.y as f64 / h) * vb.height,
        )
    }

    pub fn logical_to_local(&self, pt: PointF64, bounds: Rectangle) -> Point {
        let vb = self.virtual_bounds;
        let x = ((pt.x - vb.x) / vb.width.max(1.0)) * bounds.width.max(1.0) as f64;
        let y = ((pt.y - vb.y) / vb.height.max(1.0)) * bounds.height.max(1.0) as f64;
        Point::new(x as f32, y as f32)
    }

    pub fn logical_rect_to_local(&self, rect: LogicalRect, bounds: Rectangle) -> Rectangle {
        let tl = self.logical_to_local(PointF64::new(rect.x, rect.y), bounds);
        let rw = (rect.width / self.virtual_bounds.width.max(1.0)) * bounds.width.max(1.0) as f64;
        let rh =
            (rect.height / self.virtual_bounds.height.max(1.0)) * bounds.height.max(1.0) as f64;
        Rectangle::new(tl, Size::new(rw.max(0.0) as f32, rh.max(0.0) as f32))
    }

    pub fn logical_to_doc_pixel(&self, pt: PointF64) -> PointF64 {
        self.annotation_canvas()
            .map_or(PointF64::new(0.0, 0.0), |canvas| canvas.to_pixel(pt))
    }

    pub fn annotation_canvas(&self) -> Option<SelectionCanvas> {
        selection_canvas(
            self.session.snapshots.iter().map(|s| &s.monitor),
            self.effective_selection_bounds()?,
            self.start_point,
        )
    }

    pub fn hit_test_window(&self, pt: PointF64) -> Option<WindowCandidate> {
        self.session
            .windows
            .iter()
            .filter(|w| w.logical_bounds.contains_point(pt))
            .min_by_key(|w| w.z_order)
            .cloned()
    }

    pub fn anchor_scale(&self) -> f64 {
        self.annotation_canvas().map_or(1.0, SelectionCanvas::scale)
    }

    pub fn pick_color(&mut self, p: PointF64) {
        if let Some(c) = sample_pixel_at_logical_point(&self.session.snapshots, p) {
            self.sampled = Some(RgbaColor::rgb(c.r, c.g, c.b));
            self.sync_edit();
        }
        self.picking = false;
    }

    pub fn sampled_color_string(&self) -> Option<String> {
        let pt = self.cursor_logical?;
        let sampled = sample_pixel_at_logical_point(&self.session.snapshots, pt)?;
        if self.color_as_rgb {
            Some(sampled.to_rgb_string())
        } else {
            Some(sampled.to_hex())
        }
    }

    /// Computes the optional `SelectionShape` when MultiRect or Polygon mode produced custom geometry.
    pub fn build_selection_shape(&self) -> Option<SelectionShape> {
        if self.polygon_closed && self.polygon_points.len() >= 3 {
            return Some(SelectionShape::Polygon {
                points: self.polygon_points.clone(),
            });
        }
        if !self.extra_rects.is_empty() {
            let mut all = Vec::with_capacity(self.extra_rects.len() + 1);
            if let Some(sel) = self.selection {
                all.push(sel);
            }
            all.extend(self.extra_rects.iter().copied());
            return Some(SelectionShape::MultiRect { rects: all });
        }
        None
    }

    /// Computes bounding logical rectangle across selection + extra rects or polygon.
    pub fn effective_selection_bounds(&self) -> Option<LogicalRect> {
        if let Some(shape) = self.build_selection_shape() {
            return shape.bounding_rect();
        }
        self.selection
    }

    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.extra_rects.clear();
        self.draft_extra_rect = None;
        self.polygon_points.clear();
        self.polygon_closed = false;
        self.drag_mode = DragMode::None;
        self.drag_anchor = None;
        self.drag_initial_selection = None;
        self.edit = None;
        self.annotations = AnnotationHistory::default();
        self.draft_annotation = None;
        self.inline_prompt = None;
        self.active_tool = OverlayTool::Select;
        self.step_counter = 1;
    }

    pub fn recompute_polygon_selection(&mut self) {
        if self.polygon_points.len() >= 3 {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for p in &self.polygon_points {
                min_x = min_x.min(p.x);
                min_y = min_y.min(p.y);
                max_x = max_x.max(p.x);
                max_y = max_y.max(p.y);
            }
            self.selection = Some(LogicalRect::new(
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ));
            self.start_point = self.polygon_points[0];
        }
    }
}

#[derive(Default)]
pub struct OverlayCanvasState {
    last_click_at: Option<Instant>,
    last_click_pos: Option<Point>,
}

/// Layer 0 (cached): Frozen desktop monitor snapshots rendered in a dedicated Iced layer
/// underneath `OverlayCanvas` so `iced_wgpu`'s per-layer `images` pass never occludes
/// selection rectangles, dim masks, handles, annotations, or the pixel magnifier.
pub struct OverlayBackgroundCanvas<'a> {
    pub state: &'a OverlayViewState,
}

impl canvas::Program<OverlayMessage> for OverlayBackgroundCanvas<'_> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let bg_geo = self.state.bg_cache.draw(renderer, bounds.size(), |frame| {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::BLACK);
            for layer in &self.state.monitors {
                let dst = self
                    .state
                    .logical_rect_to_local(layer.monitor.logical_bounds, bounds);
                frame.draw_image(
                    dst,
                    canvas::Image::new(&layer.handle)
                        .filter_method(iced_image::FilterMethod::Nearest),
                );
            }
        });
        vec![bg_geo]
    }
}

pub struct OverlayCanvas<'a> {
    pub state: &'a OverlayViewState,
}

impl canvas::Program<OverlayMessage> for OverlayCanvas<'_> {
    type State = OverlayCanvasState;

    fn update(
        &self,
        canvas_state: &mut Self::State,
        event: &canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<canvas::Action<OverlayMessage>> {
        let canvas::Event::Mouse(mouse_event) = event else {
            return None;
        };

        match mouse_event {
            mouse::Event::WheelScrolled { delta } if self.state.selection.is_some() => Some(
                canvas::Action::publish(OverlayMessage::ToolSizeScrolled(*delta)).and_capture(),
            ),
            mouse::Event::ButtonPressed(mouse::Button::Left) => {
                let pos = cursor.position_in(bounds)?;
                let now = Instant::now();
                let is_double = canvas_state
                    .last_click_at
                    .zip(canvas_state.last_click_pos)
                    .map(|(t, p)| {
                        now.duration_since(t).as_millis() < 340
                            && (p.x - pos.x).hypot(p.y - pos.y) < 8.0
                    })
                    .unwrap_or(false);
                canvas_state.last_click_at = Some(now);
                canvas_state.last_click_pos = Some(pos);

                let pt = self.state.local_to_logical(pos, bounds);
                if is_double && !self.state.picking && self.state.edit.is_none() {
                    return Some(
                        canvas::Action::publish(OverlayMessage::DoubleClicked { logical: pt })
                            .and_capture(),
                    );
                }
                Some(
                    canvas::Action::publish(OverlayMessage::PointerPressed {
                        local: pos,
                        logical: pt,
                    })
                    .and_capture(),
                )
            }
            mouse::Event::CursorMoved { .. } => {
                // Skip redundant redraws when selection is locked and user is just moving toward the toolbar.
                if self.state.selection.is_some()
                    && !self.state.picking
                    && self.state.drag_mode == DragMode::None
                    && !(self.state.active_tool == OverlayTool::Polygon
                        && !self.state.polygon_closed
                        && !self.state.polygon_points.is_empty())
                {
                    return None;
                }
                let pos = cursor.position_in(bounds)?;
                if let Some(prev) = self.state.cursor_local {
                    if (pos.x - prev.x).abs() < 1.0 && (pos.y - prev.y).abs() < 1.0 {
                        return None;
                    }
                }
                let pt = self.state.local_to_logical(pos, bounds);
                Some(canvas::Action::publish(OverlayMessage::PointerMoved {
                    local: pos,
                    logical: pt,
                }))
            }
            mouse::Event::ButtonReleased(mouse::Button::Left) => {
                if self.state.drag_mode == DragMode::None {
                    return None;
                }
                let pos = cursor
                    .position_in(bounds)
                    .or_else(|| {
                        cursor
                            .position()
                            .map(|p| Point::new(p.x - bounds.x, p.y - bounds.y))
                    })
                    .unwrap_or(Point::ORIGIN);
                let pt = self.state.local_to_logical(pos, bounds);
                Some(
                    canvas::Action::publish(OverlayMessage::PointerReleased { logical: pt })
                        .and_capture(),
                )
            }
            mouse::Event::ButtonPressed(mouse::Button::Right) => {
                Some(canvas::Action::publish(OverlayMessage::RightClicked).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _canvas_state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        // Layer 1 (interactive): Dimmed mask + selection/polygon/multi-rect + annotations + HUD + magnifier.
        // Rendered in its own stack layer ABOVE `OverlayBackgroundCanvas` so triangles always appear over images.
        let mut ui = canvas::Frame::new(renderer, bounds.size());
        let dim = Color::from_rgba(0.0, 0.0, 0.0, 0.44);
        let active_rect = self
            .state
            .effective_selection_bounds()
            .or(if self.state.control_snap_enabled {
                self.state.snapped_control_rect
            } else {
                None
            })
            .or_else(|| self.state.hovered_window.as_ref().map(|w| w.logical_bounds));

        if let Some(rect) = active_rect {
            let local = self.state.logical_rect_to_local(rect, bounds);
            let x0 = local.x.clamp(0.0, bounds.width);
            let y0 = local.y.clamp(0.0, bounds.height);
            let x1 = (local.x + local.width).clamp(0.0, bounds.width);
            let y1 = (local.y + local.height).clamp(0.0, bounds.height);
            let clamped_local = Rectangle::new(
                Point::new(x0, y0),
                Size::new((x1 - x0).max(0.0), (y1 - y0).max(0.0)),
            );

            // 4-band dim mask leaving active selection at 100% original brightness
            if y0 > 0.0 {
                ui.fill_rectangle(Point::ORIGIN, Size::new(bounds.width, y0), dim);
            }
            if y1 < bounds.height {
                ui.fill_rectangle(
                    Point::new(0.0, y1),
                    Size::new(bounds.width, bounds.height - y1),
                    dim,
                );
            }
            if x0 > 0.0 && y1 > y0 {
                ui.fill_rectangle(Point::new(0.0, y0), Size::new(x0, y1 - y0), dim);
            }
            if x1 < bounds.width && y1 > y0 {
                ui.fill_rectangle(
                    Point::new(x1, y0),
                    Size::new(bounds.width - x1, y1 - y0),
                    dim,
                );
            }

            // Render committed + draft annotations clipped inside locked selection
            let canvas = self.state.annotation_canvas();
            if let Some(doc) = canvas {
                let combined = self
                    .state
                    .annotations
                    .objects()
                    .iter()
                    .map(|obj| match &self.state.edit {
                        Some(edit) if obj.id == edit.object.id => &edit.object,
                        _ => obj,
                    })
                    .chain(self.state.draft_annotation.iter());
                let sel_local = self.state.logical_rect_to_local(doc.bounds, bounds);
                draw_annotations_preview(
                    &mut ui,
                    &self.state.session.snapshots,
                    doc,
                    sel_local,
                    combined,
                );
                if let Some(edit) = &self.state.edit {
                    let sx = sel_local.width / doc.width as f32;
                    let sy = sel_local.height / doc.height as f32;
                    for (pt, _) in edit.handles() {
                        let x = sel_local.x + pt.x as f32 * sx;
                        let y = sel_local.y + pt.y as f32 * sy;
                        ui.fill_rectangle(
                            Point::new(x - 4.0, y - 4.0),
                            Size::new(8.0, 8.0),
                            Color::WHITE,
                        );
                        ui.fill_rectangle(
                            Point::new(x - 3.0, y - 3.0),
                            Size::new(6.0, 6.0),
                            Color::from_rgb8(2, 132, 199),
                        );
                    }
                }
            }

            // Extra multi-rect highlights
            for extra in self
                .state
                .extra_rects
                .iter()
                .chain(self.state.draft_extra_rect.iter())
            {
                let el = self.state.logical_rect_to_local(*extra, bounds);
                ui.stroke_rectangle(
                    el.position(),
                    el.size(),
                    canvas::Stroke::default()
                        .with_color(Color::from_rgb8(34, 211, 238))
                        .with_width(2.0),
                );
            }

            // Selection / snap border (dual-contrast so it stands out on both light and dark screens)
            let border_color = if self.state.selection.is_some() {
                SELECTION_COLOR
            } else if self.state.control_snap_enabled && self.state.snapped_control_rect.is_some() {
                Color::from_rgb8(52, 211, 153)
            } else {
                Color::from_rgb8(96, 165, 250)
            };
            let sw = clamped_local.width.max(1.0);
            let sh = clamped_local.height.max(1.0);
            // Keep the selection chrome outside the pixels that will be copied.
            ui.stroke_rectangle(
                Point::new(clamped_local.x - 1.25, clamped_local.y - 1.25),
                Size::new(sw + 2.5, sh + 2.5),
                canvas::Stroke::default()
                    .with_color(border_color)
                    .with_width(2.5),
            );

            // 8 resize handles when selection is locked
            if self.state.selection.is_some()
                && self.state.drag_mode != DragMode::CreatingSelection
                && !self.state.polygon_closed
                && self.state.extra_rects.is_empty()
            {
                draw_selection_handles(&mut ui, clamped_local);
            }

            // Dimensions HUD pill above selection
            let canvas = canvas.or_else(|| {
                selection_canvas(
                    self.state.session.snapshots.iter().map(|s| &s.monitor),
                    rect,
                    self.state.start_point,
                )
            });
            let scale = canvas.map_or(1.0, SelectionCanvas::scale);
            let px_w = canvas.map_or(0, |c| c.width);
            let px_h = canvas.map_or(0, |c| c.height);
            let hud_text = if self.state.selection.is_some() {
                format!("{px_w} × {px_h} px ({}%)", (scale * 100.0).round() as i32)
            } else {
                let title = self
                    .state
                    .hovered_window
                    .as_ref()
                    .map(|w| w.title.chars().take(30).collect::<String>())
                    .unwrap_or_default();
                if title.is_empty() {
                    format!("{px_w} × {px_h} px")
                } else {
                    format!("{title} · {px_w} × {px_h} px")
                }
            };

            let pill_w = (hud_text.chars().count() as f32 * 8.0 + 20.0).min(bounds.width - 16.0);
            let pill_h = 24.0;
            let pill_x = x0.clamp(8.0, (bounds.width - pill_w - 8.0).max(8.0));
            let pill_y = if self.state.selection.is_some() && x0 + pill_w + 122.0 > local.center_x()
            {
                if y0 >= 72.0 {
                    y0 - 70.0
                } else {
                    (y0 + 42.0).min((bounds.height - pill_h - 4.0).max(0.0))
                }
            } else if y0 >= pill_h + 8.0 {
                y0 - pill_h - 6.0
            } else {
                (y0 + 8.0).min((bounds.height - pill_h - 8.0).max(8.0))
            };
            ui.fill_rectangle(
                Point::new(pill_x, pill_y),
                Size::new(pill_w, pill_h),
                Color::from_rgba8(15, 23, 42, 0.9),
            );
            ui.fill_text(canvas::Text {
                content: hud_text,
                position: Point::new(pill_x + 10.0, pill_y + 4.0),
                color: Color::from_rgb8(241, 245, 249),
                size: iced::Pixels(12.5),
                ..canvas::Text::default()
            });
        } else {
            ui.fill_rectangle(Point::ORIGIN, bounds.size(), dim);
        }

        // Keep the first step visible even when window snapping highlights a candidate.
        if self.state.effective_selection_bounds().is_none()
            && self.state.drag_mode == DragMode::None
            && self.state.polygon_points.is_empty()
        {
            let hint = match (self.state.is_en(), self.state.capture_and_copy) {
                (true, true) => "Drag, then release to copy · Esc cancels",
                (true, false) => "Drag to select · Enter copies · Esc cancels",
                (false, true) => "拖动框选，松开即复制 · Esc 取消",
                (false, false) => "拖动框选 · Enter 复制 · Esc 取消",
            };
            let hint_area = self
                .state
                .cursor_logical
                .and_then(|pt| {
                    self.state
                        .monitors
                        .iter()
                        .find(|layer| layer.monitor.logical_bounds.contains_point(pt))
                })
                .or_else(|| {
                    self.state
                        .monitors
                        .iter()
                        .find(|layer| layer.monitor.is_primary)
                })
                .map(|layer| {
                    self.state
                        .logical_rect_to_local(layer.monitor.logical_bounds, bounds)
                })
                .unwrap_or_else(|| Rectangle::with_size(bounds.size()));
            let hint_w = (hint.chars().count() as f32 * 9.5 + 28.0).min(hint_area.width - 24.0);
            if hint_w > 0.0 {
                let hint_x = hint_area.x + ((hint_area.width - hint_w) * 0.5).max(12.0);
                let hint_y = hint_area.y + 18.0;
                ui.fill_rectangle(
                    Point::new(hint_x, hint_y),
                    Size::new(hint_w, 28.0),
                    Color::from_rgba8(15, 23, 42, 0.9),
                );
                ui.fill_text(canvas::Text {
                    content: hint.to_string(),
                    position: Point::new(hint_x + 14.0, hint_y + 6.0),
                    color: Color::from_rgb8(241, 245, 249),
                    size: iced::Pixels(13.0),
                    ..canvas::Text::default()
                });
            }
        }

        // Polygon selection vertices & outline
        if !self.state.polygon_points.is_empty() {
            let pts: Vec<Point> = self
                .state
                .polygon_points
                .iter()
                .map(|p| self.state.logical_to_local(*p, bounds))
                .collect();
            let path = canvas::Path::new(|b| {
                for (i, p) in pts.iter().enumerate() {
                    if i == 0 {
                        b.move_to(*p);
                    } else {
                        b.line_to(*p);
                    }
                }
                if self.state.polygon_closed && pts.len() >= 3 {
                    b.close();
                } else if let Some(cur) = self.state.cursor_local {
                    b.line_to(cur);
                }
            });
            ui.stroke(
                &path,
                canvas::Stroke::default()
                    .with_color(Color::from_rgb8(56, 189, 248))
                    .with_width(2.0),
            );
            for p in &pts {
                ui.fill(&canvas::Path::circle(*p, 4.0), Color::WHITE);
            }
        }

        // Pixel magnifier & color picker when selecting / resizing / hovering before lock
        let show_magnifier = self.state.picking
            || self.state.selection.is_none()
            || matches!(
                self.state.drag_mode,
                DragMode::CreatingSelection | DragMode::ResizingSelection(_)
            );
        if show_magnifier {
            if let (Some(cloc), Some(clog)) = (self.state.cursor_local, self.state.cursor_logical) {
                let fb = self
                    .state
                    .copied_color_feedback
                    .as_ref()
                    .filter(|(_, t)| t.elapsed().as_millis() < 1500)
                    .map(|(s, _)| s.as_str());
                draw_magnifier_hud(
                    &mut ui,
                    &self.state.session.snapshots,
                    cloc,
                    clog,
                    bounds,
                    self.state.color_as_rgb,
                    fb,
                    self.state.control_snap_enabled,
                    self.state.is_en(),
                );
            }
        }

        if !self.state.first_frame_reported.swap(true, Ordering::SeqCst) {
            let _ = record_capture_first_frame(&self.state.app_state, &self.state.session_id);
        }

        vec![ui.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.state.picking {
            return mouse::Interaction::Crosshair;
        }
        if let (Some(sel), Some(pos)) = (self.state.selection, cursor.position_in(bounds)) {
            if let Some(edit) = &self.state.edit {
                use crate::overlay_edit::Grip;
                let p = self
                    .state
                    .logical_to_doc_pixel(self.state.local_to_logical(pos, bounds));
                if let Some(grip) = edit.grip(p, self.state.anchor_scale()) {
                    return match grip {
                        Grip::Move => mouse::Interaction::Grab,
                        Grip::Corner(x, y) if x != y => mouse::Interaction::ResizingDiagonallyUp,
                        _ => mouse::Interaction::ResizingDiagonallyDown,
                    };
                }
            }
            if self.state.active_tool == OverlayTool::Select {
                let local_sel = self.state.logical_rect_to_local(sel, bounds);
                if let Some(h) = hit_test_handle(local_sel, pos) {
                    return match h {
                        HandleId::Nw | HandleId::Se => mouse::Interaction::ResizingDiagonallyDown,
                        HandleId::Ne | HandleId::Sw => mouse::Interaction::ResizingDiagonallyUp,
                        HandleId::N | HandleId::S => mouse::Interaction::ResizingVertically,
                        HandleId::E | HandleId::W => mouse::Interaction::ResizingHorizontally,
                    };
                }
                if local_sel.contains(pos) {
                    return mouse::Interaction::Grab;
                }
            }
        }
        mouse::Interaction::Crosshair
    }
}

/// Builds the full layered overlay widget tree:
/// Layer 0: Frozen desktop monitor images (`OverlayBackgroundCanvas`)
/// Layer 1: Dim mask, selection box, handles, annotations, magnifier (`OverlayCanvas`)
/// Layer 2: Floating Toolbar
/// Layer 3: Inline IME Text Input
pub fn view_overlay(state: &OverlayViewState) -> Element<'_, OverlayMessage> {
    let bg_canvas: Element<'_, OverlayMessage> = canvas(OverlayBackgroundCanvas { state })
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let interactive_canvas: Element<'_, OverlayMessage> = canvas(OverlayCanvas { state })
        .width(Length::Fill)
        .height(Length::Fill)
        .into();

    let mut layers: Vec<Element<'_, OverlayMessage>> = vec![bg_canvas, interactive_canvas];

    // Layer 1: Floating Toolbar when a selection is locked and not actively dragging initial rect
    if let Some(sel_bounds) = state.effective_selection_bounds() {
        if state.drag_mode != DragMode::CreatingSelection
            && sel_bounds.width >= 4.0
            && sel_bounds.height >= 4.0
        {
            let vp = Rectangle::with_size(state.viewport_size);
            let local_sel = state.logical_rect_to_local(sel_bounds, vp);
            let toolbar = build_floating_toolbar(state);

            // Estimated toolbar dimensions for viewport clamping.
            let tb_w = 720.0_f32;
            let tb_h = 96.0;
            let left = (local_sel.x + local_sel.width - tb_w)
                .clamp(10.0, (state.viewport_size.width - tb_w - 10.0).max(10.0));
            let mut top = local_sel.y + local_sel.height + 10.0;
            if top + tb_h > state.viewport_size.height - 10.0 {
                if local_sel.y >= tb_h + 14.0 {
                    top = local_sel.y - tb_h - 10.0;
                } else {
                    // Full-screen selection: anchor neatly inside bottom-right
                    top = (state.viewport_size.height - tb_h - 16.0).max(10.0);
                }
            }

            if !state.picking {
                let en = state.is_en();
                let modes = container(
                    row![
                        tool_button(
                            if en { "Long screenshot" } else { "长截图" },
                            false,
                            false,
                            OverlayMessage::ActionLongshot
                        ),
                        tool_button(
                            if en { "● Record" } else { "● 录屏" },
                            false,
                            true,
                            OverlayMessage::ActionRecord
                        ),
                    ]
                    .spacing(5),
                )
                .padding(4)
                .style(|_| container::Style {
                    background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.94))),
                    border: Border {
                        radius: 8.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                });
                let center = local_sel.center_x().clamp(0.0, state.viewport_size.width);
                let half = center
                    .min(state.viewport_size.width - center)
                    .max(115.0)
                    .min(state.viewport_size.width / 2.0);
                let rx =
                    (center - half).clamp(0.0, (state.viewport_size.width - 2.0 * half).max(0.0));
                let mut ry = if local_sel.y >= 42.0 {
                    local_sel.y - 40.0
                } else {
                    local_sel.y + 4.0
                };
                if ry + 34.0 > top && ry < top + tb_h {
                    if top >= 42.0 {
                        ry = top - 40.0;
                    } else {
                        ry = local_sel.y + 4.0;
                    }
                }
                layers.push(
                    pin(container(opaque(modes)).center_x(half * 2.0))
                        .x(rx)
                        .y(ry)
                        .into(),
                );
                layers.push(pin(opaque(toolbar)).x(left).y(top).into());
            }
        }
    }

    // Layer 2: Inline IME-capable text input when placing Text annotation or Watermark
    if let Some(prompt) = state.inline_prompt.as_ref().filter(|_| !state.picking) {
        let is_en = state.is_en();
        let placeholder = if prompt.is_watermark {
            if is_en {
                "Watermark text (Enter to apply, Esc to cancel)"
            } else {
                "输入水印文字（Enter 确认，Esc 取消）"
            }
        } else if is_en {
            "Type text (Enter to place, Esc to cancel)"
        } else {
            "输入标注文字（支持中文输入法，Enter 确认）"
        };

        let input_widget = text_input(placeholder, &prompt.value)
            .id(inline_input_id())
            .on_input(OverlayMessage::InlineTextChanged)
            .on_submit(OverlayMessage::InlineTextSubmit)
            .padding([6, 10])
            .size(14)
            .width(Length::Fixed(260.0));

        let ok_lbl = if is_en { "OK" } else { "确定" };
        let cancel_lbl = if is_en { "Cancel" } else { "取消" };
        let prompt_card = container(
            row![
                input_widget,
                tool_button(ok_lbl, false, true, OverlayMessage::InlineTextSubmit),
                tool_button(cancel_lbl, false, false, OverlayMessage::InlineTextCancel),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding(6)
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.96))),
            border: Border {
                color: Color::from_rgb8(56, 189, 248),
                width: 1.2,
                radius: 8.0.into(),
            },
            ..Default::default()
        });

        let px = prompt
            .local_pos
            .x
            .clamp(10.0, (state.viewport_size.width - 390.0).max(10.0));
        let py = prompt
            .local_pos
            .y
            .clamp(10.0, (state.viewport_size.height - 56.0).max(10.0));

        layers.push(pin(opaque(prompt_card)).x(px).y(py).into());
    }

    stack(layers)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

fn build_floating_toolbar(state: &OverlayViewState) -> Element<'_, OverlayMessage> {
    let en = state.is_en();

    let tools: [(OverlayTool, &str); 13] = [
        (OverlayTool::Select, if en { "Sel" } else { "选区" }),
        (OverlayTool::MultiRect, if en { "Multi" } else { "多选" }),
        (OverlayTool::Polygon, if en { "Poly" } else { "多边形" }),
        (OverlayTool::Rect, if en { "Rect" } else { "矩形" }),
        (OverlayTool::Ellipse, if en { "Oval" } else { "椭圆" }),
        (OverlayTool::Arrow, if en { "Arrow" } else { "箭头" }),
        (OverlayTool::Highlighter, if en { "Mark" } else { "荧光" }),
        (OverlayTool::Mosaic, if en { "Mosaic" } else { "马赛克" }),
        (OverlayTool::Blur, if en { "Blur" } else { "模糊" }),
        (OverlayTool::Spotlight, if en { "Spot" } else { "聚光" }),
        (OverlayTool::Magnifier, if en { "Zoom" } else { "放大" }),
        (OverlayTool::Step, if en { "1.2" } else { "序号" }),
        (OverlayTool::Text, if en { "Text" } else { "文字" }),
    ];

    let mut top_row = row![].spacing(4).align_y(Alignment::Center);
    for (tool_id, label) in tools {
        top_row = top_row.push(tool_button(
            label,
            state.active_tool == tool_id,
            false,
            OverlayMessage::SelectTool(tool_id),
        ));
    }
    top_row = top_row.push(tool_button(
        if en { "WM" } else { "水印" },
        false,
        false,
        OverlayMessage::OpenWatermarkPrompt,
    ));

    // Annotation options: colors, stroke width, undo and redo.
    let mut bottom_row = row![].spacing(5).align_y(Alignment::Center);
    if state.edit.is_some() && state.inline_prompt.is_none() {
        bottom_row = bottom_row
            .push(tool_button(
                if en { "Done" } else { "完成" },
                false,
                true,
                OverlayMessage::InlineTextSubmit,
            ))
            .push(tool_button(
                if en { "Cancel" } else { "取消" },
                false,
                false,
                OverlayMessage::InlineTextCancel,
            ));
    }
    if state.edit.is_some() && matches!(state.active_tool, OverlayTool::Mosaic | OverlayTool::Blur)
    {
        bottom_row = bottom_row.push(
            text(match (state.active_tool, en) {
                (OverlayTool::Mosaic, true) => "Block size",
                (OverlayTool::Mosaic, false) => "色块大小",
                (_, true) => "Blur radius",
                _ => "模糊半径",
            })
            .size(12),
        );
    } else {
        for (idx, col) in PALETTE.iter().enumerate() {
            let is_active = *col == state.active_color();
            let fill = rgba_to_iced(*col, 1.0);
            let swatch = button(Space::new().width(14).height(14))
                .padding(0)
                .on_press(OverlayMessage::SelectColor(idx))
                .style(move |_theme, _status| button::Style {
                    background: Some(Background::Color(fill)),
                    border: Border {
                        color: if is_active {
                            Color::from_rgb8(56, 189, 248)
                        } else {
                            Color::from_rgba8(255, 255, 255, 0.35)
                        },
                        width: if is_active { 2.2 } else { 1.0 },
                        radius: 7.0.into(),
                    },
                    ..Default::default()
                });
            bottom_row = bottom_row.push(swatch);
        }
        bottom_row = bottom_row.push(tool_button(
            if en { "Pick" } else { "取色" },
            false,
            false,
            OverlayMessage::PickColor,
        ));
        if let Some(c) = state.sampled {
            bottom_row = bottom_row.push(container(Space::new().width(16).height(16)).style(
                move |_| container::Style {
                    background: Some(Background::Color(rgba_to_iced(c, 1.0))),
                    border: Border {
                        color: Color::WHITE,
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                },
            ));
        }
    }
    if let Some(value) = state.edit.as_ref().and_then(|e| e.number_input.as_deref()) {
        bottom_row = bottom_row.push(text("#").size(12)).push(
            text_input("", value)
                .on_input(OverlayMessage::StepNumberChanged)
                .on_submit(OverlayMessage::InlineTextSubmit)
                .size(12)
                .padding([3, 5])
                .width(48),
        );
    }
    bottom_row = bottom_row.push(Space::new().width(6));
    bottom_row = bottom_row.push(
        mouse_area(
            row![
                text_input("", &state.tool_size.input)
                    .on_input(OverlayMessage::ToolSizeChanged)
                    .on_submit(OverlayMessage::ToolSizeSubmitted)
                    .size(12)
                    .padding([3, 5])
                    .width(52),
                text(if state.active_tool == OverlayTool::Magnifier {
                    "×"
                } else {
                    "px"
                })
                .size(12),
            ]
            .spacing(3)
            .align_y(Alignment::Center),
        )
        .on_scroll(OverlayMessage::ToolSizeScrolled),
    );

    let undo_btn = button(text(if en { "Undo" } else { "撤销" }).size(12))
        .padding([4, 8])
        .style(toolbar_btn_style(false, false, false));
    let undo_btn = if state.annotations.can_undo() || state.edit_changed() {
        undo_btn.on_press(OverlayMessage::Undo)
    } else {
        undo_btn
    };
    let redo_btn = button(text(if en { "Redo" } else { "重做" }).size(12))
        .padding([4, 8])
        .style(toolbar_btn_style(false, false, false));
    let redo_btn = if state.annotations.can_redo() {
        redo_btn.on_press(OverlayMessage::Redo)
    } else {
        redo_btn
    };

    bottom_row = bottom_row.push(undo_btn).push(redo_btn);
    let actions = row![
        tool_button(
            if en {
                "Copy (Enter)"
            } else {
                "复制（Enter）"
            },
            false,
            true,
            OverlayMessage::ActionCopy,
        ),
        tool_button(
            if en { "Pin" } else { "贴图" },
            false,
            false,
            OverlayMessage::ActionPin,
        ),
        tool_button(
            if en { "Save" } else { "保存" },
            false,
            false,
            OverlayMessage::ActionSave,
        ),
        button(
            text(if en {
                "Cancel (Esc)"
            } else {
                "取消（Esc）"
            })
            .size(12)
        )
        .padding([4, 8])
        .on_press(OverlayMessage::ActionCancel)
        .style(toolbar_btn_style(false, false, true)),
    ]
    .spacing(5)
    .align_y(Alignment::Center);

    let toolbar = column![actions, top_row, bottom_row].spacing(5);
    container(toolbar)
        .padding([7, 10])
        .style(|_theme| container::Style {
            background: Some(Background::Color(Color::from_rgba8(15, 23, 42, 0.94))),
            border: Border {
                color: Color::from_rgba8(148, 163, 184, 0.35),
                width: 1.0,
                radius: 9.0.into(),
            },
            ..Default::default()
        })
        .into()
}

fn tool_button<'a>(
    label: impl Into<String>,
    active: bool,
    confirm: bool,
    msg: OverlayMessage,
) -> Element<'a, OverlayMessage> {
    button(text(label.into()).size(12))
        .padding([4, 8])
        .on_press(msg)
        .style(toolbar_btn_style(active, confirm, false))
        .into()
}

fn toolbar_btn_style(
    active: bool,
    confirm: bool,
    danger: bool,
) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_theme, status| {
        let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
        let disabled = matches!(status, button::Status::Disabled);
        let bg = if disabled {
            Color::from_rgba8(30, 41, 59, 0.45)
        } else if confirm {
            if hovered {
                Color::from_rgb8(16, 185, 129)
            } else {
                Color::from_rgb8(5, 150, 105)
            }
        } else if active {
            Color::from_rgb8(37, 99, 235)
        } else if danger && hovered {
            Color::from_rgb8(220, 38, 38)
        } else if hovered {
            Color::from_rgba8(51, 65, 85, 0.95)
        } else {
            Color::from_rgba8(30, 41, 59, 0.85)
        };
        let text_color = if disabled {
            Color::from_rgba8(148, 163, 184, 0.45)
        } else {
            Color::from_rgb8(248, 250, 252)
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color,
            border: Border {
                color: if active {
                    Color::from_rgb8(96, 165, 250)
                } else {
                    Color::from_rgba8(148, 163, 184, 0.22)
                },
                width: 1.0,
                radius: 5.0.into(),
            },
            ..Default::default()
        }
    }
}

/// Starts a new draft annotation object for drag-based drawing tools.
pub fn begin_draft_annotation(
    tool: OverlayTool,
    doc_pt: PointF64,
    color: RgbaColor,
    stroke_width: f64,
) -> Option<AnnotationObject> {
    let kind = match tool {
        OverlayTool::Rect => AnnotationKind::Rect {
            x: doc_pt.x,
            y: doc_pt.y,
            width: 0.0,
            height: 0.0,
            filled: false,
        },
        OverlayTool::Ellipse => AnnotationKind::Ellipse {
            x: doc_pt.x,
            y: doc_pt.y,
            width: 0.0,
            height: 0.0,
            filled: false,
        },
        OverlayTool::Arrow => AnnotationKind::Arrow {
            x1: doc_pt.x,
            y1: doc_pt.y,
            x2: doc_pt.x,
            y2: doc_pt.y,
            label: None,
        },
        OverlayTool::Highlighter => AnnotationKind::Freehand {
            points: vec![doc_pt],
            highlighter: true,
        },
        OverlayTool::Mosaic => AnnotationKind::Mosaic {
            x: doc_pt.x,
            y: doc_pt.y,
            width: 0.0,
            height: 0.0,
            block_size: stroke_width.round().clamp(1.0, 256.0) as u32,
        },
        OverlayTool::Blur => AnnotationKind::Blur {
            x: doc_pt.x,
            y: doc_pt.y,
            width: 0.0,
            height: 0.0,
            radius: stroke_width.round().clamp(1.0, 256.0) as u32,
        },
        OverlayTool::Spotlight => AnnotationKind::Spotlight {
            x: doc_pt.x,
            y: doc_pt.y,
            width: 0.0,
            height: 0.0,
            ellipse: false,
            dim_opacity: 0.58,
        },
        OverlayTool::Magnifier => AnnotationKind::Magnifier {
            src_x: doc_pt.x,
            src_y: doc_pt.y,
            dst_x: doc_pt.x,
            dst_y: doc_pt.y,
            radius: 52.0,
            zoom: stroke_width.clamp(1.0, 32.0),
        },
        _ => return None,
    };

    Some(AnnotationObject::new(color, stroke_width, 1.0, kind))
}

/// Updates an active draft annotation as the pointer drags across the canvas.
pub fn update_draft_annotation(
    draft: &mut AnnotationObject,
    start_doc: PointF64,
    curr_doc: PointF64,
) {
    match &mut draft.kind {
        AnnotationKind::Rect {
            x,
            y,
            width,
            height,
            ..
        }
        | AnnotationKind::Ellipse {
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
        }
        | AnnotationKind::Spotlight {
            x,
            y,
            width,
            height,
            ..
        } => {
            *x = start_doc.x.min(curr_doc.x);
            *y = start_doc.y.min(curr_doc.y);
            *width = (curr_doc.x - start_doc.x).abs();
            *height = (curr_doc.y - start_doc.y).abs();
        }
        AnnotationKind::Arrow { x2, y2, .. } | AnnotationKind::Line { x2, y2, .. } => {
            *x2 = curr_doc.x;
            *y2 = curr_doc.y;
        }
        AnnotationKind::Freehand { points, .. } => {
            points.push(curr_doc);
        }
        AnnotationKind::Magnifier {
            dst_x,
            dst_y,
            radius,
            ..
        } => {
            *dst_x = curr_doc.x;
            *dst_y = curr_doc.y;
            *radius = (curr_doc.x - start_doc.x)
                .hypot(curr_doc.y - start_doc.y)
                .clamp(28.0, 180.0);
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_tools_use_the_entered_size_without_hidden_multipliers() {
        for size in [2.0, 4.5, 16.0] {
            let zoom = begin_draft_annotation(
                OverlayTool::Magnifier,
                PointF64::new(20.0, 20.0),
                PALETTE[0],
                size,
            )
            .unwrap();
            assert!(matches!(zoom.kind, AnnotationKind::Magnifier { zoom, .. } if zoom == size));
            let marker = begin_draft_annotation(
                OverlayTool::Highlighter,
                PointF64::new(20.0, 20.0),
                PALETTE[0],
                size,
            )
            .unwrap();
            assert_eq!(marker.stroke_width, size);
        }
    }

    #[test]
    fn negative_monitor_coordinate_mapping_round_trips_accurately() {
        let vb = LogicalRect::new(-822.4, -873.6, 3072.0, 1833.6);
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(3840.0, 2292.0));

        let local_pt = Point::new(120.0_f32, 80.0_f32);
        let logical = PointF64::new(
            vb.x + (local_pt.x as f64 / bounds.width as f64) * vb.width,
            vb.y + (local_pt.y as f64 / bounds.height as f64) * vb.height,
        );
        assert!(logical.x < 0.0 && logical.y < 0.0);

        let rect = LogicalRect::new(logical.x, logical.y, 400.0, 250.0);
        let back_x = ((rect.x - vb.x) / vb.width) * bounds.width as f64;
        let back_y = ((rect.y - vb.y) / vb.height) * bounds.height as f64;
        assert!((back_x - local_pt.x as f64).abs() < 1e-3);
        assert!((back_y - local_pt.y as f64).abs() < 1e-3);
    }

    #[test]
    fn draft_annotation_updates_rect_and_arrow_in_source_coords() {
        let mut rect = begin_draft_annotation(
            OverlayTool::Rect,
            PointF64::new(100.0, 80.0),
            PALETTE[0],
            3.0,
        )
        .expect("rect draft");
        update_draft_annotation(
            &mut rect,
            PointF64::new(100.0, 80.0),
            PointF64::new(40.0, 160.0),
        );
        match rect.kind {
            AnnotationKind::Rect {
                x,
                y,
                width,
                height,
                ..
            } => {
                assert_eq!((x, y, width, height), (40.0, 80.0, 60.0, 80.0));
            }
            _ => panic!("expected rect"),
        }

        let mut arrow = begin_draft_annotation(
            OverlayTool::Arrow,
            PointF64::new(10.0, 20.0),
            PALETTE[3],
            4.0,
        )
        .expect("arrow draft");
        update_draft_annotation(
            &mut arrow,
            PointF64::new(10.0, 20.0),
            PointF64::new(90.0, 50.0),
        );
        match arrow.kind {
            AnnotationKind::Arrow { x1, y1, x2, y2, .. } => {
                assert_eq!((x1, y1, x2, y2), (10.0, 20.0, 90.0, 50.0));
            }
            _ => panic!("expected arrow"),
        }
    }
}
