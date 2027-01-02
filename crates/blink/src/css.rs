mod media;
pub use media::Viewport;

#[derive(Debug, Clone, PartialEq)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    pub viewport: Viewport,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Simple(SimpleSelector),
    Complex {
        left: Box<Selector>,
        combinator: Combinator,
        right: SimpleSelector,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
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
    pub important: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Keyword(String),
    Length(f32, Unit),
    Color(Color),
    GridTracks(Vec<GridTrack>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridTrack {
    Fixed(f32, Unit),
    Fraction(f32),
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
        match self {
            Self::Simple(selector) => selector.specificity(),
            Self::Complex { left, right, .. } => {
                let (a, b, c) = left.specificity();
                let (x, y, z) = right.specificity();
                (a + x, b + y, c + z)
            }
        }
    }
}

impl SimpleSelector {
    fn specificity(&self) -> Specificity {
        (
            usize::from(self.id.is_some()),
            self.class.len(),
            usize::from(self.tag_name.is_some()),
        )
    }
}

pub fn parse(source: &str) -> Stylesheet {
    parse_for_viewport(source, Viewport::default())
}

pub fn parse_for_viewport(source: &str, viewport: Viewport) -> Stylesheet {
    let mut parser = Parser {
        viewport,
        pos: 0,
        input: source,
    };
    Stylesheet {
        viewport,
        rules: parser.parse_rules(0),
    }
}

struct Parser<'a> {
    viewport: Viewport,
    pos: usize,
    input: &'a str,
}

