use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream;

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
        raw.push_str(&format!("Host: {}\r\n", self.url.host()));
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

    Ok(HttpResponse {
        status_code,
        reason,
        headers,
        body,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_http_get_request() {
        let req = HttpRequest::get(Gurl::parse("http://example.com/hello?a=1"));
        let raw = String::from_utf8(req.to_bytes().unwrap()).unwrap();
        assert!(raw.starts_with("GET /hello?a=1 HTTP/1.1\r\n"));
        assert!(raw.contains("Host: example.com\r\n"));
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
}
