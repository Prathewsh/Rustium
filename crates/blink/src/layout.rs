use crate::css::{GridTrack, Unit, Value};
use crate::dom::NodeData;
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

#[derive(Clone, Copy)]
struct LayoutContext {
    positioned: Rect,
    table_columns: usize,
}

pub fn layout_tree<'a>(
    node: &'a StyledNode<'a>,
    mut containing_block: Dimensions,
) -> LayoutBox<'a> {
    let context = LayoutContext {
        positioned: containing_block.content,
        table_columns: 0,
    };
    containing_block.content.height = 0.0;
    let mut root = build_layout_tree(node, false);
    root.layout(containing_block, context);
    root
}

fn build_layout_tree<'a>(style_node: &'a StyledNode<'a>, blockify: bool) -> LayoutBox<'a> {
    let display = style_node.display();
    let mut root = LayoutBox::new(if blockify || display.is_block() {
        BoxType::BlockNode(style_node)
    } else {
        BoxType::InlineNode(style_node)
    });

    for child in &style_node.children {
        let child_display = child.display();
        if child_display == Display::None || matches!(child.node.data, NodeData::Comment(_)) {
            continue;
        }
        let abs = position(child) == "absolute";
        let item =
            matches!(display, Display::Grid | Display::Flex) && child.node.as_element().is_some();
        if child_display.is_block() || abs || item {
            root.children.push(build_layout_tree(child, abs || item));
        } else if matches!(child.node.data, NodeData::Text(ref text) if text.trim().is_empty())
            && matches!(
                display,
                Display::Grid
                    | Display::Flex
                    | Display::Table
                    | Display::TableGroup
                    | Display::TableRow
            )
        {
            continue;
        } else {
            root.get_inline_container()
                .children
                .push(build_layout_tree(child, false));
        }
    }
    root
}

