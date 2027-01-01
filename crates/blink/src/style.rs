use std::collections::BTreeMap;

use crate::css::{Rule, Selector, SimpleSelector, Specificity, Stylesheet, Value};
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

    pub fn display(&self) -> Display {
        if let NodeData::Element(el) = &self.node.data {
            if matches!(
                el.tag_name.as_str(),
                "head" | "title" | "style" | "script" | "meta" | "link" | "noscript"
            ) {
                return Display::None;
            }
        }
        match self.value("display") {
            Some(Value::Keyword(s)) if s == "block" => Display::Block,
            Some(Value::Keyword(s)) if s == "flex" => Display::Flex,
            Some(Value::Keyword(s)) if s == "none" => Display::None,
            _ => Display::Inline,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Inline,
    Block,
    Flex,
    None,
}

pub fn style_tree<'a>(root: &'a Node, stylesheet: &'a Stylesheet) -> StyledNode<'a> {
    StyledNode {
        node: root,
        specified_values: match &root.data {
            NodeData::Element(el) => specified_values(el, stylesheet),
            _ => PropertyMap::new(),
        },
        children: root
            .children
            .iter()
            .map(|child| style_tree(child, stylesheet))
            .collect(),
    }
}

fn specified_values(elem: &ElementData, stylesheet: &Stylesheet) -> PropertyMap {
    let mut values = PropertyMap::new();
    let mut rules = matching_rules(elem, stylesheet);
    rules.sort_by_key(|(spec, _)| *spec);
    for (_, rule) in rules {
        for decl in &rule.declarations {
            values.insert(decl.name.clone(), decl.value.clone());
        }
    }
    if let Some(inline_css) = elem.attr("style") {
        for decl in crate::css::parse_inline_declarations(inline_css) {
            values.insert(decl.name, decl.value);
        }
    }
    values
}

fn matching_rules<'a>(
    elem: &ElementData,
    stylesheet: &'a Stylesheet,
) -> Vec<(Specificity, &'a Rule)> {
    stylesheet
        .rules
        .iter()
        .filter_map(|rule| match_rule(elem, rule))
        .collect()
}

fn match_rule<'a>(elem: &ElementData, rule: &'a Rule) -> Option<(Specificity, &'a Rule)> {
    rule.selectors
        .iter()
        .find(|sel| matches(elem, sel))
        .map(|sel| (sel.specificity(), rule))
}

fn matches(elem: &ElementData, selector: &Selector) -> bool {
    match selector {
        Selector::Simple(s) => matches_simple_selector(elem, s),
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
}
