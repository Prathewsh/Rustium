use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub data: NodeData,
    pub children: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeData {
    Document,
    Element(ElementData),
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementData {
    pub tag_name: String,
    pub attributes: BTreeMap<String, String>,
}

impl Node {
    pub fn document(children: Vec<Node>) -> Self {
        Self {
            data: NodeData::Document,
            children,
        }
    }

    pub fn element(
        tag_name: impl Into<String>,
        attributes: BTreeMap<String, String>,
        children: Vec<Node>,
    ) -> Self {
        Self {
            data: NodeData::Element(ElementData {
                tag_name: tag_name.into(),
                attributes,
            }),
            children,
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            data: NodeData::Text(text.into()),
            children: Vec::new(),
        }
    }

    pub fn comment(text: impl Into<String>) -> Self {
        Self {
            data: NodeData::Comment(text.into()),
            children: Vec::new(),
        }
    }

    pub fn as_element(&self) -> Option<&ElementData> {
        match &self.data {
            NodeData::Element(el) => Some(el),
            _ => None,
        }
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.collect_text(&mut out);
        out
    }

    fn collect_text(&self, out: &mut String) {
        match &self.data {
            NodeData::Text(s) => out.push_str(s),
            _ => {
                for child in &self.children {
                    child.collect_text(out);
                }
            }
        }
    }

    pub fn find_by_tag(&self, tag: &str) -> Vec<&Node> {
        let target = tag.to_ascii_lowercase();
        let mut matches = Vec::new();
        self.collect_by_tag(&target, &mut matches);
        matches
    }

    pub fn find_by_id(&self, id: &str) -> Option<&Node> {
        if let NodeData::Element(el) = &self.data {
            if el.id() == Some(id) {
                return Some(self);
            }
        }
        for child in &self.children {
            if let Some(found) = child.find_by_id(id) {
                return Some(found);
            }
        }
        None
    }

    pub fn find_by_id_mut(&mut self, id: &str) -> Option<&mut Node> {
        if self.as_element().and_then(ElementData::id) == Some(id) {
            return Some(self);
        }
        self.children
            .iter_mut()
            .find_map(|child| child.find_by_id_mut(id))
    }

    fn collect_by_tag<'a>(&'a self, target: &str, out: &mut Vec<&'a Node>) {
        if let NodeData::Element(el) = &self.data {
            if el.tag_name == target {
                out.push(self);
            }
        }
        for child in &self.children {
            child.collect_by_tag(target, out);
        }
    }
}

impl ElementData {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn id(&self) -> Option<&str> {
        self.attr("id")
    }

    pub fn has_class(&self, class: &str) -> bool {
        self.attr("class")
            .map(|c| c.split_whitespace().any(|tok| tok == class))
            .unwrap_or(false)
    }
}
