#[derive(Debug, Clone, PartialEq)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Simple(SimpleSelector),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimpleSelector {
    pub tag_name: Option<String>,
    pub id: Option<String>,
    pub class: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    pub name: String,
    pub value: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Keyword(String),
    Length(f32, Unit),
    Color(Color),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Px,
    Em,
    Rem,
    Percent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

pub type Specificity = (usize, usize, usize);

impl Selector {
    pub fn specificity(&self) -> Specificity {
        let Selector::Simple(ref s) = *self;
        let a = usize::from(s.id.is_some());
        let b = s.class.len();
        let c = usize::from(s.tag_name.is_some());
        (a, b, c)
    }
}

pub fn parse(source: &str) -> Stylesheet {
    let mut parser = Parser {
        pos: 0,
        input: source,
    };
    Stylesheet {
        rules: parser.parse_rules(),
    }
}

struct Parser<'a> {
    pos: usize,
    input: &'a str,
}

impl<'a> Parser<'a> {
    fn parse_rules(&mut self) -> Vec<Rule> {
        let mut rules = Vec::new();
        loop {
            self.consume_whitespace();
            if self.eof() {
                break;
            }
            if self.input[self.pos..].starts_with("/*") {
                self.pos += 2;
                if let Some(end) = self.input[self.pos..].find("*/") {
                    self.pos += end + 2;
                } else {
                    self.pos = self.input.len();
                }
                continue;
            }
            if self.next_char() == Some('@') {
                self.skip_at_rule();
                continue;
            }
            let before = self.pos;
            rules.push(self.parse_rule());
            if self.pos == before {
                if let Some(ch) = self.next_char() {
                    self.pos += ch.len_utf8();
                }
            }
        }
        rules
    }

    fn skip_at_rule(&mut self) {
        let mut depth = 0usize;
        while let Some(ch) = self.next_char() {
            self.pos += ch.len_utf8();
            match ch {
                '{' => depth += 1,
                '}' => {
                    if depth <= 1 {
                        break;
                    }
                    depth -= 1;
                }
                ';' if depth == 0 => break,
                _ => {}
            }
        }
    }

    fn parse_rule(&mut self) -> Rule {
        Rule {
            selectors: self.parse_selectors(),
            declarations: self.parse_declarations(),
        }
    }

    fn parse_selectors(&mut self) -> Vec<Selector> {
        let mut selectors = Vec::new();
        loop {
            selectors.push(Selector::Simple(self.parse_simple_selector()));
            self.consume_whitespace();
            match self.next_char() {
                Some(',') => {
                    self.pos += 1;
                    self.consume_whitespace();
                }
                Some('{') | None => break,
                Some(_) => break,
            }
        }
        selectors.sort_by(|a, b| b.specificity().cmp(&a.specificity()));
        selectors
    }

    fn parse_simple_selector(&mut self) -> SimpleSelector {
        let mut selector = SimpleSelector::default();
        while !self.eof() {
            match self.next_char() {
                Some('#') => {
                    self.pos += 1;
                    selector.id = Some(self.parse_identifier());
                }
                Some('.') => {
                    self.pos += 1;
                    selector.class.push(self.parse_identifier());
                }
                Some('*') => {
                    self.pos += 1;
                }
                Some(c) if is_ident_char(c) => {
                    selector.tag_name = Some(self.parse_identifier().to_ascii_lowercase());
                }
                _ => break,
            }
        }
        selector
    }

    fn parse_declarations(&mut self) -> Vec<Declaration> {
        let mut declarations = Vec::new();
        if !self.consume_if('{') {
            while let Some(ch) = self.next_char() {
                self.pos += ch.len_utf8();
                if ch == '{' {
                    break;
                }
                if ch == '}' {
                    return declarations;
                }
            }
        }
        loop {
            self.consume_whitespace();
            if self.eof() || self.next_char() == Some('}') {
                self.consume_if('}');
                break;
            }
            let before = self.pos;
            let decl = self.parse_declaration();
            if !decl.name.is_empty() {
                declarations.push(decl);
            }
            if self.pos == before {
                if let Some(ch) = self.next_char() {
                    self.pos += ch.len_utf8();
                }
            }
        }
        declarations
    }

    fn parse_declaration(&mut self) -> Declaration {
        let name = self.parse_identifier().to_ascii_lowercase();
        self.consume_whitespace();
        self.consume_if(':');
        self.consume_whitespace();
        let value = self.parse_value();
        self.consume_whitespace();
        self.consume_if(';');
        Declaration { name, value }
    }

    fn parse_value(&mut self) -> Value {
        match self.next_char() {
            Some('0'..='9') => self.parse_length(),
            Some('#') => self.parse_color(),
            _ => {
                let ident = self.parse_identifier();
                if (ident.eq_ignore_ascii_case("rgb") || ident.eq_ignore_ascii_case("rgba"))
                    && self.next_char() == Some('(')
                {
                    if let Some(color) = self.parse_rgb_fn() {
                        return Value::Color(color);
                    }
                }
                if let Some(color) = named_color(&ident) {
                    Value::Color(color)
                } else {
                    Value::Keyword(ident)
                }
            }
        }
    }

