use std::collections::BTreeMap;

use crate::css::{
    Combinator, Rule, Selector, SimpleSelector, Specificity, Stylesheet, Unit, Value,
};
use crate::dom::{ElementData, Node, NodeData};

pub type PropertyMap = BTreeMap<String, Value>;

#[derive(Debug, Clone)]
pub struct StyledNode<'a> {
    pub node: &'a Node,
    pub specified_values: PropertyMap,
    pub children: Vec<StyledNode<'a>>,
}

impl<'a> StyledNode<'a> {
    pub fn value(&self, name: &str) -> Option<&Value> {
        self.specified_values.get(name)
    }

    pub fn font_size(&self) -> f32 {
        match self.value("font-size") {
            Some(Value::Length(size, Unit::Px)) => *size,
            _ => 14.0,
        }
    }

    pub fn display(&self) -> Display {
        if matches!(self.node.data, NodeData::Document) {
            return Display::Block;
        }
        if let NodeData::Element(el) = &self.node.data {
            if matches!(
                el.tag_name.as_str(),
                "head" | "title" | "style" | "script" | "meta" | "link" | "noscript"
            ) {
                return Display::None;
            }
        }
        match self.value("display") {
            Some(Value::Keyword(s)) => match s.as_str() {
                "block" => Display::Block,
                "flex" => Display::Flex,
                "grid" => Display::Grid,
                "table" => Display::Table,
                "table-row" => Display::TableRow,
                "table-row-group" | "table-header-group" | "table-footer-group" => {
                    Display::TableGroup
                }
                "table-cell" => Display::Block,
                "none" => Display::None,
                _ => Display::Inline,
            },
            _ => match self.node.as_element().map(|el| el.tag_name.as_str()) {
                Some("table") => Display::Table,
                Some("thead" | "tbody" | "tfoot") => Display::TableGroup,
                Some("tr") => Display::TableRow,
                Some("td" | "th" | "caption") => Display::Block,
                _ => Display::Inline,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Inline,
    Block,
    Flex,
    Grid,
    Table,
    TableGroup,
    TableRow,
    None,
}

impl Display {
    pub fn is_block(self) -> bool {
        !matches!(self, Self::Inline | Self::None)
    }
}

pub fn style_tree<'a>(root: &'a Node, stylesheet: &'a Stylesheet) -> StyledNode<'a> {
    style_subtree(root, stylesheet, &mut Vec::new(), None)
}

fn style_subtree<'a>(
    root: &'a Node,
    stylesheet: &'a Stylesheet,
    ancestors: &mut Vec<&'a ElementData>,
    parent_style: Option<&PropertyMap>,
) -> StyledNode<'a> {
    let element = root.as_element();
    let mut specified_values = element
        .map(|elem| specified_values(elem, stylesheet, ancestors))
        .unwrap_or_default();
    let parent_size = match parent_style.and_then(|values| values.get("font-size")) {
        Some(Value::Length(size, Unit::Px)) => *size,
        _ => 14.0,
    };
    let font_size = match specified_values.get("font-size") {
        Some(Value::Length(size, Unit::Px)) => *size,
        Some(Value::Length(size, Unit::Em)) => size * parent_size,
        Some(Value::Length(size, Unit::Rem)) => size * 14.0,
        Some(Value::Length(size, Unit::Percent)) => size * parent_size / 100.0,
        _ => parent_size,
    };
    specified_values.insert(
        "font-size".to_owned(),
        Value::Length(font_size.clamp(0.0, 512.0), Unit::Px),
    );
    if let Some(color) = parent_style.and_then(|values| values.get("color")) {
        specified_values
            .entry("color".to_owned())
            .or_insert_with(|| color.clone());
    }
    if let Some(elem) = element {
        ancestors.push(elem);
    }
    let children = root
        .children
        .iter()
        .map(|child| style_subtree(child, stylesheet, ancestors, Some(&specified_values)))
        .collect();
    if element.is_some() {
        ancestors.pop();
    }
    StyledNode {
        node: root,
        specified_values,
        children,
    }
}

fn specified_values(
    elem: &ElementData,
    stylesheet: &Stylesheet,
    ancestors: &[&ElementData],
) -> PropertyMap {
    let mut values = PropertyMap::new();
    let mut rules = matching_rules(elem, stylesheet, ancestors);
    rules.sort_by_key(|(spec, _)| *spec);
    let inline = elem
        .attr("style")
        .map(|css| crate::css::inline_for_viewport(css, stylesheet.viewport))
        .unwrap_or_default();
    for priority in [false, true] {
        for decl in rules
            .iter()
            .flat_map(|(_, rule)| &rule.declarations)
            .chain(&inline)
        {
            if decl.important == priority {
                apply_declaration(&mut values, &decl.name, &decl.value);
            }
        }
    }
    values
}

fn apply_declaration(values: &mut PropertyMap, name: &str, value: &Value) {
    // Single-value shorthands also reset earlier individual sides.
    match name {
        "padding" | "margin" | "border-width" => {
            for side in ["top", "right", "bottom", "left"] {
                let key = if name == "border-width" {
                    format!("border-{side}-width")
                } else {
                    format!("{name}-{side}")
                };
                values.insert(key, value.clone());
            }
        }
        "gap" => {
            values.insert("row-gap".into(), value.clone());
            values.insert("column-gap".into(), value.clone());
        }
        _ => {}
    }
    let property = match (name, value) {
        ("background", Value::Color(_)) => "background-color",
        _ => name,
    };
    values.insert(property.to_owned(), value.clone());
}

fn matching_rules<'a>(
    elem: &ElementData,
    stylesheet: &'a Stylesheet,
    ancestors: &[&ElementData],
) -> Vec<(Specificity, &'a Rule)> {
    stylesheet
        .rules
        .iter()
        .filter_map(|rule| match_rule(elem, rule, ancestors))
        .collect()
}

