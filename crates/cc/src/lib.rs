use rustium_base::Id;
use rustium_blink::painting::{Canvas, DisplayCommand, DisplayList};

#[derive(Debug, Clone)]
pub struct Layer {
    pub id: Id,
    pub offset_x: f32,
    pub offset_y: f32,
    pub display_list: DisplayList,
    pub children: Vec<Layer>,
}

impl Layer {
    pub fn new(id: Id, display_list: DisplayList) -> Self {
        Self {
            id,
            offset_x: 0.0,
            offset_y: 0.0,
            display_list,
            children: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LayerTree {
    pub root: Layer,
}

pub struct Compositor;

impl Compositor {
    pub fn composite(tree: &LayerTree, width: usize, height: usize) -> Canvas {
        Self::composite_scaled(tree, width, height, 1.0)
    }

    pub fn composite_scaled(tree: &LayerTree, width: usize, height: usize, scale: f32) -> Canvas {
        let mut canvas = Canvas::with_scale(width, height, scale);
        Self::composite_layer(&mut canvas, &tree.root, 0.0, 0.0);
        canvas
    }

    fn composite_layer(canvas: &mut Canvas, layer: &Layer, parent_x: f32, parent_y: f32) {
        let ox = parent_x + layer.offset_x;
        let oy = parent_y + layer.offset_y;
        for cmd in &layer.display_list {
            let shifted = match cmd {
                DisplayCommand::SolidColor(color, rect) => {
                    let mut r = *rect;
                    r.x += ox;
                    r.y += oy;
                    DisplayCommand::SolidColor(*color, r)
                }
                DisplayCommand::DrawText(text, color, rect) => {
                    let mut r = *rect;
                    r.x += ox;
                    r.y += oy;
                    DisplayCommand::DrawText(text.clone(), *color, r)
                }
                DisplayCommand::DrawSizedText(text, color, rect, size) => {
                    let mut r = *rect;
                    r.x += ox;
                    r.y += oy;
                    DisplayCommand::DrawSizedText(text.clone(), *color, r, *size)
                }
                DisplayCommand::DrawImage(img, rect) => {
                    let mut r = *rect;
                    r.x += ox;
                    r.y += oy;
                    DisplayCommand::DrawImage(img.clone(), r)
                }
            };
            canvas.paint_item(&shifted);
        }
        for child in &layer.children {
            Self::composite_layer(canvas, child, ox, oy);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustium_blink::css::Color;
    use rustium_blink::layout::Rect;

    #[test]
    fn composites_offset_child_layer() {
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let mut child = Layer::new(
            Id(2),
            vec![DisplayCommand::SolidColor(
                red,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 4.0,
                    height: 4.0,
                },
            )],
        );
        child.offset_x = 5.0;
        child.offset_y = 2.0;

        let mut root = Layer::new(Id(1), Vec::new());
        root.children.push(child);

        let canvas = Compositor::composite(&LayerTree { root }, 16, 16);
        assert_eq!(canvas.pixels[2 * 16 + 5], red);
        assert_ne!(canvas.pixels[0], red);
    }
}
