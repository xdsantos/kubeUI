//! Security helpers: launch token, Host/Origin checks, constant-time compare.

use std::net::SocketAddr;

use http::HeaderMap;
use rand::RngCore;

/// A random token generated once per process launch.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn generate() -> Self {
        let mut bytes = [0u8; 32];
        rand::rng().fill_bytes(&mut bytes);
        // Hex keeps it easy to paste into a dev console.
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Self(hex)
    }

    /// Build from an explicit value, used by `KUBEUI_TOKEN`.
    pub fn from_value(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Constant-time comparison so a wrong token leaks nothing about its prefix.
    pub fn matches(&self, candidate: &str) -> bool {
        let a = self.0.as_bytes();
        let b = candidate.as_bytes();
        if a.len() != b.len() {
            return false;
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        diff == 0
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<redacted>)")
    }
}

/// Host header values we accept. Anything else means a DNS-rebinding attempt.
pub fn host_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(host) = headers.get(http::header::HOST).and_then(|v| v.to_str().ok()) else {
        // HTTP/1.0 without a Host is refused; we always require it.
        return false;
    };
    is_loopback_host(host, port)
}

/// `127.0.0.1:PORT`, `localhost:PORT`, or `[::1]:PORT`.
pub fn is_loopback_host(host: &str, port: u16) -> bool {
    let host = host.trim();
    let expected = port.to_string();

    // Bracketed IPv6.
    if let Some(rest) = host.strip_prefix('[') {
        if let Some((addr, tail)) = rest.split_once(']') {
            let port_matches = tail
                .strip_prefix(':')
                .map(|p| p == expected)
                .unwrap_or(false);
            return port_matches && is_loopback_v6(addr);
        }
        return false;
    }

    let (name, host_port) = match host.rsplit_once(':') {
        Some((n, p)) if !n.contains(':') => (n, Some(p)),
        _ => (host, None),
    };

    let port_matches = host_port.map(|p| p == expected).unwrap_or(false);
    if !port_matches {
        return false;
    }
    matches!(name.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "::1")
}

fn is_loopback_v6(addr: &str) -> bool {
    addr == "::1" || addr.eq_ignore_ascii_case("0:0:0:0:0:0:0:1")
}

/// When an `Origin` header is present it must be a loopback origin on our port.
/// Browsers send it on cross-origin requests; a foreign origin is a CSRF attempt.
pub fn origin_allowed(headers: &HeaderMap, port: u16) -> bool {
    let Some(origin) = headers.get(http::header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        // Same-origin fetches and non-browser clients omit it.
        return true;
    };
    origin_is_loopback(origin, port)
}

/// `http://127.0.0.1:PORT` style origins only.
pub fn origin_is_loopback(origin: &str, port: u16) -> bool {
    let origin = origin.trim();
    let rest = match origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    {
        Some(r) => r,
        None => return false,
    };
    // Origin never has a path; a slash means a malformed header.
    if rest.contains('/') {
        return false;
    }
    is_loopback_host(rest, port)
}

/// Extract the token from `Authorization: Bearer`, or `?token=`.
pub fn presented_token(headers: &HeaderMap, query_token: Option<&str>) -> Option<String> {
    if let Some(value) = headers.get(http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        if let Some(token) = value.strip_prefix("Bearer ").or_else(|| value.strip_prefix("bearer ")) {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    query_token.filter(|t| !t.is_empty()).map(str::to_string)
}

/// Is this peer address on the loopback interface?
pub fn peer_is_loopback(addr: &SocketAddr) -> bool {
    match addr.ip() {
        std::net::IpAddr::V4(v4) => v4.is_loopback(),
        std::net::IpAddr::V6(v6) => v6.is_loopback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (k, v) in pairs {
            map.insert(
                http::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                http::HeaderValue::from_str(v).unwrap(),
            );
        }
        map
    }

    #[test]
    fn tokens_compare() {
        let t = Token::from_value("abc123");
        assert!(t.matches("abc123"));
        assert!(!t.matches("abc124"));
        assert!(!t.matches("abc1234"));
        assert!(!t.matches(""));
    }

    #[test]
    fn generated_tokens_are_long_and_unique() {
        let a = Token::generate();
        let b = Token::generate();
        assert_eq!(a.as_str().len(), 64);
        assert_ne!(a.as_str(), b.as_str());
    }

    #[test]
    fn loopback_hosts() {
        assert!(is_loopback_host("127.0.0.1:5173", 5173));
        assert!(is_loopback_host("localhost:5173", 5173));
        assert!(is_loopback_host("[::1]:5173", 5173));
        assert!(!is_loopback_host("127.0.0.1:5174", 5173));
        assert!(!is_loopback_host("evil.example:5173", 5173));
        assert!(!is_loopback_host("127.0.0.1", 5173));
        // A host that merely contains 127.0.0.1 must not pass.
        assert!(!is_loopback_host("127.0.0.1.evil.com:5173", 5173));
    }

    #[test]
    fn origins() {
        assert!(origin_is_loopback("http://127.0.0.1:5173", 5173));
        assert!(origin_is_loopback("http://localhost:5173", 5173));
        assert!(!origin_is_loopback("http://evil.com", 5173));
        assert!(!origin_is_loopback("http://127.0.0.1:5173/path", 5173));
        assert!(!origin_is_loopback("null", 5173));
    }

    #[test]
    fn host_header_required() {
        let h = headers(&[("host", "127.0.0.1:8080")]);
        assert!(host_allowed(&h, 8080));
        let empty = HeaderMap::new();
        assert!(!host_allowed(&empty, 8080));
        let evil = headers(&[("host", "attacker.test:8080")]);
        assert!(!host_allowed(&evil, 8080));
    }

    #[test]
    fn origin_header_optional_but_checked() {
        let none = HeaderMap::new();
        assert!(origin_allowed(&none, 8080));
        let ok = headers(&[("origin", "http://127.0.0.1:8080")]);
        assert!(origin_allowed(&ok, 8080));
        let bad = headers(&[("origin", "https://evil.test")]);
        assert!(!origin_allowed(&bad, 8080));
    }

    #[test]
    fn bearer_and_query_tokens() {
        let h = headers(&[("authorization", "Bearer tok123")]);
        assert_eq!(presented_token(&h, None).as_deref(), Some("tok123"));
        let empty = HeaderMap::new();
        assert_eq!(presented_token(&empty, Some("q")).as_deref(), Some("q"));
        assert_eq!(presented_token(&empty, None), None);
        assert_eq!(presented_token(&empty, Some("")), None);
    }

    #[test]
    fn peers() {
        assert!(peer_is_loopback(&"127.0.0.1:5000".parse().unwrap()));
        assert!(peer_is_loopback(&"[::1]:5000".parse().unwrap()));
        assert!(!peer_is_loopback(&"10.0.0.5:5000".parse().unwrap()));
    }
}
