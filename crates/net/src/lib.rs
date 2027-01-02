use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::OnceLock;
use std::time::Duration;

use rustium_url::Gurl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    InvalidUrl(String),
    UnsupportedScheme(String),
    Io(String),
    InvalidResponse(String),
}

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: Gurl,
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status_code: u16,
    pub reason: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpRequest {
    pub fn get(url: Gurl) -> Self {
        let mut headers = BTreeMap::new();
        headers.insert("User-Agent".to_string(), "Rustium/0.1".to_string());
        headers.insert("Connection".to_string(), "close".to_string());
        Self {
            method: "GET".to_string(),
            url,
            headers,
        }
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, NetError> {
        if !self.url.is_valid() {
            return Err(NetError::InvalidUrl(self.url.spec().to_string()));
        }
        let target = match self.url.query() {
            Some(q) => format!("{}?{q}", self.url.path()),
            None => self.url.path().to_string(),
        };
        let mut raw = format!("{} {} HTTP/1.1\r\n", self.method, target);
        let host = self.url.host();
        let authority = match self.url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        raw.push_str(&format!("Host: {authority}\r\n"));
        for (k, v) in &self.headers {
            raw.push_str(&format!("{k}: {v}\r\n"));
        }
        raw.push_str("\r\n");
        Ok(raw.into_bytes())
    }
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

pub fn parse_response(raw: &[u8]) -> Result<HttpResponse, NetError> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| NetError::InvalidResponse("missing header terminator".to_string()))?;

    let head = std::str::from_utf8(&raw[..sep])
        .map_err(|_| NetError::InvalidResponse("non-utf8 headers".to_string()))?;
    let body = raw[sep + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| NetError::InvalidResponse("empty status line".to_string()))?;
    let mut parts = status_line.splitn(3, ' ');
    let _version = parts
        .next()
        .ok_or_else(|| NetError::InvalidResponse("missing HTTP version".to_string()))?;
    let status_code = parts
        .next()
        .ok_or_else(|| NetError::InvalidResponse("missing status code".to_string()))?
        .parse::<u16>()
        .map_err(|_| NetError::InvalidResponse("invalid status code".to_string()))?;
    let reason = parts.next().unwrap_or("").to_string();

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body = if headers
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false)
    {
        decode_chunked(&body)?
    } else {
        body
    };

    Ok(HttpResponse {
        status_code,
        reason,
        headers,
        body,
    })
}

pub fn decode_chunked(data: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        let rest = &data[pos..];
        let line_end = rest
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| NetError::InvalidResponse("malformed chunk size".to_string()))?;
        let size_str = std::str::from_utf8(&rest[..line_end])
            .map_err(|_| NetError::InvalidResponse("non-utf8 chunk size".to_string()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| NetError::InvalidResponse("invalid hex chunk size".to_string()))?;
        pos += line_end + 2;
        if size == 0 {
            break;
        }
        if pos + size > data.len() {
            return Err(NetError::InvalidResponse(
                "truncated chunk body".to_string(),
            ));
        }
        out.extend_from_slice(&data[pos..pos + size]);
        pos += size + 2;
    }
    Ok(out)
}

#[derive(Debug, Default, Clone)]
pub struct CookieJar {
    cookies: BTreeMap<String, BTreeMap<String, String>>,
}

impl CookieJar {
    pub fn store_from_response(&mut self, host: &str, response: &HttpResponse) {
        if let Some(raw) = response.header("set-cookie") {
            if let Some((pair, _)) = raw.split_once(';').or(Some((raw, ""))) {
                if let Some((name, value)) = pair.split_once('=') {
                    self.cookies
                        .entry(host.to_ascii_lowercase())
                        .or_default()
                        .insert(name.trim().to_string(), value.trim().to_string());
                }
            }
        }
    }

    pub fn header_for(&self, host: &str) -> Option<String> {
        let map = self.cookies.get(&host.to_ascii_lowercase())?;
        if map.is_empty() {
            return None;
        }
        let joined: Vec<String> = map.iter().map(|(k, v)| format!("{k}={v}")).collect();
        Some(joined.join("; "))
    }
}

pub fn fetch_http_with_redirects(
    mut url: Gurl,
    max_redirects: usize,
    jar: &mut CookieJar,
) -> Result<HttpResponse, NetError> {
    for _ in 0..=max_redirects {
        let mut req = HttpRequest::get(url.clone());
        if let Some(cookie) = jar.header_for(url.host()) {
            req.headers.insert("Cookie".to_string(), cookie);
        }
        let res = fetch_http(&req)?;
        jar.store_from_response(url.host(), &res);
        if matches!(res.status_code, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = res.header("location") {
                url = url.resolve(loc);
                continue;
            }
        }
        return Ok(res);
    }
    Err(NetError::InvalidResponse("too many redirects".to_string()))
}

pub fn fetch_https(url: &str) -> Result<HttpResponse, NetError> {
    fetch_web(url)
}

pub fn fetch_web(url: &str) -> Result<HttpResponse, NetError> {
    fetch_web_with_url(url).map(|(_, response)| response)
}

