use std::sync::Arc;
use crate::css::{Color, Value};
use crate::dom::NodeData;
use crate::font::{self, GLYPH_HEIGHT, GLYPH_WIDTH};
use crate::image::{self, DecodedImage};
use crate::layout::{BoxType, LayoutBox, Rect};

#[derive(Debug, Clone, PartialEq)]
pub enum DisplayCommand {
    SolidColor(Color, Rect),
    DrawText(String, Color, Rect),
    DrawSizedText(String, Color, Rect, f32),
    DrawImage(Arc<DecodedImage>, Rect),
}

pub type DisplayList = Vec<DisplayCommand>;

pub struct Canvas {
    pub pixels: Vec<Color>,
    pub width: usize,
    pub height: usize,
    scale: f32,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self::with_scale(width, height, 1.0)
    }

    pub fn with_scale(width: usize, height: usize, scale: f32) -> Self {
        let width = (width as f32 * scale).round() as usize;
        let height = (height as f32 * scale).round() as usize;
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
            scale,
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn device_rect(&self, rect: Rect) -> Rect {
        Rect {
            x: rect.x * self.scale,
            y: rect.y * self.scale,
            width: rect.width * self.scale,
            height: rect.height * self.scale,
        }
    }

    pub fn paint_item(&mut self, item: &DisplayCommand) {
        self.paint_offset(item, 0.0, 0.0);
    }

    pub fn paint_offset(&mut self, item: &DisplayCommand, x: f32, y: f32) {
        let shifted = |mut rect: Rect| {
            rect.x += x;
            rect.y += y;
            rect
        };
        match item {
            DisplayCommand::SolidColor(color, rect) => {
                let rect = self.device_rect(shifted(*rect));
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
            DisplayCommand::DrawText(text, color, rect)
            | DisplayCommand::DrawSizedText(text, color, rect, _) => {
                let px_size = match item {
                    DisplayCommand::DrawSizedText(_, _, _, size) => *size,
                    _ => 14.0,
                };
                let px_size = px_size * self.scale;
                let rect = self.device_rect(shifted(*rect));
                if px_size <= 0.0 {
                    return;
                }
                if let Some(font) = font::system_font() {
                    let mut cursor_x = rect.x.max(0.0);
                    let baseline_y = rect.y.max(0.0) + px_size;
                    for ch in text.chars() {
                        let (metrics, bitmap) = font.rasterize(ch, px_size);
                        let gx = cursor_x.round() as isize + metrics.xmin as isize;
                        let gy = baseline_y.round() as isize - metrics.height as isize - metrics.ymin as isize;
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
                                let coverage = bitmap[row * metrics.width + col];
                                if coverage != 0 {
                                    let idx = y as usize * self.width + x as usize;
                                    self.pixels[idx] = blend_pixel(*color, self.pixels[idx], coverage);
                                }
                            }
                        }
                        cursor_x += metrics.advance_width;
                        if cursor_x >= self.width as f32 {
                            break;
                        }
                    }
                } else {
                    let mut cursor_x = rect.x.max(0.0);
                    let base_y = rect.y.max(0.0);
                    let unit = px_size / 14.0;
                    let glyph_width = (GLYPH_WIDTH as f32 * unit).round() as usize;
                    let glyph_height = (GLYPH_HEIGHT as f32 * unit).round() as usize;
                    for ch in text.chars() {
                        let rows = font::glyph(ch);
                        let start_x = cursor_x.round() as usize;
                        let start_y = base_y.round() as usize;
                        for dy in 0..glyph_height.min(self.height.saturating_sub(start_y)) {
                            let bits = rows[dy * GLYPH_HEIGHT / glyph_height];
                            for dx in 0..glyph_width.min(self.width.saturating_sub(start_x)) {
                                let column = dx * GLYPH_WIDTH / glyph_width;
                                if (bits >> (GLYPH_WIDTH - 1 - column)) & 1 == 1 {
                                    self.pixels[(start_y + dy) * self.width + start_x + dx] = *color;
                                }
                            }
                        }
                        cursor_x += (GLYPH_WIDTH + 1) as f32 * unit;
                        if cursor_x >= self.width as f32 {
                            break;
                        }
                    }
                }
            }
            DisplayCommand::DrawImage(img, rect) => {
                let rect = self.device_rect(shifted(*rect));
                let base_x = rect.x.max(0.0) as isize;
                let base_y = rect.y.max(0.0) as isize;
                let width = (img.width as f32 * self.scale).round() as usize;
                let height = (img.height as f32 * self.scale).round() as usize;
                for row in 0..height {
                    let y = base_y + row as isize;
                    if y < 0 || y as usize >= self.height {
                        continue;
                    }
                    for col in 0..width {
                        let x = base_x + col as isize;
                        if x < 0 || x as usize >= self.width {
                            continue;
                        }
                        let src = img.pixels[(row * img.height / height) * img.width + col * img.width / width];
                        if src.a != 0 {
                            let idx = y as usize * self.width + x as usize;
                            self.pixels[idx] = blend_pixel(src, self.pixels[idx], 255);
                        }
                    }
                }
            }
        }
    }
}

