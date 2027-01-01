use std::fmt;

use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gurl {
    parsed: Result<Url, String>,
}

impl Gurl {
    pub fn parse(input: &str) -> Self {
        let input = input.trim();
        Self {
            parsed: Url::parse(input).map_err(|_| input.to_owned()),
        }
    }

    pub fn resolve(&self, relative: &str) -> Self {
        let relative = relative.trim();
        Self {
            parsed: self
                .parsed
                .as_ref()
                .ok()
                .and_then(|base| base.join(relative).ok())
                .ok_or_else(|| relative.to_owned()),
        }
    }

    pub fn is_valid(&self) -> bool {
        self.parsed.is_ok()
    }

    pub fn spec(&self) -> &str {
        match &self.parsed {
            Ok(url) => url.as_str(),
            Err(input) => input,
        }
    }

    pub fn scheme(&self) -> &str {
        self.parsed.as_ref().map_or("", Url::scheme)
    }

    pub fn host(&self) -> &str {
        self.parsed
            .as_ref()
            .ok()
            .and_then(Url::host_str)
            .unwrap_or("")
    }

    pub fn port(&self) -> Option<u16> {
        self.parsed.as_ref().ok().and_then(Url::port)
    }

    pub fn path(&self) -> &str {
        self.parsed.as_ref().map_or("", Url::path)
    }

    pub fn query(&self) -> Option<&str> {
        self.parsed.as_ref().ok().and_then(Url::query)
    }

    pub fn fragment(&self) -> Option<&str> {
        self.parsed.as_ref().ok().and_then(Url::fragment)
    }
}

impl fmt::Display for Gurl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.spec())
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
    fn resolves_browser_url_references() {
        let base = Gurl::parse("https://example.test/dir/page?old=1#old");
        for (reference, expected) in [
            ("../next", "https://example.test/next"),
            ("?new=2", "https://example.test/dir/page?new=2"),
            ("#top", "https://example.test/dir/page?old=1#top"),
            ("", "https://example.test/dir/page?old=1"),
            ("//cdn.example.test/a b", "https://cdn.example.test/a%20b"),
            ("mailto:hello@example.test", "mailto:hello@example.test"),
            (
                "?url=http://other.test",
                "https://example.test/dir/page?url=http://other.test",
            ),
        ] {
            let resolved = base.resolve(reference);
            assert!(resolved.is_valid(), "{reference}");
            assert_eq!(resolved.spec(), expected);
        }
        assert!(!base.resolve("//").is_valid());
        assert!(!Gurl::parse("invalid").resolve("next").is_valid());
    }

    #[test]
    fn canonicalizes_web_urls() {
        let url = Gurl::parse("HTTPS://BÜCHER.example:443/a/../b c");
        assert_eq!(url.spec(), "https://xn--bcher-kva.example/b%20c");
        assert_eq!(url.port(), None);

        let ipv6 = Gurl::parse("http://[::1]:8080");
        assert_eq!(ipv6.host(), "[::1]");
        assert_eq!(ipv6.port(), Some(8080));
        assert_eq!(ipv6.path(), "/");
    }

    #[test]
    fn rejects_invalid_url() {
        for input in [
            "not a url",
            "1http://example.test",
            "http://",
            "https://example.test:70000",
        ] {
            assert!(!Gurl::parse(input).is_valid(), "{input}");
        }
    }
}
