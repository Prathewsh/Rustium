use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gurl {
    spec: String,
    scheme: String,
    host: String,
    port: Option<u16>,
    path: String,
    query: Option<String>,
    fragment: Option<String>,
    is_valid: bool,
}

impl Gurl {
    pub fn parse(input: &str) -> Self {
        let trimmed = input.trim();
        let Some((scheme_raw, rest)) = trimmed.split_once(':') else {
            return Self::invalid(trimmed);
        };
        let scheme = scheme_raw.to_ascii_lowercase();
        if scheme.is_empty()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
        {
            return Self::invalid(trimmed);
        }

        let (rest_no_frag, fragment) = match rest.split_once('#') {
            Some((before, frag)) => (before, Some(frag.to_string())),
            None => (rest, None),
        };
        let (rest_no_query, query) = match rest_no_frag.split_once('?') {
            Some((before, q)) => (before, Some(q.to_string())),
            None => (rest_no_frag, None),
        };

        let (host, port, path) = if let Some(after_slashes) = rest_no_query.strip_prefix("//") {
            let (authority, path_raw) = match after_slashes.find('/') {
                Some(idx) => (&after_slashes[..idx], &after_slashes[idx..]),
                None => (after_slashes, "/"),
            };
            let (host_raw, port) = if let Some((h, p_str)) = authority.rsplit_once(':') {
                if let Ok(p) = p_str.parse::<u16>() {
                    (h, Some(p))
                } else {
                    (authority, None)
                }
            } else {
                (authority, None)
            };
            (host_raw.to_ascii_lowercase(), port, path_raw.to_string())
        } else {
            (String::new(), None, rest_no_query.to_string())
        };

        Self {
            spec: trimmed.to_string(),
            scheme,
            host,
            port,
            path,
            query,
            fragment,
            is_valid: true,
        }
    }

    pub fn resolve(&self, relative: &str) -> Self {
        if relative.contains("://") {
            return Self::parse(relative);
        }
        if !self.is_valid {
            return Self::invalid(relative);
        }
        let port_part = self.port.map(|p| format!(":{p}")).unwrap_or_default();
        let origin = format!("{}://{}{}", self.scheme, self.host, port_part);
        if relative.starts_with('/') {
            return Self::parse(&format!("{origin}{relative}"));
        }
        let base_dir = match self.path.rfind('/') {
            Some(idx) => &self.path[..=idx],
            None => "/",
        };
        Self::parse(&format!("{origin}{base_dir}{relative}"))
    }

    fn invalid(spec: &str) -> Self {
        Self {
            spec: spec.to_string(),
            scheme: String::new(),
            host: String::new(),
            port: None,
            path: String::new(),
            query: None,
            fragment: None,
            is_valid: false,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.is_valid
    }
    pub fn spec(&self) -> &str {
        &self.spec
    }
    pub fn scheme(&self) -> &str {
        &self.scheme
    }
    pub fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> Option<u16> {
        self.port
    }
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }
    pub fn fragment(&self) -> Option<&str> {
        self.fragment.as_deref()
    }
}

impl fmt::Display for Gurl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.spec)
    }
}

#[cfg(test)]
mod tests {
    use super::Gurl;

    #[test]
    fn parses_http_url() {
        let u = Gurl::parse("HTTPS://Example.COM:8443/a/b?x=1#top");
        assert!(u.is_valid());
        assert_eq!(u.scheme(), "https");
        assert_eq!(u.host(), "example.com");
        assert_eq!(u.port(), Some(8443));
        assert_eq!(u.path(), "/a/b");
        assert_eq!(u.query(), Some("x=1"));
        assert_eq!(u.fragment(), Some("top"));
    }

    #[test]
    fn resolves_relative_urls() {
        let base = Gurl::parse("https://example.com/dir/page.html");
        assert_eq!(
            base.resolve("next.html").spec(),
            "https://example.com/dir/next.html"
        );
        assert_eq!(
            base.resolve("/root.html").spec(),
            "https://example.com/root.html"
        );
    }

    #[test]
    fn rejects_invalid_url() {
        assert!(!Gurl::parse("not a url").is_valid());
    }
}
