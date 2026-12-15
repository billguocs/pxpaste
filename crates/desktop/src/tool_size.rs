use iced::mouse::ScrollDelta;

use crate::overlay::OverlayTool;

#[derive(Debug, Clone)]
pub struct ToolSize {
    pub stroke: f64,
    pub text: f64,
    pub zoom: f64,
    pub highlighter: f64,
    pub mosaic: f64,
    pub blur: f64,
    pub step: f64,
    pub input: String,
}

impl Default for ToolSize {
    fn default() -> Self {
        Self {
            stroke: 3.0,
            text: 18.0,
            zoom: 2.2,
            highlighter: 14.0,
            mosaic: 12.0,
            blur: 8.0,
            step: 30.0,
            input: "3".into(),
        }
    }
}

impl ToolSize {
    pub fn value(&self, tool: OverlayTool) -> f64 {
        match tool {
            OverlayTool::Text => self.text,
            OverlayTool::Magnifier => self.zoom,
            OverlayTool::Highlighter => self.highlighter,
            OverlayTool::Mosaic => self.mosaic,
            OverlayTool::Blur => self.blur,
            OverlayTool::Step => self.step,
            _ => self.stroke,
        }
    }

    pub fn refresh_input(&mut self, tool: OverlayTool) {
        self.input = self.value(tool).to_string();
    }

    pub fn edit(&mut self, tool: OverlayTool, input: String) {
        if let Ok(value) = input.parse::<f64>() {
            if value.is_finite() {
                self.set(tool, value);
            }
        }
        // Keep intermediate edits (including an empty field) until Enter or
        // the next scroll. Invalid text never replaces the last usable value.
        self.input = input;
    }

    fn set(&mut self, tool: OverlayTool, value: f64) {
        match tool {
            OverlayTool::Text => self.text = value.clamp(1.0, 512.0),
            OverlayTool::Magnifier => self.zoom = value.clamp(1.0, 32.0),
            OverlayTool::Highlighter => self.highlighter = value.clamp(1.0, 256.0),
            OverlayTool::Mosaic => self.mosaic = value.round().clamp(2.0, 256.0),
            OverlayTool::Blur => self.blur = value.round().clamp(1.0, 32.0),
            OverlayTool::Step => self.step = value.clamp(22.0, 256.0),
            _ => self.stroke = value.clamp(1.0, 256.0),
        }
    }

    pub fn scroll(&mut self, tool: OverlayTool, delta: ScrollDelta) {
        let steps = match delta {
            ScrollDelta::Lines { y, .. } => y as f64,
            ScrollDelta::Pixels { y, .. } => y as f64 / 40.0,
        };
        if !steps.is_finite() || steps == 0.0 {
            return;
        }
        let step = if tool == OverlayTool::Magnifier {
            0.1
        } else {
            1.0
        };
        let value = ((self.value(tool) + steps * step) * 10.0).round() / 10.0;
        self.set(tool, value);
        self.refresh_input(tool);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_wheel_update_actual_tool_values_independently() {
        let mut size = ToolSize::default();
        for (tool, input) in [
            (OverlayTool::Arrow, "12"),
            (OverlayTool::Text, "36"),
            (OverlayTool::Magnifier, "4.5"),
        ] {
            size.edit(tool, input.into());
            size.scroll(tool, ScrollDelta::Lines { x: 0.0, y: 2.0 });
        }
        assert_eq!((size.stroke, size.text, size.zoom), (14.0, 38.0, 4.7));
        size.edit(OverlayTool::Text, "".into());
        size.edit(OverlayTool::Text, "NaN".into());
        assert_eq!(size.text, 38.0);
        size.refresh_input(OverlayTool::Text);
        assert_eq!(size.input, "38");
        size.scroll(OverlayTool::Text, ScrollDelta::Pixels { x: 0.0, y: -40.0 });
        assert_eq!(size.text, 37.0);
        size.edit(OverlayTool::Magnifier, "999".into());
        assert_eq!(size.zoom, 32.0);
        size.edit(OverlayTool::Arrow, "-1".into());
        assert_eq!(size.stroke, 1.0);
    }
}
