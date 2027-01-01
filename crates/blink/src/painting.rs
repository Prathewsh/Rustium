use crate::css::{Color, Value};
use crate::dom::NodeData;
use crate::font::{self, GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::image::{self, DecodedImage};
use crate::layout::{BoxType, LayoutBox, Rect};

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayCommand {
    SolidColor(Color, Rect),
    DrawText(String, Color, Rect),
    DrawImage(DecodedImage, Rect),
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
                if let Some(font) = font::system_font() {
                    let px_size = 14.0_f32;
                    let mut cursor_x = rect.x.max(0.0);
                    let baseline_y = rect.y.max(0.0) + px_size;
                    for ch in text.chars() {
                        if !ch.is_ascii() && font.lookup_glyph_index(ch) == 0 {
                            continue;
                        }
                        let (metrics, bitmap) = font.rasterize(ch, px_size);
                        let gx = (cursor_x + metrics.xmin as f32) as isize;
                        let gy = (baseline_y - metrics.height as f32 - metrics.ymin as f32) as isize;
                        for row in 0..metrics.height {
                            let y = gy + row as isize;
                            if y < 0 || y as usize >= self.height {
                                continue;
                            }
                            for col in 0..metrics.width {
                                let x = gx + col as isize;
                                if x < 0 || x as usize >= self.width {
                                    continue;
                                }
                                let alpha = bitmap[row * metrics.width + col] as f32 / 255.0;
                                if alpha > 0.0 {
                                    let idx = y as usize * self.width + x as usize;
                                    let dst = self.pixels[idx];
                                    let blend = |fg: u8, bg: u8| -> u8 {
                                        ((fg as f32 * alpha) + (bg as f32 * (1.0 - alpha)))
                                            .round()
                                            .clamp(0.0, 255.0) as u8
                                    };
                                    self.pixels[idx] = Color {
                                        r: blend(color.r, dst.r),
                                        g: blend(color.g, dst.g),
                                        b: blend(color.b, dst.b),
                                        a: 255,
                                    };
                                }
                            }
                        }
                        cursor_x += metrics.advance_width;
                        if cursor_x >= self.width as f32 {
                            break;
                        }
                    }
                } else {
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
            DisplayCommand::DrawImage(img, rect) => {
                let base_x = rect.x.max(0.0) as isize;
                let base_y = rect.y.max(0.0) as isize;
                for row in 0..img.height {
                    let y = base_y + row as isize;
                    if y < 0 || y as usize >= self.height {
                        continue;
                    }
                    for col in 0..img.width {
                        let x = base_x + col as isize;
                        if x < 0 || x as usize >= self.width {
                            continue;
                        }
                        let src = img.pixels[row * img.width + col];
                        let alpha = src.a as f32 / 255.0;
                        if alpha > 0.0 {
                            let idx = y as usize * self.width + x as usize;
                            let dst = self.pixels[idx];
                            let blend = |fg: u8, bg: u8| -> u8 {
                                ((fg as f32 * alpha) + (bg as f32 * (1.0 - alpha)))
                                    .round()
                                    .clamp(0.0, 255.0) as u8
                            };
                            self.pixels[idx] = Color {
                                r: blend(src.r, dst.r),
                                g: blend(src.g, dst.g),
                                b: blend(src.b, dst.b),
                                a: 255,
                            };
                        }
                    }
                }
            }
        }
    }
}

pub fn build_display_list(layout_root: &LayoutBox<'_>) -> DisplayList {
    let mut list = Vec::new();
    let mut fetcher = |src: &str| std::fs::read(src).ok();
    render_layout_box(&mut list, layout_root, &mut fetcher, false);
    list
}

pub fn build_display_list_with_fetcher<F>(layout_root: &LayoutBox<'_>, mut fetcher: F) -> DisplayList
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let mut list = Vec::new();
    render_layout_box(&mut list, layout_root, &mut fetcher, false);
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

fn render_layout_box<F>(
    list: &mut DisplayList,
    layout_box: &LayoutBox<'_>,
    fetcher: &mut F,
    in_link: bool,
) where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let is_link = in_link
        || matches!(
            layout_box.box_type,
            BoxType::BlockNode(s) | BoxType::InlineNode(s)
                if s.node.as_element().map(|e| e.tag_name == "a").unwrap_or(false)
        );
    render_background(list, layout_box);
    render_borders(list, layout_box);
    render_image(list, layout_box, fetcher);
    render_text(list, layout_box, is_link);
    for child in &layout_box.children {
        render_layout_box(list, child, fetcher, is_link);
    }
}

fn render_image<F>(list: &mut DisplayList, layout_box: &LayoutBox<'_>, fetcher: &mut F)
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let style = match layout_box.box_type {
        BoxType::BlockNode(s) | BoxType::InlineNode(s) => s,
        BoxType::AnonymousBlock => return,
    };
    let Some(el) = style.node.as_element() else {
        return;
    };
    if el.tag_name != "img" {
        return;
    }
    let Some(src) = el.attr("src") else {
        return;
    };
    if let Some(bytes) = fetcher(src) {
        if let Ok(decoded) = image::decode(&bytes) {
            list.push(DisplayCommand::DrawImage(
                decoded,
                layout_box.dimensions.content,
            ));
        }
    }
}

fn render_text(list: &mut DisplayList, layout_box: &LayoutBox<'_>, in_link: bool) {
    let default_color = if in_link {
        Color {
            r: 26,
            g: 115,
            b: 232,
            a: 255,
        }
    } else {
        Color {
            r: 32,
            g: 33,
            b: 36,
            a: 255,
        }
    };
    let color = get_color(layout_box, "color").unwrap_or(default_color);
    if let BoxType::InlineNode(style) = layout_box.box_type {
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