fn match_rule<'a>(
    elem: &ElementData,
    rule: &'a Rule,
    ancestors: &[&ElementData],
) -> Option<(Specificity, &'a Rule)> {
    rule.selectors
        .iter()
        .find(|sel| matches(elem, sel, ancestors))
        .map(|sel| (sel.specificity(), rule))
}

fn matches(elem: &ElementData, selector: &Selector, ancestors: &[&ElementData]) -> bool {
    match selector {
        Selector::Simple(s) => matches_simple_selector(elem, s),
        Selector::Complex {
            left,
            combinator,
            right,
        } => {
            if !matches_simple_selector(elem, right) {
                return false;
            }
            match combinator {
                Combinator::Child => ancestors
                    .split_last()
                    .is_some_and(|(parent, rest)| matches(parent, left, rest)),
                Combinator::Descendant => ancestors
                    .iter()
                    .enumerate()
                    .rev()
                    .any(|(index, ancestor)| matches(ancestor, left, &ancestors[..index])),
            }
        }
    }
}

fn matches_simple_selector(elem: &ElementData, selector: &SimpleSelector) -> bool {
    if let Some(ref tag) = selector.tag_name {
        if &elem.tag_name != tag {
            return false;
        }
    }
    if let Some(ref id) = selector.id {
        if elem.id() != Some(id.as_str()) {
            return false;
        }
    }
    if selector.class.iter().any(|c| !elem.has_class(c)) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{css, html};

    #[test]
    fn resolves_specificity_cascade() {
        let doc = html::parse(r#"<div id="hero" class="box">hi</div>"#);
        let sheet = css::parse(
            "div { display: inline; } .box { display: block; } #hero { display: none; }",
        );
        let styled = style_tree(&doc, &sheet);
        let div = &styled.children[0];
        assert_eq!(div.display(), Display::None);
    }

    #[test]
    fn matches_child_and_descendant_selectors_and_inherits_text_style() {
        let doc =
            html::parse("<main><section><p>Inside</p></section><p>Direct</p></main><p>Outside</p>");
        let sheet = css::parse(
            "main { font-size: 20px; color: red; }
             main p { font-size: 150%; }
             main > p { display: block; }
             p:hover { display: none; }
             p { font-size: 10px; }",
        );
        let styled = style_tree(&doc, &sheet);
        let main = &styled.children[0];
        let nested = &main.children[0].children[0];
        let direct = &main.children[1];
        let outside = &styled.children[1];

        assert_eq!(nested.display(), Display::Inline);
        assert_eq!(direct.display(), Display::Block);
        assert_eq!(outside.display(), Display::Inline);
        assert_eq!(direct.children[0].font_size(), 30.0);
        assert!(matches!(
            direct.children[0].value("color"),
            Some(Value::Color(_))
        ));
        assert_eq!(outside.children[0].font_size(), 10.0);
    }
}