fn position<'a>(style: &'a StyledNode<'_>) -> &'a str {
    match style.value("position") {
        Some(Value::Keyword(value)) => value.as_str(),
        _ => "static",
    }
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
                if !matches!(
                    self.children.last(),
                    Some(LayoutBox {
                        box_type: BoxType::AnonymousBlock,
                        ..
                    })
                ) {
                    self.children.push(LayoutBox::new(BoxType::AnonymousBlock));
                }
                self.children.last_mut().unwrap()
            }
        }
    }

    fn style_node(&self) -> Option<&'a StyledNode<'a>> {
        match self.box_type {
            BoxType::BlockNode(node) | BoxType::InlineNode(node) => Some(node),
            BoxType::AnonymousBlock => None,
        }
    }

    fn is_absolute(&self) -> bool {
        self.style_node()
            .is_some_and(|style| position(style) == "absolute")
    }

    fn translate(&mut self, x: f32, y: f32) {
        self.dimensions.content.x += x;
        self.dimensions.content.y += y;
        for child in &mut self.children {
            child.translate(x, y);
        }
    }

    fn layout(&mut self, mut containing_block: Dimensions, context: LayoutContext) {
        let style = self.style_node();
        let position = style.map_or("static", position);
        let reference = context.positioned;
        let offset = |name, basis| {
            style
                .and_then(|s| s.value(name))
                .and_then(|value| match value {
                    Value::Length(value, Unit::Percent) => Some(value * basis / 100.0),
                    Value::Length(..) => Some(to_px(value)),
                    _ => None,
                })
        };

        if position == "absolute" {
            let left = offset("left", reference.width).unwrap_or(0.0);
            let right = offset("right", reference.width).unwrap_or(0.0);
            let top = offset("top", reference.height).unwrap_or(0.0);
            containing_block = Dimensions {
                content: Rect {
                    x: reference.x + left,
                    y: reference.y + top,
                    width: (reference.width - left - right).max(0.0),
                    height: 0.0,
                },
                ..Dimensions::default()
            };
        }

        match self.box_type {
            BoxType::BlockNode(_) => self.layout_block(containing_block, context),
            BoxType::AnonymousBlock => self.layout_inline_container(containing_block, context),
            BoxType::InlineNode(_) => self.layout_inline(containing_block, context),
        }

        if position == "relative" {
            let dx = offset("left", containing_block.content.width)
                .or_else(|| offset("right", containing_block.content.width).map(|value| -value))
                .unwrap_or(0.0);
            let dy = offset("top", reference.height)
                .or_else(|| offset("bottom", reference.height).map(|value| -value))
                .unwrap_or(0.0);
            if dx != 0.0 || dy != 0.0 {
                self.translate(dx, dy);
            }
        } else if position == "absolute" {
            let bounds = self.dimensions.border_box();
            let dx = offset("right", reference.width)
                .filter(|_| offset("left", reference.width).is_none())
                .map_or(0.0, |right| {
                    reference.x + reference.width - right - bounds.x - bounds.width
                });
            let dy = offset("bottom", reference.height)
                .filter(|_| offset("top", reference.height).is_none())
                .map_or(0.0, |bottom| {
                    reference.y + reference.height - bottom - bounds.y - bounds.height
                });
            if dx != 0.0 || dy != 0.0 {
                self.translate(dx, dy);
            }
        }
    }

    fn layout_inline_container(&mut self, containing_block: Dimensions, context: LayoutContext) {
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
            child.layout(cb, context);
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

    fn layout_inline(&mut self, containing_block: Dimensions, context: LayoutContext) {
        self.dimensions.content.x = containing_block.content.x;
        self.dimensions.content.y = containing_block.content.y + containing_block.content.height;
        self.dimensions.content.width = estimate_inline_width(self);
        self.dimensions.content.height = 0.0;

        if let BoxType::InlineNode(style) = self.box_type {
            if let crate::dom::NodeData::Text(ref t) = style.node.data {
                if !t.trim().is_empty() {
                    self.dimensions.content.height = style.font_size() * (22.0 / 14.0);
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
            child.layout(cb, context);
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

    fn layout_block(&mut self, containing_block: Dimensions, mut context: LayoutContext) {
        self.calculate_block_width(containing_block);
        self.calculate_block_position(containing_block);
        let style = self.get_style_node();
        if matches!(position(style), "relative" | "absolute") {
            context.positioned = self.dimensions.padding_box();
            if let Some(Value::Length(height, Unit::Px)) = style.value("height") {
                context.positioned.height += height;
            }
        }
        if style.display() == Display::Table {
            context.table_columns = self.table_columns();
        }
        self.layout_block_children(context);
        self.calculate_block_height();
        if matches!(position(style), "relative" | "absolute") {
            context.positioned = self.dimensions.padding_box();
        }
        for child in self.children.iter_mut().filter(|child| child.is_absolute()) {
            child.layout(self.dimensions, context);
        }
    }

    fn calculate_block_width(&mut self, containing_block: Dimensions) {
        let style = self.get_style_node();
        let to_pixels = |value: &Value| match value {
            Value::Length(amount, Unit::Percent) => containing_block.content.width * amount / 100.0,
            _ => to_px(value),
        };
        let auto = Value::Keyword("auto".to_string());
        let zero = Value::Length(0.0, Unit::Px);

        let mut width = style.value("width").unwrap_or(&auto).clone();
        let mut margin_left = lookup(style, &["margin-left", "margin"], &zero);
        let mut margin_right = lookup(style, &["margin-right", "margin"], &zero);
        let border_left = lookup(style, &["border-left-width", "border-width"], &zero);
        let border_right = lookup(style, &["border-right-width", "border-width"], &zero);
        let padding_left = lookup(style, &["padding-left", "padding"], &zero);
        let padding_right = lookup(style, &["padding-right", "padding"], &zero);

        let edges = [&border_left, &border_right, &padding_left, &padding_right]
            .into_iter()
            .map(to_pixels)
            .sum::<f32>();
        let inset = if matches!(style.value("box-sizing"), Some(Value::Keyword(s)) if s == "border-box")
        {
            edges
        } else {
            0.0
        };
        let limit = |key| {
            style
                .value(key)
                .filter(|v| matches!(v, Value::Length(..)))
                .map(|value| (to_pixels(value) - inset).max(0.0))
        };
        let available = containing_block.content.width
            - edges
            - to_pixels(&margin_left)
            - to_pixels(&margin_right);
        let preferred = limit("width").unwrap_or(available);
        let constrained = preferred
            .min(limit("max-width").unwrap_or(f32::INFINITY))
            .max(limit("min-width").unwrap_or(0.0));
        if width != auto || constrained != preferred {
            width = Value::Length(constrained, Unit::Px);
        }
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
        .map(|v| to_pixels(v))
        .sum();

        let underflow = containing_block.content.width - total;
        match (width == auto, margin_left == auto, margin_right == auto) {
            (false, false, false) => {
                margin_right = Value::Length(to_pixels(&margin_right) + underflow, Unit::Px);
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
                    margin_right = Value::Length(to_pixels(&margin_right) + underflow, Unit::Px);
                }
            }
            (false, true, true) => {
                margin_left = Value::Length(underflow / 2.0, Unit::Px);
                margin_right = Value::Length(underflow / 2.0, Unit::Px);
            }
        }

        let d = &mut self.dimensions;
        d.content.width = to_pixels(&width);
        d.padding.left = to_pixels(&padding_left);
        d.padding.right = to_pixels(&padding_right);
        d.border.left = to_pixels(&border_left);
        d.border.right = to_pixels(&border_right);
        d.margin.left = to_pixels(&margin_left);
        d.margin.right = to_pixels(&margin_right);
    }

    fn calculate_block_position(&mut self, containing_block: Dimensions) {
        let style = self.get_style_node();
        let d = &mut self.dimensions;
        let zero = Value::Length(0.0, Unit::Px);

        d.margin.top = to_px(&lookup(style, &["margin-top", "margin"], &zero));
        d.margin.bottom = to_px(&lookup(style, &["margin-bottom", "margin"], &zero));
        d.border.top = to_px(&lookup(style, &["border-top-width", "border-width"], &zero));
        d.border.bottom = to_px(&lookup(
            style,
            &["border-bottom-width", "border-width"],
            &zero,
        ));
        d.padding.top = to_px(&lookup(style, &["padding-top", "padding"], &zero));
        d.padding.bottom = to_px(&lookup(style, &["padding-bottom", "padding"], &zero));

        d.content.x = containing_block.content.x + d.margin.left + d.border.left + d.padding.left;
        d.content.y = containing_block.content.height
            + containing_block.content.y
            + d.margin.top
            + d.border.top
            + d.padding.top;
    }

    fn table_columns(&self) -> usize {
        match self.get_style_node().display() {
            Display::TableRow => self.children.iter().map(Self::column_span).sum(),
            Display::Table | Display::TableGroup => self
                .children
                .iter()
                .filter(|child| {
                    child.style_node().is_some_and(|style| {
                        matches!(style.display(), Display::TableRow | Display::TableGroup)
                    })
                })
                .map(Self::table_columns)
                .max()
                .unwrap_or(1),
            _ => 1,
        }
    }

    fn column_span(&self) -> usize {
        self.style_node()
            .and_then(|style| style.node.as_element())
            .and_then(|element| element.attr("colspan"))
            .and_then(|span| span.parse::<usize>().ok())
            .unwrap_or(1)
            .clamp(1, 1000)
    }

    fn layout_block_children(&mut self, context: LayoutContext) {
        let style = self.get_style_node();
        let width = self.dimensions.content.width;
        let gap = |property| {
            style
                .value(property)
                .or_else(|| style.value("gap"))
                .map_or(0.0, to_px)
                .max(0.0)
        };
        let column_gap = gap("column-gap");
        let row_gap = gap("row-gap");
        match style.display() {
            Display::Grid => {
                let tracks = match style.value("grid-template-columns") {
                    Some(Value::GridTracks(tracks)) => tracks.as_slice(),
                    _ => &[GridTrack::Fraction(1.0)],
                };
                let free = (width - column_gap * tracks.len().saturating_sub(1) as f32).max(0.0);
                let mut fixed = 0.0;
                let mut fractions = 0.0;
                for track in tracks {
                    match *track {
                        GridTrack::Fraction(fraction) => fractions += fraction,
                        GridTrack::Fixed(amount, unit) => fixed += track_width(amount, unit, width),
                    }
                }
                let fraction_width = (free - fixed).max(0.0) / fractions.max(1.0);
                let widths: Vec<_> = tracks
                    .iter()
                    .map(|track| match *track {
                        GridTrack::Fraction(fraction) => fraction * fraction_width,
                        GridTrack::Fixed(amount, unit) => track_width(amount, unit, width),
                    })
                    .collect();
                self.layout_columns(&widths, column_gap, row_gap, context, false);
            }
            Display::Flex if !matches!(style.value("flex-direction"), Some(Value::Keyword(value)) if value == "column") =>
            {
                let count = self
                    .children
                    .iter()
                    .filter(|child| !child.is_absolute())
                    .count()
                    .max(1);
                let share = (width - column_gap * (count - 1) as f32).max(0.0) / count as f32;
                self.layout_columns(&vec![share; count], column_gap, row_gap, context, false);
            }
            Display::TableRow => {
                let columns = context.table_columns.max(self.table_columns()).max(1);
                self.layout_columns(
                    &vec![width / columns as f32; columns],
                    0.0,
                    0.0,
                    context,
                    true,
                );
            }
            _ => {
                let dimensions = &mut self.dimensions;
                for child in self
                    .children
                    .iter_mut()
                    .filter(|child| !child.is_absolute())
                {
                    child.layout(*dimensions, context);
                    dimensions.content.height += child.dimensions.margin_box().height;
                }
            }
        }
    }

    fn layout_columns(
        &mut self,
        widths: &[f32],
        column_gap: f32,
        row_gap: f32,
        context: LayoutContext,
        table: bool,
    ) {
        let mut column = 0;
        let mut x = 0.0;
        let mut y = 0.0;
        let mut row_height = 0.0_f32;
        for child in self
            .children
            .iter_mut()
            .filter(|child| !child.is_absolute())
        {
            let mut containing = self.dimensions;
            if column == widths.len() {
                x = 0.0;
                y += row_height + row_gap;
                row_height = 0.0;
                column = 0;
            }
            let span = if table {
                child.column_span().min(widths.len() - column)
            } else {
                1
            };
            let width: f32 = widths[column..column + span].iter().sum();
            containing.content.x += x;
            containing.content.y += y;
            containing.content.width = width;
            containing.content.height = 0.0;
            child.layout(containing, context);
            row_height = row_height.max(child.dimensions.margin_box().height);
            column += span;
            x += width + column_gap;
        }
        self.dimensions.content.height = y + row_height;
    }

    fn calculate_block_height(&mut self) {
        let style = self.get_style_node();
        let d = &self.dimensions;
        let inset = if matches!(style.value("box-sizing"), Some(Value::Keyword(s)) if s == "border-box")
        {
            d.padding.top + d.padding.bottom + d.border.top + d.border.bottom
        } else {
            0.0
        };
        let limit = |name| match style.value(name) {
            Some(Value::Length(h, Unit::Px)) => Some((h - inset).max(0.0)),
            _ => None,
        };
        let explicit = limit("height");
        let min = limit("min-height").unwrap_or(0.0);
        let max = limit("max-height").unwrap_or(f32::INFINITY);
        if explicit.is_none() && self.dimensions.content.height == 0.0 {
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
                        self.dimensions.content.height = style.font_size() * (22.0 / 14.0);
                    }
                }
            }
        }
        self.dimensions.content.height = explicit
            .unwrap_or(self.dimensions.content.height)
            .min(max)
            .max(min);
    }
}