fn blend_pixel(source: Color, destination: Color, coverage: u8) -> Color {
    let source_alpha = source.a as f32 * coverage as f32 / (255.0 * 255.0);
    let destination_alpha = destination.a as f32 / 255.0 * (1.0 - source_alpha);
    let alpha = source_alpha + destination_alpha;
    if alpha == 0.0 {
        return destination;
    }
    let channel = |source: u8, destination: u8| {
        ((source as f32 * source_alpha + destination as f32 * destination_alpha) / alpha).round() as u8
    };
    Color {
        r: channel(source.r, destination.r),
        g: channel(source.g, destination.g),
        b: channel(source.b, destination.b),
        a: (alpha * 255.0).round() as u8,
    }
}

pub fn build_display_list(layout_root: &LayoutBox<'_>) -> DisplayList {
    build_display_list_with_fetcher(layout_root, |src| std::fs::read(src).ok())
}

pub fn build_display_list_with_fetcher<F>(layout_root: &LayoutBox<'_>, mut fetcher: F) -> DisplayList
where
    F: FnMut(&str) -> Option<Vec<u8>>,
{
    let mut list = Vec::new();
    // A display list owns one decoded bitmap per source, even when many
    // boxes refer to that image. No global cache keeps dead pages alive.
    let mut images = std::collections::HashMap::new();
    let mut lookup = |src: &str| {
        images.entry(src.to_owned()).or_insert_with(|| {
            let bytes = fetcher(src)?;
            image::decode(&bytes).ok().map(Arc::new)
        }).clone()
    };
    render_layout_box(&mut list, layout_root, &mut lookup, false);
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
    F: FnMut(&str) -> Option<Arc<DecodedImage>>,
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
    F: FnMut(&str) -> Option<Arc<DecodedImage>>,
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
    if let Some(decoded) = fetcher(src) {
        list.push(DisplayCommand::DrawImage(decoded, layout_box.dimensions.content));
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
                list.push(DisplayCommand::DrawSizedText(
                    trimmed.to_string(),
                    color,
                    layout_box.dimensions.content,
                    style.font_size(),
                ));
            }
        }
    }
}

fn render_background(list: &mut DisplayList, layout_box: &LayoutBox<'_>) {
    if let Some(color) = get_color(layout_box, "background-color") {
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
    fn duplicate_images_share_storage_only_for_the_display_list_lifetime() {
        let doc = html::parse("<div><img src='tile'><img src='tile'></div>");
        let sheet = css::parse("div {display:block}");
        let styled = style::style_tree(&doc, &sheet);
        let mut viewport = Dimensions::default();
        viewport.content.width = 500.0;
        let layout = layout_tree(&styled.children[0], viewport);
        let mut calls = 0;
        let list = build_display_list_with_fetcher(&layout, |_| {
            calls += 1;
            Some(br#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"/>"#.to_vec())
        });
        let mut images = list.iter().filter_map(|item| match item {
            DisplayCommand::DrawImage(img, _) => Some(img),
            _ => None,
        });
        let first = images.next().unwrap();
        assert!(Arc::ptr_eq(first, images.next().unwrap()));
        assert_eq!(calls, 1);
        let weak = Arc::downgrade(first);
        drop(list);
        assert!(weak.upgrade().is_none());
    }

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
