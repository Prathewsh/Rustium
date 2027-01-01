use std::collections::BTreeMap;

#[derive(Debug, Clone, Default)]
pub struct CommandLine {
    program: String,
    switches: BTreeMap<String, String>,
    args: Vec<String>,
}

impl CommandLine {
    pub fn from_env() -> Self {
        Self::parse(std::env::args())
    }

    pub fn parse<I, S>(iter: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut iter = iter.into_iter().map(Into::into);
        let program = iter.next().unwrap_or_default();
        let mut switches = BTreeMap::new();
        let mut args = Vec::new();
        let mut rest_are_args = false;

        for token in iter {
            if rest_are_args {
                args.push(token);
                continue;
            }
            if token == "--" {
                rest_are_args = true;
                continue;
            }
            if let Some(flag) = token.strip_prefix("--") {
                if let Some((k, v)) = flag.split_once('=') {
                    switches.insert(k.to_ascii_lowercase(), v.to_string());
                } else {
                    switches.insert(flag.to_ascii_lowercase(), String::new());
                }
            } else {
                args.push(token);
            }
        }

        Self {
            program,
            switches,
            args,
        }
    }

    pub fn program(&self) -> &str {
        &self.program
    }

    pub fn has_switch(&self, name: &str) -> bool {
        self.switches.contains_key(&name.to_ascii_lowercase())
    }

    pub fn switch_value(&self, name: &str) -> Option<&str> {
        self.switches
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }
}

#[cfg(test)]
mod tests {
    use super::CommandLine;

    #[test]
    fn parses_switches_and_args() {
        let cli = CommandLine::parse([
            "rustium",
            "--headless",
            "--user-data-dir=/tmp/profile",
            "https://example.com",
            "--",
            "--literal",
        ]);
        assert_eq!(cli.program(), "rustium");
        assert!(cli.has_switch("headless"));
        assert_eq!(cli.switch_value("USER-DATA-DIR"), Some("/tmp/profile"));
        assert_eq!(cli.args(), &["https://example.com", "--literal"]);
    }
}