fn track_width(amount: f32, unit: Unit, available: f32) -> f32 {
    match unit {
        Unit::Percent => amount * available / 100.0,
        _ => to_px(&Value::Length(amount, unit)),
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
                    let size = style.font_size();
                    crate::font::system_font().map_or_else(
                        || s.chars().count() as f32 * 7.5 * size / 14.0,
                        |font| {
                            s.chars()
                                .map(|ch| font.metrics(ch, size).advance_width)
                                .sum()
                        },
                    )
                }
            }
            crate::dom::NodeData::Element(el) if el.tag_name == "img" => el
                .attr("width")
                .and_then(|s| s.parse::<f32>().ok())
                .unwrap_or(32.0),
            _ => layout_box.children.iter().map(estimate_inline_width).sum(),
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

/// Associate painted boxes with DOM paths. Anonymous layout wrappers and
/// display:none siblings mean that layout indices cannot be used as DOM indices.
pub fn event_targets(root: &crate::dom::Node, layout: &LayoutBox<'_>) -> Vec<(Rect, Vec<usize>)> {
    use crate::dom::Node;
    use std::collections::HashMap;
    type Paths = HashMap<*const Node, Vec<usize>>;
    fn index(node: &Node, path: &mut Vec<usize>, paths: &mut Paths) {
        if node.as_element().is_some() {
            paths.insert(node, path.clone());
        }
        for (i, child) in node.children.iter().enumerate() {
            path.push(i);
            index(child, path, paths);
            path.pop();
        }
    }
    fn visit(layout: &LayoutBox<'_>, paths: &Paths, out: &mut Vec<(Rect, Vec<usize>)>) {
        if let BoxType::BlockNode(style) | BoxType::InlineNode(style) = layout.box_type {
            if let Some(path) = paths.get(&std::ptr::from_ref(style.node)) {
                out.push((layout.dimensions.border_box(), path.clone()));
            }
        }
        for child in &layout.children {
            visit(child, paths, out);
        }
    }
    let mut paths = Paths::new();
    index(root, &mut Vec::new(), &mut paths);
    let mut targets = Vec::new();
    visit(layout, &paths, &mut targets);
    targets
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{css, html, style};

    fn layout_fixture(html_source: &str, css_source: &str, verify: impl FnOnce(&LayoutBox<'_>)) {
        let dom = html::parse(html_source);
        let sheet = css::parse(css_source);
        let styled = style::style_tree(&dom, &sheet);
        let mut viewport = Dimensions::default();
        viewport.content.width = 300.0;
        viewport.content.height = 200.0;
        verify(&layout_tree(&styled.children[0], viewport));
    }

    #[test]
    fn hit_targets_keep_dom_indices_across_hidden_siblings() {
        let dom = html::parse("<main><i>hidden</i><button>Go</button></main>");
        let sheet = css::parse("main {display:block} i {display:none}");
        let styled = style::style_tree(&dom, &sheet);
        let mut viewport = Dimensions::default();
        viewport.content.width = 320.0;
        let layout = layout_tree(&styled, viewport);
        let targets = event_targets(&dom, &layout);
        let (rect, path) = targets.last().unwrap();
        assert_eq!(path, &[0, 1]);
        assert!(rect.width > 0.0 && rect.height > 0.0);
    }

    #[test]
    fn constrains_border_box_and_expands_shorthands_with_priority() {
        layout_fixture(
            "<main style='padding-left: 50px'></main>",
            "main { display:block; width:100%; max-width:200px; box-sizing:border-box;
                margin: 10px auto; padding: 4px 8px 12px 16px !important; min-height:40px; }",
            |layout| {
                let d = layout.dimensions;
                assert_eq!((d.content.x, d.content.y), (66.0, 14.0));
                assert_eq!((d.content.width, d.content.height), (176.0, 24.0));
            },
        );
    }

    #[test]
    fn lays_out_fixed_and_fractional_grid_tracks_with_gaps() {
        layout_fixture(
            "<main><div></div><div></div><div></div><div></div></main>",
            "main { display: grid; grid-template-columns: 60px repeat(2, 1fr); gap: 10px; } div { height: 20px; }",
            |layout| {
                let areas: Vec<_> = layout.children.iter().map(|item| item.dimensions.content).collect();
                assert_eq!((areas[0].x, areas[0].width), (0.0, 60.0));
                assert_eq!((areas[1].x, areas[1].width), (70.0, 110.0));
                assert_eq!((areas[2].x, areas[2].width), (190.0, 110.0));
                assert_eq!((areas[3].x, areas[3].y), (0.0, 30.0));
                assert_eq!(layout.dimensions.content.height, 50.0);
            },
        );
    }

    #[test]
    fn positions_absolute_children_without_affecting_flow() {
        layout_fixture(
            "<main><div id='first'></div><div id='badge'></div><div id='last'></div></main>",
            "main { display: block; position: relative; width: 200px; }
             div { display: block; height: 30px; }
             #first { position: relative; left: -4px; }
             #badge { position: absolute; right: 10px; bottom: 5px; width: 20px; height: 10px; }",
            |layout| {
                let first = layout.children[0].dimensions.content;
                let badge = layout.children[1].dimensions.content;
                let last = layout.children[2].dimensions.content;
                assert_eq!((first.x, first.y), (-4.0, 0.0));
                assert_eq!((badge.x, badge.y), (170.0, 45.0));
                assert_eq!(last.y, 30.0);
                assert_eq!(layout.dimensions.content.height, 60.0);
            },
        );
    }

    #[test]
    fn aligns_table_cells_across_row_groups_and_column_spans() {
        layout_fixture(
            "<table><thead><tr><th colspan='2'>Heading</th><th>Third</th></tr></thead>
             <tbody><tr><td>First</td><td>Second</td><td>Third</td></tr></tbody></table>",
            "",
            |layout| {
                let header = &layout.children[0].children[0];
                let body = &layout.children[1].children[0];
                assert_eq!(header.children[0].dimensions.content.width, 200.0);
                assert_eq!(header.children[1].dimensions.content.x, 200.0);
                assert_eq!(body.children[1].dimensions.content.x, 100.0);
                assert_eq!(body.children[2].dimensions.content.x, 200.0);
                assert!(body.dimensions.content.y > header.dimensions.content.y);
            },
        );
    }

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
