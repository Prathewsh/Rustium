use crate::css::{Unit, Value};
use crate::style::{Display, StyledNode};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn expanded_by(&self, edge: EdgeSizes) -> Rect {
        Rect {
            x: self.x - edge.left,
            y: self.y - edge.top,
            width: self.width + edge.left + edge.right,
            height: self.height + edge.top + edge.bottom,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EdgeSizes {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Dimensions {
    pub content: Rect,
    pub padding: EdgeSizes,
    pub border: EdgeSizes,
    pub margin: EdgeSizes,
}

impl Dimensions {
    pub fn padding_box(&self) -> Rect {
        self.content.expanded_by(self.padding)
    }

    pub fn border_box(&self) -> Rect {
        self.padding_box().expanded_by(self.border)
    }

    pub fn margin_box(&self) -> Rect {
        self.border_box().expanded_by(self.margin)
    }
}

#[derive(Debug, Clone)]
pub enum BoxType<'a> {
    BlockNode(&'a StyledNode<'a>),
    InlineNode(&'a StyledNode<'a>),
    AnonymousBlock,
}

#[derive(Debug, Clone)]
pub struct LayoutBox<'a> {
    pub dimensions: Dimensions,
    pub box_type: BoxType<'a>,
    pub children: Vec<LayoutBox<'a>>,
}

pub fn layout_tree<'a>(node: &'a StyledNode<'a>, mut containing_block: Dimensions) -> LayoutBox<'a> {
    containing_block.content.height = 0.0;
    let mut root = build_layout_tree(node);
    root.layout(containing_block);
    root
}

fn build_layout_tree<'a>(style_node: &'a StyledNode<'a>) -> LayoutBox<'a> {
    let mut root = LayoutBox::new(match style_node.display() {
        Display::Block | Display::Flex => BoxType::BlockNode(style_node),
        Display::Inline => BoxType::InlineNode(style_node),
        Display::None => panic!("root node has display: none"),
    });

    for child in &style_node.children {
        match child.display() {
            Display::Block | Display::Flex => root.children.push(build_layout_tree(child)),
            Display::Inline => root
                .get_inline_container()
                .children
                .push(build_layout_tree(child)),
            Display::None => {}
        }
    }
    root
}

impl<'a> LayoutBox<'a> {
    fn new(box_type: BoxType<'a>) -> Self {
        Self {
            dimensions: Dimensions::default(),
            box_type,
            children: Vec::new(),
        }
    }

    fn get_style_node(&self) -> &'a StyledNode<'a> {
        match self.box_type {
            BoxType::BlockNode(node) | BoxType::InlineNode(node) => node,
            BoxType::AnonymousBlock => panic!("anonymous block has no style node"),
        }
    }

    fn get_inline_container(&mut self) -> &mut LayoutBox<'a> {
        match self.box_type {
            BoxType::InlineNode(_) | BoxType::AnonymousBlock => self,
            BoxType::BlockNode(_) => {
                if !matches!(self.children.last(), Some(LayoutBox { box_type: BoxType::AnonymousBlock, .. })) {
                    self.children.push(LayoutBox::new(BoxType::AnonymousBlock));
                }
                self.children.last_mut().unwrap()
            }
        }
    }

    fn layout(&mut self, containing_block: Dimensions) {
        match self.box_type {
            BoxType::BlockNode(_) => self.layout_block(containing_block),
            BoxType::AnonymousBlock => self.layout_inline_container(containing_block),
            BoxType::InlineNode(_) => self.layout_inline(containing_block),
        }
    }

    fn layout_inline_container(&mut self, containing_block: Dimensions) {
        self.dimensions.content.x = containing_block.content.x;
        self.dimensions.content.y = containing_block.content.y + containing_block.content.height;
        self.dimensions.content.width = containing_block.content.width;
        let max_w = containing_block.content.width.max(1.0);
        let mut cursor_x = 0.0_f32;
        let mut cursor_y = 0.0_f32;
        let mut line_h = 0.0_f32;

        for child in &mut self.children {
            let est_w = estimate_inline_width(child);
            if est_w == 0.0 && child.children.is_empty() {
                continue;
            }
            if cursor_x > 0.0 && cursor_x + est_w > max_w {
                cursor_x = 0.0;
                cursor_y += line_h.max(24.0);
                line_h = 0.0;
            }
            let mut cb = self.dimensions;
            cb.content.x = self.dimensions.content.x + cursor_x;
            cb.content.y = self.dimensions.content.y + cursor_y;
            cb.content.height = 0.0;
            cb.content.width = (max_w - cursor_x).max(0.0);
            child.layout(cb);
            let h = child.dimensions.content.height;
            if h > line_h {
                line_h = h;
            }
            if est_w > 0.0 {
                cursor_x += est_w + 8.0;
            }
        }
        self.dimensions.content.height = cursor_y + line_h;
    }

    fn layout_inline(&mut self, containing_block: Dimensions) {
        self.dimensions.content.x = containing_block.content.x;
        self.dimensions.content.y = containing_block.content.y + containing_block.content.height;
        self.dimensions.content.width = estimate_inline_width(self);
        self.dimensions.content.height = 0.0;

        if let BoxType::InlineNode(style) = self.box_type {
            if let crate::dom::NodeData::Text(ref t) = style.node.data {
                if !t.trim().is_empty() {
                    self.dimensions.content.height = 22.0;
                }
            } else if let Some(el) = style.node.as_element() {
                if el.tag_name == "img" {
                    let h = el
                        .attr("height")
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or(24.0);
                    self.dimensions.content.height = h;
                }
            }
        }
        let mut inner_x = 0.0_f32;
        for child in &mut self.children {
            let mut cb = self.dimensions;
            cb.content.x = self.dimensions.content.x + inner_x;
            cb.content.height = 0.0;
            child.layout(cb);
            let cw = child.dimensions.content.width;
            if cw > 0.0 {
                inner_x += cw + 4.0;
            }
            self.dimensions.content.height = self
                .dimensions
                .content
                .height
                .max(child.dimensions.content.height);
        }
    }

    fn layout_block(&mut self, containing_block: Dimensions) {
        self.calculate_block_width(containing_block);
        self.calculate_block_position(containing_block);
        self.layout_block_children();
        self.calculate_block_height();
    }

    fn calculate_block_width(&mut self, containing_block: Dimensions) {
        let style = self.get_style_node();
        let auto = Value::Keyword("auto".to_string());
        let zero = Value::Length(0.0, Unit::Px);

        let mut width = style.value("width").unwrap_or(&auto).clone();
        let mut margin_left = lookup(style, &["margin-left", "margin"], &zero);
        let mut margin_right = lookup(style, &["margin-right", "margin"], &zero);
        let border_left = lookup(style, &["border-left-width", "border-width"], &zero);
        let border_right = lookup(style, &["border-right-width", "border-width"], &zero);
        let padding_left = lookup(style, &["padding-left", "padding"], &zero);
        let padding_right = lookup(style, &["padding-right", "padding"], &zero);

        let total: f32 = [
            &margin_left,
            &margin_right,
            &border_left,
            &border_right,
            &padding_left,
            &padding_right,
            &width,
        ]
        .iter()
        .map(|v| to_px(v))
        .sum();

        let underflow = containing_block.content.width - total;
        match (width == auto, margin_left == auto, margin_right == auto) {
            (false, false, false) => {
                margin_right = Value::Length(to_px(&margin_right) + underflow, Unit::Px);
            }
            (false, false, true) => margin_right = Value::Length(underflow, Unit::Px),
            (false, true, false) => margin_left = Value::Length(underflow, Unit::Px),
            (true, _, _) => {
                if margin_left == auto {
                    margin_left = zero.clone();
                }
                if margin_right == auto {
                    margin_right = zero.clone();
                }
                if underflow >= 0.0 {
                    width = Value::Length(underflow, Unit::Px);
                } else {
                    width = zero.clone();
                    margin_right = Value::Length(to_px(&margin_right) + underflow, Unit::Px);
                }
            }
            (false, true, true) => {
                margin_left = Value::Length(underflow / 2.0, Unit::Px);
                margin_right = Value::Length(underflow / 2.0, Unit::Px);
            }
        }

        let d = &mut self.dimensions;
        d.content.width = to_px(&width);
        d.padding.left = to_px(&padding_left);
        d.padding.right = to_px(&padding_right);
        d.border.left = to_px(&border_left);
        d.border.right = to_px(&border_right);
        d.margin.left = to_px(&margin_left);
        d.margin.right = to_px(&margin_right);
    }

    fn calculate_block_position(&mut self, containing_block: Dimensions) {
        let style = self.get_style_node();
        let d = &mut self.dimensions;
        let zero = Value::Length(0.0, Unit::Px);

        d.margin.top = to_px(&lookup(style, &["margin-top", "margin"], &zero));
        d.margin.bottom = to_px(&lookup(style, &["margin-bottom", "margin"], &zero));
        d.border.top = to_px(&lookup(style, &["border-top-width", "border-width"], &zero));
        d.border.bottom = to_px(&lookup(style, &["border-bottom-width", "border-width"], &zero));
        d.padding.top = to_px(&lookup(style, &["padding-top", "padding"], &zero));
        d.padding.bottom = to_px(&lookup(style, &["padding-bottom", "padding"], &zero));

        d.content.x = containing_block.content.x + d.margin.left + d.border.left + d.padding.left;
        d.content.y = containing_block.content.height
            + containing_block.content.y
            + d.margin.top
            + d.border.top
            + d.padding.top;
    }

    fn layout_block_children(&mut self) {
        let is_flex_row = match self.box_type {
            BoxType::BlockNode(style) => {
                style.display() == Display::Flex
                    && !matches!(
                        style.value("flex-direction"),
                        Some(Value::Keyword(s)) if s == "column"
                    )
            }
            _ => false,
        };

        if is_flex_row && !self.children.is_empty() {
            let count = self.children.len() as f32;
            let share = self.dimensions.content.width / count;
            let base_x = self.dimensions.content.x;
            let base_y = self.dimensions.content.y;
            let mut max_h = 0.0_f32;
            for (i, child) in self.children.iter_mut().enumerate() {
                let mut cb = self.dimensions;
                cb.content.x = base_x + share * i as f32;
                cb.content.y = base_y;
                cb.content.width = share;
                cb.content.height = 0.0;
                child.layout(cb);
                max_h = max_h.max(child.dimensions.margin_box().height);
            }
            self.dimensions.content.height = max_h;
            return;
        }

        let d = &mut self.dimensions;
        for child in &mut self.children {
            child.layout(*d);
            d.content.height += child.dimensions.margin_box().height;
        }
    }

    fn calculate_block_height(&mut self) {
        let style = self.get_style_node();
        if let Some(Value::Length(h, Unit::Px)) = style.value("height") {
            self.dimensions.content.height = *h;
            return;
        }
        if self.dimensions.content.height == 0.0 {
            if let Some(el) = style.node.as_element() {
                if !matches!(
                    el.tag_name.as_str(),
                    "head" | "title" | "style" | "script" | "meta" | "link"
                ) {
                    let has_text = style.node.children.iter().any(|c| match &c.data {
                        crate::dom::NodeData::Text(t) => !t.trim().is_empty(),
                        _ => false,
                    });
                    if has_text {
                        self.dimensions.content.height = 22.0;
                    }
                }
            }
        }
    }
}