    fn parse_rgb_fn(&mut self) -> Option<Color> {
        self.consume_if('(');
        let mut nums = Vec::new();
        while !self.eof() && self.next_char() != Some(')') {
            self.consume_whitespace();
            let num_str = self.consume_while(|c| c.is_ascii_digit() || c == '.');
            if let Ok(v) = num_str.parse::<f32>() {
                nums.push(v);
            }
            self.consume_whitespace();
            if self.next_char() == Some(',') || self.next_char() == Some('/') {
                self.pos += 1;
            } else if num_str.is_empty() {
                break;
            }
        }
        self.consume_if(')');
        if nums.len() >= 3 {
            let r = nums[0].round().clamp(0.0, 255.0) as u8;
            let g = nums[1].round().clamp(0.0, 255.0) as u8;
            let b = nums[2].round().clamp(0.0, 255.0) as u8;
            let a = if nums.len() >= 4 {
                (nums[3].clamp(0.0, 1.0) * 255.0).round() as u8
            } else {
                255
            };
            Some(Color { r, g, b, a })
        } else {
            None
        }
    }

    fn parse_length(&mut self) -> Value {
        let num_str = self.consume_while(|c| c.is_ascii_digit() || c == '.');
        let num = num_str.parse::<f32>().unwrap_or(0.0);
        let unit = if self.consume_if('%') {
            Unit::Percent
        } else {
            let unit_str = self.parse_identifier().to_ascii_lowercase();
            match unit_str.as_str() {
                "em" => Unit::Em,
                "rem" => Unit::Rem,
                _ => Unit::Px,
            }
        };
        Value::Length(num, unit)
    }

    fn parse_color(&mut self) -> Value {
        self.consume_if('#');
        let hex = self.consume_while(|c| c.is_ascii_hexdigit());
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).unwrap_or(0);
            let g = u8::from_str_radix(&hex[2..4], 16).unwrap_or(0);
            let b = u8::from_str_radix(&hex[4..6], 16).unwrap_or(0);
            Value::Color(Color { r, g, b, a: 255 })
        } else if hex.len() == 3 {
            let dup = |b: u8| (b << 4) | b;
            let r = u8::from_str_radix(&hex[0..1], 16).map(dup).unwrap_or(0);
            let g = u8::from_str_radix(&hex[1..2], 16).map(dup).unwrap_or(0);
            let b = u8::from_str_radix(&hex[2..3], 16).map(dup).unwrap_or(0);
            Value::Color(Color { r, g, b, a: 255 })
        } else {
            Value::Keyword(format!("#{hex}"))
        }
    }

    fn parse_identifier(&mut self) -> String {
        self.consume_while(is_ident_char)
    }

    fn next_char(&self) -> Option<char> {
        self.input[self.pos..].chars().next()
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

    fn consume_whitespace(&mut self) {
        let _ = self.consume_while(char::is_whitespace);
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

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

pub fn parse_inline_declarations(source: &str) -> Vec<Declaration> {
    let wrapped = format!("* {{ {source} }}");
    parse(&wrapped)
        .rules
        .into_iter()
        .flat_map(|r| r.declarations)
        .collect()
}

fn named_color(name: &str) -> Option<Color> {
    let (r, g, b, a) = match name.to_ascii_lowercase().as_str() {
        "black" => (0, 0, 0, 255),
        "white" => (255, 255, 255, 255),
        "red" => (255, 0, 0, 255),
        "green" => (0, 128, 0, 255),
        "blue" => (0, 0, 255, 255),
        "gray" | "grey" => (128, 128, 128, 255),
        "yellow" => (255, 255, 0, 255),
        "orange" => (255, 165, 0, 255),
        "purple" => (128, 0, 128, 255),
        "transparent" => (0, 0, 0, 0),
        _ => return None,
    };
    Some(Color { r, g, b, a })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rule_with_length_color_and_keyword() {
        let css = "h1.title#main { font-size: 24px; color: #ff00aa; display: block; }";
        let sheet = parse(css);
        assert_eq!(sheet.rules.len(), 1);
        let rule = &sheet.rules[0];
        assert_eq!(rule.selectors[0].specificity(), (1, 1, 1));
        assert_eq!(rule.declarations.len(), 3);
        assert_eq!(rule.declarations[0].value, Value::Length(24.0, Unit::Px));
        assert_eq!(
            rule.declarations[1].value,
            Value::Color(Color {
                r: 255,
                g: 0,
                b: 170,
                a: 255
            })
        );
        assert_eq!(
            rule.declarations[2].value,
            Value::Keyword("block".to_string())
        );
    }

    #[test]
    fn parses_short_hex_and_named_colors() {
        let decls = parse_inline_declarations("color: #f0a; background: white;");
        assert_eq!(
            decls[0].value,
            Value::Color(Color {
                r: 255,
                g: 0,
                b: 170,
                a: 255
            })
        );
        assert_eq!(
            decls[1].value,
            Value::Color(Color {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            })
        );
    }

    #[test]
    fn parses_rgb_and_relative_units() {
        let decls = parse_inline_declarations("color: rgba(10, 20, 30, 0.5); margin: 2em; width: 50%;");
        assert_eq!(
            decls[0].value,
            Value::Color(Color {
                r: 10,
                g: 20,
                b: 30,
                a: 128
            })
        );
        assert_eq!(decls[1].value, Value::Length(2.0, Unit::Em));
        assert_eq!(decls[2].value, Value::Length(50.0, Unit::Percent));
    }
}
