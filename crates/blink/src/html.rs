use std::collections::BTreeMap;

use crate::dom::Node;

const VOID_ELEMENTS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

pub fn parse(input: &str) -> Node {
    let mut parser = Parser { pos: 0, input };
    let children = parser.parse_nodes();
    Node::document(children)
}

struct Parser<'a> {
    pos: usize,
    input: &'a str,
}

impl<'a> Parser<'a> {
    fn parse_nodes(&mut self) -> Vec<Node> {
        let mut nodes = Vec::new();
        loop {
            if self.eof() || self.starts_with("</") {
                break;
            }
            if let Some(node) = self.parse_node() {
                nodes.push(node);
            }
        }
        nodes
    }

    fn parse_node(&mut self) -> Option<Node> {
        if self.starts_with("<!--") {
            return Some(self.parse_comment());
        }
        if self.starts_with("<!") {
            self.consume_until('>');
            if self.starts_with(">") {
                self.pos += 1;
            }
            return None;
        }
        if self.starts_with("<") {
            return Some(self.parse_element());
        }
        let text = self.consume_while(|c| c != '<');
        if text.is_empty() {
            None
        } else {
            Some(Node::text(decode_entities(&text)))
        }
    }

    fn parse_comment(&mut self) -> Node {
        self.pos += "<!--".len();
        let end = self.input[self.pos..]
            .find("-->")
            .map(|i| self.pos + i)
            .unwrap_or(self.input.len());
        let text = self.input[self.pos..end].to_string();
        self.pos = (end + "-->".len()).min(self.input.len());
        Node::comment(text)
    }

    fn parse_element(&mut self) -> Node {
        self.expect('<');
        let tag_name = self.parse_tag_name();
        let attributes = self.parse_attributes();
        self.consume_whitespace();

        let self_closing = if self.starts_with("/>") {
            self.pos += 2;
            true
        } else {
            self.consume_if('>');
            false
        };

        if self_closing || VOID_ELEMENTS.contains(&tag_name.as_str()) {
            return Node::element(tag_name, attributes, Vec::new());
        }

        if tag_name == "script" || tag_name == "style" {
            let close_tag = format!("</{tag_name}");
            let rest = &self.input[self.pos..];
            let lower = rest.to_ascii_lowercase();
            let end_offset = lower.find(&close_tag).unwrap_or(rest.len());
            let raw = rest[..end_offset].to_string();
            self.pos += end_offset;
            if self.starts_with("</") {
                self.consume_until('>');
                self.consume_if('>');
            }
            let children = if raw.is_empty() {
                Vec::new()
            } else {
                vec![Node::text(raw)]
            };
            return Node::element(tag_name, attributes, children);
        }

        let children = self.parse_nodes();

        if self.starts_with("</") {
            self.pos += 2;
            let _ = self.parse_tag_name();
            self.consume_whitespace();
            self.consume_if('>');
        }

        Node::element(tag_name, attributes, children)
    }

    fn parse_tag_name(&mut self) -> String {
        self.consume_while(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            .to_ascii_lowercase()
    }

    fn parse_attributes(&mut self) -> BTreeMap<String, String> {
        let mut attrs = BTreeMap::new();
        loop {
            self.consume_whitespace();
            if self.eof() || self.starts_with(">") || self.starts_with("/>") {
                break;
            }
            let name = self
                .consume_while(|c| c != '=' && c != '>' && c != '/' && !c.is_whitespace())
                .to_ascii_lowercase();
            if name.is_empty() {
                break;
            }
            self.consume_whitespace();
            let value = if self.consume_if('=') {
                self.consume_whitespace();
                self.parse_attr_value()
            } else {
                String::new()
            };
            attrs.insert(name, value);
        }
        attrs
    }

    fn parse_attr_value(&mut self) -> String {
        match self.next_char() {
            Some(q @ ('"' | '\'')) => {
                self.pos += 1;
                let value = self.consume_while(|c| c != q);
                self.consume_if(q);
                value
            }
            _ => self.consume_while(|c| !c.is_whitespace() && c != '>'),
        }
    }

    fn next_char(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
    }

    fn starts_with(&self, s: &str) -> bool {
        self.input[self.pos..].starts_with(s)
    }

    fn eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn consume_if(&mut self, expected: char) -> bool {
        if self.next_char() == Some(expected) {
            self.pos += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: char) {
        let _ = self.consume_if(expected);
    }

    fn consume_whitespace(&mut self) {
        let _ = self.consume_while(char::is_whitespace);
    }

    fn consume_until(&mut self, stop: char) {
        let _ = self.consume_while(|c| c != stop);
    }

    fn consume_while<F>(&mut self, mut predicate: F) -> String
    where
        F: FnMut(char) -> bool,
    {
        let start = self.pos;
        while let Some(c) = self.next_char() {
            if !predicate(c) {
                break;
            }
            self.pos += c.len_utf8();
        }
        self.input[start..self.pos].to_string()
    }
}

fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&i| i <= 12) {
            let entity = &after[..semi];
            let decoded = match entity {
                "nbsp" => Some(" ".to_string()),
                "amp" => Some("&".to_string()),
                "lt" => Some("<".to_string()),
                "gt" => Some(">".to_string()),
                "quot" => Some("\"".to_string()),
                "apos" => Some("'".to_string()),
                "copy" => Some("\u{00A9}".to_string()),
                "reg" => Some("\u{00AE}".to_string()),
                "middot" => Some("\u{00B7}".to_string()),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push_str(&ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_document_with_elements_and_void_tags() {
        let html = r#"<!DOCTYPE html><!--hi--><html><body><h1 id="t" class="a b">Hello</h1><br><p>World</p></body></html>"#;
        let doc = parse(html);

        let h1 = doc.find_by_tag("h1");
        assert_eq!(h1.len(), 1);
        assert_eq!(h1[0].text_content(), "Hello");
        let el = h1[0].as_element().unwrap();
        assert_eq!(el.id(), Some("t"));
        assert!(el.has_class("b"));

        let br = doc.find_by_tag("br");
        assert_eq!(br.len(), 1);
        assert!(br[0].children.is_empty());

        let p = doc.find_by_tag("p");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].text_content(), "World");
    }

    #[test]
    fn parses_raw_script_containing_angle_brackets() {
        let html = r#"<html><head><script>if (a < b && c > d) {}</script></head><body><p>Visible</p></body></html>"#;
        let doc = parse(html);
        let p = doc.find_by_tag("p");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].text_content(), "Visible");
    }

    #[test]
    fn decodes_named_and_numeric_entities() {
        let html = r#"<p>&copy; 2027 &amp; &nbsp;&#2361;&#x2764;</p>"#;
        let doc = parse(html);
        let p = doc.find_by_tag("p");
        assert_eq!(p[0].text_content(), "\u{00A9} 2027 &  ह❤");
    }
}