fn lookup(style: &StyledNode<'_>, keys: &[&str], default: &Value) -> Value {
    for key in keys {
        if let Some(v) = style.value(key) {
            return v.clone();
        }
    }
    default.clone()
}

fn to_px(value: &Value) -> f32 {
    match value {
        Value::Length(f, Unit::Px) => *f,
        Value::Length(f, Unit::Em | Unit::Rem) => *f * 16.0,
        Value::Length(f, Unit::Percent) => *f,
        _ => 0.0,
    }
}

fn estimate_inline_width(layout_box: &LayoutBox<'_>) -> f32 {
    match layout_box.box_type {
        BoxType::InlineNode(style) => match &style.node.data {
            crate::dom::NodeData::Text(t) => {
                let s = t.trim();
                if s.is_empty() {
                    0.0
                } else {
                    s.chars().count() as f32 * 7.5
                }
            }
            crate::dom::NodeData::Element(el) if el.tag_name == "img" => el
                .attr("width")
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(32.0),
            _ => layout_box
                .children
                .iter()
                .map(estimate_inline_width)
                .sum(),
        },
        _ => 0.0,
    }
}

pub fn collect_links(layout_root: &LayoutBox<'_>) -> Vec<(Rect, String)> {
    let mut out = Vec::new();
    collect_links_rec(layout_root, &mut out);
    out
}

