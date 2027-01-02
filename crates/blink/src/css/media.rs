/// Layout viewport in CSS pixels, excluding browser controls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 800.0,
            height: 600.0,
        }
    }
}

impl Viewport {
    pub fn matches(self, media: &str) -> bool {
        if media.trim().is_empty() {
            return true;
        }
        media.to_ascii_lowercase().split(',').any(|query| {
            let query = query.trim();
            let negative = query.starts_with("not ");
            let query = query
                .strip_prefix("not ")
                .or_else(|| query.strip_prefix("only "))
                .unwrap_or(query)
                .trim();
            let (kind, features) = query.split_at(query.find('(').unwrap_or(query.len()));
            let kind = kind.trim();
            let applies = if features.is_empty() {
                matches!(kind, "screen" | "all")
            } else {
                (kind.is_empty()
                    || kind
                        .strip_suffix("and")
                        .is_some_and(|s| matches!(s.trim(), "screen" | "all")))
                    && self.features(features)
            };
            negative != applies
        })
    }

    fn features(self, mut source: &str) -> bool {
        loop {
            let Some((feature, rest)) = source.strip_prefix('(').and_then(|s| s.split_once(')'))
            else {
                return false;
            };
            if !self.feature(feature.trim()) {
                return false;
            }
            if rest.trim().is_empty() {
                return true;
            }
            let Some(next) = rest.trim().strip_prefix("and") else {
                return false;
            };
            source = next.trim();
        }
    }

    fn feature(self, source: &str) -> bool {
        let Some((name, value)) = source.split_once(':') else {
            return false;
        };
        let name = name.trim();
        let value = value.trim();
        if name == "orientation" {
            return value
                == if self.width > self.height {
                    "landscape"
                } else {
                    "portrait"
                };
        }
        let actual = match name.trim_start_matches("min-").trim_start_matches("max-") {
            "width" => self.width,
            "height" => self.height,
            _ => return false,
        };
        let limit = if value == "0" {
            0.0
        } else {
            let Some(length) = ["px", "rem", "em"].iter().find_map(|unit| {
                let number = value.strip_suffix(unit)?.parse::<f32>().ok()?;
                Some(number * if *unit == "px" { 1.0 } else { 16.0 })
            }) else {
                return false;
            };
            length
        };
        if name.starts_with("min-") {
            actual >= limit
        } else if name.starts_with("max-") {
            actual <= limit
        } else {
            actual == limit
        }
    }
}