pub fn fetch_web_with_url(url: &str) -> Result<(String, HttpResponse), NetError> {
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, NetError>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .cookie_store(true)
                .timeout(Duration::from_secs(15))
                .redirect(reqwest::redirect::Policy::limited(10))
                .user_agent("Rustium/0.1")
                .build()
                .map_err(|error| NetError::Io(error.to_string()))
        })
        .as_ref()
        .map_err(Clone::clone)?;

    let resp = client
        .get(url)
        .send()
        .map_err(|e| NetError::Io(e.to_string()))?;
    let final_url = resp.url().to_string();
    let status = resp.status();
    let mut headers = BTreeMap::new();
    for (k, v) in resp.headers() {
        if let Ok(val) = v.to_str() {
            headers.insert(k.as_str().to_ascii_lowercase(), val.to_string());
        }
    }
    let body = resp
        .bytes()
        .map_err(|e| NetError::Io(e.to_string()))?
        .to_vec();

    let response = HttpResponse {
        status_code: status.as_u16(),
        reason: status.canonical_reason().unwrap_or("").to_string(),
        headers,
        body,
    };
    Ok((final_url, response))
}

pub fn fetch_http(request: &HttpRequest) -> Result<HttpResponse, NetError> {
    if !request.url.is_valid() {
        return Err(NetError::InvalidUrl(request.url.spec().to_string()));
    }
    if request.url.scheme() != "http" {
        return Err(NetError::UnsupportedScheme(
            request.url.scheme().to_string(),
        ));
    }
    let port = request.url.port().unwrap_or(80);
    let addr = format!("{}:{port}", request.url.host());
    let mut stream = TcpStream::connect(&addr).map_err(|e| NetError::Io(e.to_string()))?;
    let bytes = request.to_bytes()?;
    stream
        .write_all(&bytes)
        .map_err(|e| NetError::Io(e.to_string()))?;
    let mut buf = Vec::new();
    stream
        .read_to_end(&mut buf)
        .map_err(|e| NetError::Io(e.to_string()))?;
    parse_response(&buf)
}

// Page-controlled requests must never follow a redirect outside the origin.
pub fn fetch_same_origin(
    document: &str,
    base: &str,
    reference: &str,
) -> Result<HttpResponse, String> {
    let parse = |s: &str| reqwest::Url::parse(s).map_err(|e| e.to_string());
    let origin = parse(document)?;
    let target = parse(base)?.join(reference).map_err(|e| e.to_string())?;
    if !matches!(origin.scheme(), "http" | "https")
        || origin.origin() != target.origin()
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return Err("cross-origin request denied".into());
    }
    static CLIENT: OnceLock<Result<reqwest::blocking::Client, String>> = OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(Clone::clone)?;
    let response = client.get(target).send().map_err(|e| e.to_string())?;
    let status = response.status();
    if status.is_redirection() {
        return Err("redirect unsupported".into());
    }
    let mut body = Vec::new();
    const LIMIT: u64 = 2 * 1024 * 1024;
    std::io::Read::take(response, LIMIT + 1)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() as u64 > LIMIT {
        return Err("response too large".into());
    }
    Ok(HttpResponse {
        status_code: status.as_u16(),
        reason: status.canonical_reason().unwrap_or("").into(),
        headers: Default::default(),
        body,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn page_requests_reject_origin_changes_before_network_access() {
        let document = "https://example.test/page";
        for url in [
            "http://example.test/",
            "//other.test/",
            "https://example.test:8443/",
            "file:///test",
        ] {
            assert_eq!(
                super::fetch_same_origin(document, document, url).unwrap_err(),
                "cross-origin request denied"
            );
        }
    }

    use super::*;

    #[test]
    fn builds_http_get_request() {
        let req = HttpRequest::get(Gurl::parse("http://example.com/hello?a=1"));
        let raw = String::from_utf8(req.to_bytes().unwrap()).unwrap();
        assert!(raw.starts_with("GET /hello?a=1 HTTP/1.1\r\n"));
        assert!(raw.contains("Host: example.com\r\n"));
    }

    #[test]
    fn serializes_canonical_request_target_and_authority() {
        let req = HttpRequest::get(Gurl::parse("http://[::1]:8080/a b?x=1#top"));
        let raw = String::from_utf8(req.to_bytes().unwrap()).unwrap();
        assert!(raw.starts_with("GET /a%20b?x=1 HTTP/1.1\r\nHost: [::1]:8080\r\n"));
    }

    #[test]
    fn parses_http_response() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n\r\n<h1>Hi</h1>";
        let res = parse_response(raw).unwrap();
        assert_eq!(res.status_code, 200);
        assert_eq!(res.reason, "OK");
        assert_eq!(res.header("Content-Type"), Some("text/html"));
        assert_eq!(res.body_text(), "<h1>Hi</h1>");
    }

    #[test]
    fn decodes_chunked_response() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nHello\r\n6\r\n World\r\n0\r\n\r\n";
        let res = parse_response(raw).unwrap();
        assert_eq!(res.body_text(), "Hello World");
    }

    #[test]
    fn stores_and_formats_cookies() {
        let mut jar = CookieJar::default();
        let raw = b"HTTP/1.1 200 OK\r\nSet-Cookie: sid=abc123; Path=/\r\n\r\nok";
        let res = parse_response(raw).unwrap();
        jar.store_from_response("example.com", &res);
        assert_eq!(jar.header_for("example.com").as_deref(), Some("sid=abc123"));
    }
}