fn collect_links_rec(layout_box: &LayoutBox<'_>, out: &mut Vec<(Rect, String)>) {
    match layout_box.box_type {
        BoxType::BlockNode(style) | BoxType::InlineNode(style) => {
            if let Some(el) = style.node.as_element() {
                if el.tag_name == "a" {
                    if let Some(href) = el.attr("href") {
                        let r = layout_box.dimensions.content;
                        let rect = Rect {
                            x: r.x,
                            y: r.y,
                            width: r.width.max(40.0),
                            height: r.height.max(20.0),
                        };
                        out.push((rect, href.to_string()));
                    }
                }
            }
        }
        BoxType::AnonymousBlock => {}
    }
    for child in &layout_box.children {
        collect_links_rec(child, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{css, html, style};

    #[test]
    fn computes_block_dimensions() {
        let doc = html::parse(r#"<div id="root"><div id="child"></div></div>"#);
        let sheet = css::parse(
            "div { display: block; } #child { height: 40px; padding: 10px; margin: 5px; }",
        );
        let styled = style::style_tree(&doc, &sheet);
        let mut viewport = Dimensions::default();
        viewport.content.width = 800.0;
        let layout = layout_tree(&styled.children[0], viewport);
        let child = &layout.children[0];
        assert_eq!(child.dimensions.content.height, 40.0);
        assert_eq!(child.dimensions.content.width, 770.0);
        assert_eq!(layout.dimensions.content.height, 70.0);
    }

    #[test]
    fn hides_head_and_stacks_text_vertically() {
        let doc = html::parse(
            r#"<html><head><style>body{color:red}</style></head><body><h1>Title</h1><p>Body</p></body></html>"#,
        );
        let sheet = css::parse("html, body, h1, p { display: block; }");
        let styled = style::style_tree(&doc, &sheet);
        let mut viewport = Dimensions::default();
        viewport.content.width = 800.0;
        let layout = layout_tree(&styled.children[0], viewport);
        let body = &layout.children[0];
        assert_eq!(body.children.len(), 2);
        let h1_y = body.children[0].dimensions.content.y;
        let p_y = body.children[1].dimensions.content.y;
        assert!(p_y > h1_y, "expected p ({p_y}) below h1 ({h1_y})");
    }
}
