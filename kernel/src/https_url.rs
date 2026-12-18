//! Strict HTTPS URL parsing shared by the kernel fetch API and host tests.

use alloc::format;
use alloc::string::{String, ToString};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url {
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Parse an HTTPS URL without allowing credentials, fragments or HTTP header
/// injection. The path includes the query string and is sent unchanged.
pub fn parse_url(input: &str) -> Result<Url, &'static str> {
    let rest = input.strip_prefix("https://").ok_or("expected an https:// URL")?;
    if rest.is_empty() || rest.bytes().any(|b| !b.is_ascii_graphic()) || rest.contains('#') {
        return Err("invalid HTTPS URL");
    }
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..split];
    let path = match rest.as_bytes().get(split) {
        Some(b'/') => rest[split..].to_string(),
        Some(b'?') => format!("/{}", &rest[split..]),
        _ => String::from("/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, digits)) if !host.contains(':') => {
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return Err("invalid HTTPS port");
            }
            let port = digits.parse::<u16>().map_err(|_| "invalid HTTPS port")?;
            if port == 0 { return Err("invalid HTTPS port"); }
            (host, port)
        }
        _ => (authority, 443),
    };
    if host.is_empty() || host.len() > 253 || host.contains('@') || host.contains(':')
        || !host.split('.').all(|label| !label.is_empty() && label.len() <= 63
            && !label.starts_with('-') && !label.ends_with('-')
            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    {
        return Err("invalid HTTPS host");
    }
    Ok(Url { host: host.to_ascii_lowercase(), port, path })
}
