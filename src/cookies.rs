use std::time::{SystemTime, UNIX_EPOCH};

use pyo3::prelude::*;
use url::Url;

#[derive(Debug, Clone)]
pub struct ParsedCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
    pub expires: Option<i64>,
    pub deleted: bool,
}

pub type ParsedCookieTuple = (String, String, String, String, bool, bool, Option<i64>, bool);
pub type CookieMatchTuple = (String, String, String, String, bool, Option<i64>);

/// Parses raw `Set-Cookie` headers in Rust, handling `Max-Age`, RFC 7231 `Expires`,
/// `Domain`, `Path`, `Secure`, and `HttpOnly`.
#[pyfunction]
pub fn parse_set_cookies(headers: Vec<String>, request_url: &str) -> Vec<ParsedCookieTuple> {
    let parsed_url = Url::parse(request_url).ok();
    let default_host = parsed_url
        .as_ref()
        .and_then(|u| u.host_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let default_path = parsed_url
        .as_ref()
        .map(|u| default_cookie_path(u.path()))
        .unwrap_or_else(|| "/".to_owned());
    let now = unix_now();

    let mut out = Vec::with_capacity(headers.len());
    for raw in &headers {
        if let Some(c) = parse_single_set_cookie(raw, &default_host, &default_path, now) {
            out.push((
                c.name,
                c.value,
                c.domain,
                c.path,
                c.secure,
                c.http_only,
                c.expires,
                c.deleted,
            ));
        }
    }
    out
}

/// Matches a list of `(name, value, domain, path, secure, expires)` cookies against a URL
/// and builds the `Cookie` header value in Rust.
#[pyfunction]
pub fn build_cookie_header_native(
    cookies: Vec<CookieMatchTuple>,
    request_url: &str,
) -> Option<String> {
    let parsed = Url::parse(request_url).ok()?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let path = if parsed.path().is_empty() {
        "/"
    } else {
        parsed.path()
    };
    let is_https = parsed.scheme().eq_ignore_ascii_case("https");
    let now = unix_now();

    let mut pairs: Vec<String> = Vec::new();
    for (name, value, domain, c_path, secure, expires) in cookies {
        if let Some(exp) = expires
            && exp < now
        {
            continue;
        }
        if secure && !is_https {
            continue;
        }
        if !domain.is_empty() {
            let cd = domain.to_ascii_lowercase();
            if let Some(bare) = cd.strip_prefix('.') {
                if host != bare && !host.ends_with(&cd) {
                    continue;
                }
            } else if host != cd {
                continue;
            }
        }
        if !c_path.is_empty() && !path.starts_with(&c_path) {
            continue;
        }
        pairs.push(format!("{name}={value}"));
    }

    if pairs.is_empty() {
        None
    } else {
        Some(pairs.join("; "))
    }
}

fn parse_single_set_cookie(
    raw: &str,
    default_host: &str,
    default_path: &str,
    now: i64,
) -> Option<ParsedCookie> {
    let mut parts = raw.split(';');
    let first = parts.next()?;
    let (raw_name, raw_val) = first.split_once('=')?;
    let name = raw_name.trim().to_owned();
    if name.is_empty() {
        return None;
    }
    let value = raw_val.trim().trim_matches('"').to_owned();

    let mut domain = default_host.to_owned();
    let mut path = default_path.to_owned();
    let mut secure = false;
    let mut http_only = false;
    let mut expires: Option<i64> = None;
    let mut deleted = false;

    for attr in parts {
        let trimmed = attr.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some((ak, av)) = trimmed.split_once('=') {
            let key = ak.trim().to_ascii_lowercase();
            let val = av.trim();
            match key.as_str() {
                "domain" if !val.is_empty() => domain = val.to_ascii_lowercase(),
                "path" if !val.is_empty() => path = val.to_owned(),
                "max-age" => {
                    if let Ok(age) = val.parse::<i64>() {
                        if age <= 0 {
                            deleted = true;
                        } else {
                            expires = Some(now.saturating_add(age));
                        }
                    }
                }
                "expires" if expires.is_none() => {
                    if let Some(ts) = parse_http_date_unix(val) {
                        if ts <= now {
                            deleted = true;
                        } else {
                            expires = Some(ts);
                        }
                    }
                }
                _ => {}
            }
        } else if trimmed.eq_ignore_ascii_case("secure") {
            secure = true;
        } else if trimmed.eq_ignore_ascii_case("httponly") {
            http_only = true;
        }
    }

    Some(ParsedCookie {
        name,
        value,
        domain,
        path,
        secure,
        http_only,
        expires,
        deleted,
    })
}

fn default_cookie_path(raw_path: &str) -> String {
    if raw_path.is_empty() || !raw_path.starts_with('/') {
        return "/".to_owned();
    }
    if raw_path == "/" {
        return "/".to_owned();
    }
    match raw_path[1..].rfind('/') {
        Some(idx) => raw_path[..=idx].to_owned(),
        None => "/".to_owned(),
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Parses RFC 7231 / RFC 2822 HTTP-date (`Thu, 01 Jan 1970 00:00:00 GMT`) into a Unix timestamp.
fn parse_http_date_unix(s: &str) -> Option<i64> {
    let cleaned = s.split_once(',').map(|(_, rest)| rest).unwrap_or(s).trim();
    let tokens: Vec<&str> = cleaned
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.len() < 4 {
        return None;
    }

    let day: i64 = tokens[0].parse().ok()?;
    let month: i64 = match tokens[1].to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let mut year: i64 = tokens[2].parse().ok()?;
    if year < 100 {
        year += if year >= 70 { 1900 } else { 2000 };
    }

    let mut hms = tokens[3].split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;

    let days = days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
