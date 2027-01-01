use crate::css::{Color, Value};
use crate::dom::NodeData;
use crate::font::{self, GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::layout::{BoxType, LayoutBox, Rect};

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayCommand {
    SolidColor(Color, Rect),
    DrawText(String, Color, Rect),
}

pub type DisplayList = Vec<DisplayCommand>;

pub struct Canvas {
    pub pixels: Vec<Color>,
    pub width: usize,
    pub height: usize,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        let white = Color {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        };
        Self {
            pixels: vec![white; width * height],
            width,
            height,
        }
    }

    pub fn paint_item(&mut self, item: &DisplayCommand) {
        match item {
            DisplayCommand::SolidColor(color, rect) => {
                let x0 = (rect.x.max(0.0) as usize).min(self.width);
                let y0 = (rect.y.max(0.0) as usize).min(self.height);
                let x1 = ((rect.x + rect.width).max(0.0) as usize).min(self.width);
                let y1 = ((rect.y + rect.height).max(0.0) as usize).min(self.height);

                for y in y0..y1 {
                    for x in x0..x1 {
                        self.pixels[y * self.width + x] = *color;
                    }
                }
            }
            DisplayCommand::DrawText(text, color, rect) => {
                let mut cursor_x = rect.x.max(0.0) as usize;
                let base_y = rect.y.max(0.0) as usize;
                for ch in text.chars() {
                    let rows = font::glyph(ch);
                    for (dy, bits) in rows.iter().enumerate() {
                        let y = base_y + dy;
                        if y >= self.height {
                            break;
                        }
                        for dx in 0..GLYPH_WIDTH {
                            if (bits >> (GLYPH_WIDTH - 1 - dx)) & 1 == 1 {
                                let x = cursor_x + dx;
                                if x < self.width {
                                    self.pixels[y * self.width + x] = *color;
                                }
                            }
                        }
                    }
                    cursor_x += GLYPH_WIDTH + 1;
                    if cursor_x >= self.width {
                        break;
                    }
                }
                let _ = GLYPH_HEIGHT;
            }
        }
    }
}

pub fn build_display_list(layout_root: &LayoutBox<'_>) -> DisplayList {
    let mut list = Vec::new();
    render_layout_box(&mut list, layout_root);
    list
}

pub fn paint(layout_root: &LayoutBox<'_>, bounds: Rect) -> Canvas {
    let display_list = build_display_list(layout_root);
    let mut canvas = Canvas::new(bounds.width as usize, bounds.height as usize);
    for item in &display_list {
        canvas.paint_item(item);
    }
    canvas
}

fn render_layout_box(list: &mut DisplayList, layout_box: &LayoutBox<'_>) {
    render_background(list, layout_box);
    render_borders(list, layout_box);
    render_text(list, layout_box);
    for child in &layout_box.children {
        render_layout_box(list, child);
    }
}

fn render_text(list: &mut DisplayList, layout_box: &LayoutBox<'_>) {
    let color = get_color(layout_box, "color").unwrap_or(Color {
        r: 0,
        g: 0,
        b: 0,
        a: 255,
    });
    match layout_box.box_type {
        BoxType::InlineNode(style) => {
            if let NodeData::Text(ref text) = style.node.data {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    list.push(DisplayCommand::DrawText(
                        trimmed.to_string(),
                        color,
                        layout_box.dimensions.content,
                    ));
                }
            }
        }
        BoxType::BlockNode(style) => {
            for child in &style.node.children {
                if let NodeData::Text(ref text) = child.data {
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        list.push(DisplayCommand::DrawText(
                            trimmed.to_string(),
                            color,
                            layout_box.dimensions.content,
                        ));
                    }
                }
            }
        }
        BoxType::AnonymousBlock => {}
    }
}

fn render_background(list: &mut DisplayList, layout_box: &LayoutBox<'_>) {
    if let Some(color) = get_color(layout_box, "background") {
        list.push(DisplayCommand::SolidColor(
            color,
            layout_box.dimensions.border_box(),
        ));
    }
}

fn render_borders(list: &mut DisplayList, layout_box: &LayoutBox<'_>) {
    let Some(color) = get_color(layout_box, "border-color") else {
        return;
    };
    let d = &layout_box.dimensions;
    let b = d.border_box();

    if d.border.left > 0.0 {
        list.push(DisplayCommand::SolidColor(
            color,
            Rect {
                x: b.x,
                y: b.y,
                width: d.border.left,
                height: b.height,
            },
        ));
    }
    if d.border.right > 0.0 {
        list.push(DisplayCommand::SolidColor(
            color,
            Rect {
                x: b.x + b.width - d.border.right,
                y: b.y,
                width: d.border.right,
                height: b.height,
            },
        ));
    }
    if d.border.top > 0.0 {
        list.push(DisplayCommand::SolidColor(
            color,
            Rect {
                x: b.x,
                y: b.y,
                width: b.width,
                height: d.border.top,
            },
        ));
    }
    if d.border.bottom > 0.0 {
        list.push(DisplayCommand::SolidColor(
            color,
            Rect {
                x: b.x,
                y: b.y + b.height - d.border.bottom,
                width: b.width,
                height: d.border.bottom,
            },
        ));
    }
}

fn get_color(layout_box: &LayoutBox<'_>, name: &str) -> Option<Color> {
    match layout_box.box_type {
        BoxType::BlockNode(style) | BoxType::InlineNode(style) => match style.value(name) {
            Some(Value::Color(c)) => Some(*c),
            _ => None,
        },
        BoxType::AnonymousBlock => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{layout_tree, Dimensions};
    use crate::{css, html, style};

    #[test]
    fn paints_background_color() {
        let doc = html::parse(r#"<div id="box"></div>"#);
        let sheet = css::parse("#box { display: block; width: 10px; height: 10px; background: #ff0000; }");
        let styled = style::style_tree(&doc, &sheet);
        let mut viewport = Dimensions::default();
        viewport.content.width = 20.0;
        let layout = layout_tree(&styled.children[0], viewport);
        let canvas = paint(
            &layout,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 20.0,
            },
        );
        assert_eq!(
            canvas.pixels[0],
            Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            }
        );
        assert_eq!(
            canvas.pixels[15],
            Color {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            }
        );
    }
}
