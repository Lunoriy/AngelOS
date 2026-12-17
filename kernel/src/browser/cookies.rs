//! In-memory cookies: `Set-Cookie` parsing and `Cookie` header matching.
//!
//! Cookies are keyed by host, path and name. Expiry uses `Max-Age` first and
//! `Expires` as a fallback against the trusted clock passed in by the caller.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MAX_COOKIES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    pub expires: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CookieJar {
    pub cookies: Vec<Cookie>,
}

fn month_number(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse an HTTP date such as `Wed, 21 Oct 2015 07:28:00 GMT` to Unix seconds.
pub fn parse_http_date(value: &str) -> Option<u64> {
    let tokens: Vec<&str> = value.split_whitespace().collect();
    let mut day: Option<i64> = None;
    let mut month: Option<i64> = None;
    let mut year: Option<i64> = None;
    let mut time: Option<(i64, i64, i64)> = None;
    for token in tokens {
        if day.is_none() && token.len() <= 2 && token.bytes().all(|b| b.is_ascii_digit()) {
            day = token.parse().ok();
        } else if month.is_none() && token.len() >= 3 {
            if let Some(found) = month_number(&token[..3]) {
                month = Some(found as i64);
            }
        } else if token.len() == 4 && token.bytes().all(|b| b.is_ascii_digit()) {
            year = token.parse().ok();
        } else if token.contains(':') {
            let parts: Vec<&str> = token.split(':').collect();
            if parts.len() == 3 {
                let h = parts[0].parse::<i64>().ok()?;
                let m = parts[1].parse::<i64>().ok()?;
                let s = parts[2].parse::<i64>().ok()?;
                if (0..24).contains(&h) && (0..60).contains(&m) && (0..=60).contains(&s) {
                    time = Some((h, m, s));
                }
            }
        }
    }
    let (day, month, year, (hour, minute, second)) = (day?, month?, year?, time?);
    if !(1..=31).contains(&day) || year < 1970 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    Some(days as u64 * 86400 + hour as u64 * 3600 + minute as u64 * 60 + second as u64)
}

fn default_path(request_path: &str) -> String {
    let path = request_path.split(['?', '#']).next().unwrap_or("/");
    if !path.starts_with('/') {
        return String::from("/");
    }
    match path.rfind('/') {
        Some(0) | None => String::from("/"),
        Some(index) => path[..index].to_string(),
    }
}

fn domain_matches(host: &str, domain: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let domain = domain.trim_start_matches('.').to_ascii_lowercase();
    if domain.is_empty() {
        return false;
    }
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(&domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    let request_path = request_path.split(['?', '#']).next().unwrap_or("/");
    if request_path == cookie_path {
        return true;
    }
    if !request_path.starts_with(cookie_path) {
        return false;
    }
    cookie_path.ends_with('/') || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/')
}

impl Cookie {
    pub fn expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|expires| expires <= now)
    }
}

impl CookieJar {
    pub fn new() -> Self {
        CookieJar {
            cookies: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cookies.is_empty()
    }

    pub fn clear(&mut self) {
        self.cookies.clear();
    }

    /// Remove expired cookies so the jar stays bounded.
    pub fn prune(&mut self, now: u64) {
        self.cookies.retain(|cookie| !cookie.expired(now));
    }

    /// Parse and store one `Set-Cookie` header received from `host` for
    /// `request_path`. Returns the parsed cookie when it was stored or deleted.
    pub fn store_from_header(
        &mut self,
        host: &str,
        request_path: &str,
        now: u64,
        header: &str,
    ) -> Option<Cookie> {
        let mut parts = header.split(';');
        let first = parts.next()?.trim();
        let (name, value) = first.split_once('=')?;
        let name = name.trim();
        let value = value.trim();
        if name.is_empty()
            || name.bytes().any(|b| b.is_ascii_control() || b == b' ' || b == b';' || b == b',')
            || value.bytes().any(|b| b.is_ascii_control())
        {
            return None;
        }
        let mut domain = host.to_ascii_lowercase();
        let mut host_only = true;
        let mut invalid_domain = false;
        let mut path = default_path(request_path);
        let mut secure = false;
        let mut expires: Option<u64> = None;
        let mut max_age: Option<i64> = None;
        for attribute in parts {
            let attribute = attribute.trim();
            if attribute.is_empty() {
                continue;
            }
            let (key, attr_value) = match attribute.split_once('=') {
                Some((key, value)) => (key.trim().to_ascii_lowercase(), value.trim()),
                None => (attribute.to_ascii_lowercase(), ""),
            };
            match key.as_str() {
                "domain" => {
                    let candidate = attr_value.trim_start_matches('.').to_ascii_lowercase();
                    if candidate.is_empty() || !domain_matches(host, &candidate) {
                        invalid_domain = true;
                    } else {
                        domain = candidate;
                        host_only = false;
                    }
                }
                "path" => {
                    if attr_value.starts_with('/') {
                        path = attr_value.to_string();
                    }
                }
                "secure" => secure = true,
                "max-age" => {
                    if let Ok(seconds) = attr_value.parse::<i64>() {
                        max_age = Some(seconds);
                    }
                }
                "expires" => {
                    if let Some(stamp) = parse_http_date(attr_value) {
                        expires = Some(stamp);
                    }
                }
                _ => {}
            }
        }
        if invalid_domain {
            return None;
        }
        if let Some(seconds) = max_age {
            if seconds <= 0 {
                expires = Some(0);
            } else {
                expires = Some(now.saturating_add(seconds as u64));
            }
        }
        self.cookies.retain(|cookie| {
            !(cookie.name == name
                && cookie.domain == domain
                && cookie.path == path
                && cookie.host_only == host_only)
        });
        let cookie = Cookie {
            name: name.to_string(),
            value: value.to_string(),
            domain,
            host_only,
            path,
            secure,
            expires,
        };
        if cookie.expired(now) {
            return Some(cookie);
        }
        if self.cookies.len() >= MAX_COOKIES {
            self.cookies.remove(0);
        }
        self.cookies.push(cookie.clone());
        Some(cookie)
    }

    /// Build the `Cookie` header value for an HTTPS request, if any cookie
    /// matches the host and path. Longest paths come first.
    pub fn header(&self, host: &str, request_path: &str, now: u64) -> Option<String> {
        let host = host.to_ascii_lowercase();
        let mut matched: Vec<&Cookie> = self
            .cookies
            .iter()
            .filter(|cookie| {
                !cookie.expired(now)
                    && if cookie.host_only {
                        host == cookie.domain
                    } else {
                        domain_matches(&host, &cookie.domain)
                    }
                    && path_matches(request_path, &cookie.path)
            })
            .collect();
        matched.sort_by(|a, b| b.path.len().cmp(&a.path.len()));
        if matched.is_empty() {
            return None;
        }
        let mut header = String::new();
        for (index, cookie) in matched.iter().enumerate() {
            if index > 0 {
                header.push_str("; ");
            }
            header.push_str(&cookie.name);
            header.push('=');
            header.push_str(&cookie.value);
        }
        Some(header)
    }

    /// Store every `Set-Cookie` header from a response.
    pub fn store_response<'a, I>(&mut self, host: &str, path: &str, now: u64, headers: I)
    where
        I: IntoIterator<Item = &'a str>,
    {
        for value in headers {
            let _ = self.store_from_header(host, path, now, value);
        }
    }
}