impl<'a> Parser<'a> {
    fn parse_rules(&mut self, nesting: usize) -> Vec<Rule> {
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
            if nesting > 0 && self.consume_if('}') {
                break;
            }
            if self.consume_if('@') {
                let name = self.parse_identifier();
                if nesting < 32 && name.eq_ignore_ascii_case("media") {
                    let query = self.consume_while(|c| !matches!(c, '{' | ';' | '}'));
                    if self.viewport.matches(&query) && self.consume_if('{') {
                        rules.extend(self.parse_rules(nesting + 1));
                        continue;
                    }
                }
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
        let prelude = self.consume_while(|ch| !matches!(ch, '{' | '}'));
        let Some(mut selectors) = prelude
            .split(',')
            .map(|input| {
                Parser {
                    viewport: self.viewport,
                    pos: 0,
                    input: input.trim(),
                }
                .parse_selector()
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Vec::new();
        };
        selectors.sort_by_key(|selector| std::cmp::Reverse(selector.specificity()));
        selectors
    }

    fn parse_selector(&mut self) -> Option<Selector> {
        let mut selector = Selector::Simple(self.parse_simple_selector()?);
        while !self.eof() {
            let before = self.pos;
            self.consume_whitespace();
            let combinator = if self.consume_if('>') {
                self.consume_whitespace();
                Combinator::Child
            } else if self.pos > before {
                Combinator::Descendant
            } else {
                return None;
            };
            selector = Selector::Complex {
                left: Box::new(selector),
                combinator,
                right: self.parse_simple_selector()?,
            };
        }
        Some(selector)
    }

    fn parse_simple_selector(&mut self) -> Option<SimpleSelector> {
        let start = self.pos;
        let mut selector = SimpleSelector::default();
        if !self.consume_if('*') && self.next_char().is_some_and(is_ident_char) {
            selector.tag_name = Some(self.parse_identifier().to_ascii_lowercase());
        }
        while let Some(prefix @ ('#' | '.')) = self.next_char() {
            self.pos += 1;
            let ident = self.parse_identifier();
            if ident.is_empty() {
                return None;
            }
            if prefix == '#' {
                if selector.id.replace(ident).is_some() {
                    return None;
                }
            } else {
                selector.class.push(ident);
            }
        }
        (self.pos > start).then_some(selector)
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
            if self.input[self.pos..].starts_with("/*") {
                self.pos = self.input[self.pos + 2..]
                    .find("*/")
                    .map_or(self.input.len(), |n| self.pos + n + 4);
                continue;
            }
            let name = self.parse_identifier().to_ascii_lowercase();
            self.consume_whitespace();
            let valid = self.consume_if(':') && !name.is_empty();
            let start = self.pos;
            self.consume_while(|c| !matches!(c, ';' | '}'));
            let mut source = self.input[start..self.pos].trim();
            self.consume_if(';');
            if !valid || source.is_empty() {
                continue;
            }
            let important = source.rsplit_once('!').is_some_and(|(value, priority)| {
                if priority.trim().eq_ignore_ascii_case("important") {
                    source = value.trim();
                    true
                } else {
                    false
                }
            });
            let parse = |input| {
                Parser {
                    input,
                    pos: 0,
                    viewport: self.viewport,
                }
                .parse_value()
            };
            if matches!(name.as_str(), "margin" | "padding" | "border-width" | "gap") {
                let parts: Vec<_> = source.split_ascii_whitespace().take(5).map(parse).collect();
                if parts.len() > 1 {
                    let names = if name == "gap" {
                        if parts.len() > 2 {
                            continue;
                        }
                        vec!["row-gap".to_string(), "column-gap".to_string()]
                    } else {
                        ["top", "right", "bottom", "left"]
                            .iter()
                            .map(|side| {
                                if name == "border-width" {
                                    format!("border-{side}-width")
                                } else {
                                    format!("{name}-{side}")
                                }
                            })
                            .collect()
                    };
                    let indices = match parts.len() {
                        2 => [0, 1, 0, 1],
                        3 => [0, 1, 2, 1],
                        4 => [0, 1, 2, 3],
                        _ => continue,
                    };
                    for (name, i) in names.into_iter().zip(indices) {
                        declarations.push(Declaration {
                            name,
                            value: parts[i].clone(),
                            important,
                        });
                    }
                    continue;
                }
            }
            let value = if name == "grid-template-columns" {
                parse_grid_tracks(source)
                    .map_or_else(|| Value::Keyword(source.into()), Value::GridTracks)
            } else {
                parse(source)
            };
            declarations.push(Declaration {
                name,
                value,
                important,
            });
        }
        declarations
    }

    fn parse_value(&mut self) -> Value {
        match self.next_char() {
            Some('0'..='9' | '.') => self.parse_length(),
            Some('+' | '-')
                if self.input[self.pos + 1..]
                    .starts_with(|c: char| c.is_ascii_digit() || c == '.') =>
            {
                self.parse_length()
            }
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
        let start = self.pos;
        if !self.consume_if('-') {
            self.consume_if('+');
        }
        self.consume_while(|c| c.is_ascii_digit() || c == '.');
        let num = self.input[start..self.pos]
            .parse::<f32>()
            .ok()
            .filter(|number| number.is_finite())
            .unwrap_or(0.0);
        let unit = if self.consume_if('%') {
            Unit::Percent
        } else {
            let unit_str = self.parse_identifier().to_ascii_lowercase();
            match unit_str.as_str() {
                "vw" => return Value::Length(num * self.viewport.width / 100.0, Unit::Px),
                "vh" => return Value::Length(num * self.viewport.height / 100.0, Unit::Px),
                "vmin" => {
                    return Value::Length(
                        num * self.viewport.width.min(self.viewport.height) / 100.0,
                        Unit::Px,
                    )
                }
                "vmax" => {
                    return Value::Length(
                        num * self.viewport.width.max(self.viewport.height) / 100.0,
                        Unit::Px,
                    )
                }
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

fn parse_grid_tracks(source: &str) -> Option<Vec<GridTrack>> {
    const MAX_TRACKS: usize = 128;

    fn track(token: &str) -> Option<GridTrack> {
        if token == "auto" {
            return Some(GridTrack::Fraction(1.0));
        }
        let (number, unit) = token.split_at(
            token
                .find(|c: char| !c.is_ascii_digit() && c != '.')
                .unwrap_or(token.len()),
        );
        let number: f32 = number.parse().ok()?;
        if !number.is_finite() || number < 0.0 {
            return None;
        }
        Some(match unit {
            "fr" => GridTrack::Fraction(number),
            "px" => GridTrack::Fixed(number, Unit::Px),
            "em" => GridTrack::Fixed(number, Unit::Em),
            "rem" => GridTrack::Fixed(number, Unit::Rem),
            "%" => GridTrack::Fixed(number, Unit::Percent),
            "" if number == 0.0 => GridTrack::Fixed(0.0, Unit::Px),
            _ => return None,
        })
    }

    let mut tracks = Vec::new();
    let mut rest = source.trim();
    while !rest.is_empty() {
        if let Some(repeat) = rest.strip_prefix("repeat(") {
            let (args, tail) = repeat.split_once(')')?;
            let (count, columns) = args.split_once(',')?;
            let count: usize = count.trim().parse().ok()?;
            let group: Vec<_> = columns
                .split_whitespace()
                .map(track)
                .collect::<Option<_>>()?;
            if count == 0
                || group.is_empty()
                || group.len().checked_mul(count)? > MAX_TRACKS - tracks.len()
            {
                return None;
            }
            for _ in 0..count {
                tracks.extend_from_slice(&group);
            }
            rest = tail.trim_start();
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            if tracks.len() == MAX_TRACKS {
                return None;
            }
            tracks.push(track(&rest[..end])?);
            rest = rest[end..].trim_start();
        }
    }
    (!tracks.is_empty()).then_some(tracks)
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

pub fn parse_inline_declarations(source: &str) -> Vec<Declaration> {
    inline_for_viewport(source, Viewport::default())
}

pub fn inline_for_viewport(source: &str, viewport: Viewport) -> Vec<Declaration> {
    let wrapped = format!("* {{ {source} }}");
    parse_for_viewport(&wrapped, viewport)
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
        let decls =
            parse_inline_declarations("color: rgba(10, 20, 30, 0.5); margin: 2em; width: 50%;");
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
    #[test]
    fn nested_media_queries_preserve_source_order_and_viewport_units() {
        let size = super::Viewport {
            width: 640.0,
            height: 480.0,
        };
        let sheet = super::parse_for_viewport(
            r#"
            @media print { p { width: 1px } }
            @media screen and (min-width: 40em) and (orientation: landscape) {
                @media (max-height: 480px) { p { width: 50vw } }
                @media (max-width: 639px) { p { width: 1px } }
            }
            @media print, (min-height: 30rem) { p { height: 25vh } }
            p { padding: 2vmin }
        "#,
            size,
        );
        assert_eq!(sheet.rules.len(), 3);
        for (rule, px) in sheet.rules.iter().zip([320.0, 120.0, 9.6]) {
            assert_eq!(
                rule.declarations[0].value,
                super::Value::Length(px, super::Unit::Px)
            );
        }
    }
}
