//! Cookie validation and normalization (Playwright-compatible JSON shape).

use camoufox_juggler::protocol::commands::Cookie;
use serde_json::{Map, Value};

use crate::error::{Error, Result};

/// Maximum cookies accepted by one import request (matches camofox-browser).
pub const MAX_COOKIES_PER_IMPORT: usize = 500;

/// Normalizes a Playwright-style cookie array into Juggler [`Cookie`] values.
///
/// Required: `name` (non-empty string), `value` (string) and either `domain`
/// (non-empty string) or `url` (non-empty string). Unknown fields are
/// stripped. `sameSite` accepts Playwright (`Strict`/`Lax`/`None`) as well as
/// common Chrome-extension spellings (`lax`, `strict`, `no_restriction`, ...).
pub fn normalize_cookies(input: &[Value]) -> Result<Vec<Cookie>> {
    if input.len() > MAX_COOKIES_PER_IMPORT {
        return Err(Error::BadRequest(format!(
            "Too many cookies. Maximum {MAX_COOKIES_PER_IMPORT} per request."
        )));
    }
    let mut cookies = Vec::with_capacity(input.len());
    let mut errors: Vec<Value> = Vec::new();
    for (index, raw) in input.iter().enumerate() {
        match normalize_one(raw) {
            Ok(cookie) => cookies.push(cookie),
            Err(message) => errors.push(serde_json::json!({ "index": index, "error": message })),
        }
    }
    if !errors.is_empty() {
        return Err(Error::BadRequest(format!(
            "Invalid cookie objects: each cookie must include name, value, and domain (or url): {}",
            serde_json::to_string(&errors).unwrap_or_default()
        )));
    }
    Ok(cookies)
}

fn normalize_one(raw: &Value) -> std::result::Result<Cookie, String> {
    let Some(object) = raw.as_object() else {
        return Err("cookie must be an object".into());
    };
    let name = string_field(object, "name")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing non-empty string 'name'".to_string())?;
    let value = match object.get("value") {
        Some(Value::String(value)) => value.clone(),
        _ => return Err("missing string 'value'".into()),
    };
    let domain = string_field(object, "domain").filter(|s| !s.is_empty());
    let url = string_field(object, "url").filter(|s| !s.is_empty());
    if domain.is_none() && url.is_none() {
        return Err("missing non-empty string 'domain' (or 'url')".into());
    }

    let mut cookie = Cookie {
        name,
        value,
        ..Cookie::default()
    };
    // Prefer domain+path when both are present; `url` is only a fallback.
    if let Some(domain) = domain {
        cookie.domain = Some(domain);
        cookie.path = Some(
            string_field(object, "path")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/".into()),
        );
    } else {
        cookie.url = url;
    }
    if let Some(expires) = number_field(object, "expires") {
        if expires < 0.0 {
            // Playwright uses -1 for session cookies. Sending an explicit
            // negative expiry makes Firefox drop the cookie, so omit the
            // field entirely (the browser then treats it as a session cookie).
        } else if expires == 0.0 {
            cookie.expires = Some(0.0);
        } else {
            // Firefox 159 silently drops cookies whose expiry is more than
            // 400 days in the future. Clamp like Chrome does instead of
            // losing the cookie (399 days leaves room for clock/network lag).
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let max_expiry = now + 399.0 * 86_400.0;
            cookie.expires = Some(expires.min(max_expiry));
        }
    }
    if let Some(http_only) = bool_field(object, "httpOnly") {
        cookie.http_only = Some(http_only);
    }
    if let Some(secure) = bool_field(object, "secure") {
        cookie.secure = Some(secure);
    }
    if let Some(same_site) = string_field(object, "sameSite") {
        if let Some(normalized) = normalize_same_site(&same_site) {
            cookie.same_site = Some(normalized);
        }
    }
    Ok(cookie)
}

fn normalize_same_site(value: &str) -> Option<String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "strict" => Some("Strict".into()),
        "lax" => Some("Lax".into()),
        "none" | "no_restriction" => Some("None".into()),
        // "unspecified" / empty means let the browser use its default.
        _ => None,
    }
}

fn string_field(object: &Map<String, Value>, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_string)
}

fn number_field(object: &Map<String, Value>, key: &str) -> Option<f64> {
    object.get(key).and_then(Value::as_f64)
}

fn bool_field(object: &Map<String, Value>, key: &str) -> Option<bool> {
    object.get(key).and_then(Value::as_bool)
}

/// Converts normalized cookies back to JSON (for tests / callers).
pub fn cookies_to_json(cookies: &[Cookie]) -> Vec<Value> {
    cookies
        .iter()
        .filter_map(|cookie| serde_json::to_value(cookie).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn normalizes_playwright_cookie() {
        let cookies = normalize_cookies(&[json!({
            "name": "sid",
            "value": "abc",
            "domain": ".example.com",
            "path": "/",
            "expires": 1900000000.0,
            "httpOnly": true,
            "secure": true,
            "sameSite": "lax",
            "unknown": "dropped"
        })])
        .unwrap();
        assert_eq!(cookies.len(), 1);
        let cookie = &cookies[0];
        assert_eq!(cookie.name, "sid");
        assert_eq!(cookie.domain.as_deref(), Some(".example.com"));
        assert_eq!(cookie.path.as_deref(), Some("/"));
        assert_eq!(cookie.http_only, Some(true));
        assert_eq!(cookie.same_site.as_deref(), Some("Lax"));
        let json = cookies_to_json(&cookies);
        assert!(json[0].get("unknown").is_none());
    }

    #[test]
    fn accepts_url_only_and_maps_same_site_variants() {
        let cookies = normalize_cookies(&[
            json!({"name": "a", "value": "1", "url": "https://example.com/", "sameSite": "no_restriction"}),
            json!({"name": "b", "value": "2", "domain": "example.com", "sameSite": "unspecified"}),
        ])
        .unwrap();
        assert_eq!(cookies[0].url.as_deref(), Some("https://example.com/"));
        assert_eq!(cookies[0].same_site.as_deref(), Some("None"));
        assert_eq!(cookies[1].domain.as_deref(), Some("example.com"));
        assert_eq!(cookies[1].path.as_deref(), Some("/"));
        assert_eq!(cookies[1].same_site, None);
    }

    #[test]
    fn rejects_missing_required_fields() {
        assert!(normalize_cookies(&[json!({"name": "a", "value": "1"})]).is_err());
        assert!(normalize_cookies(&[json!({"name": "", "value": "1", "domain": "x"})]).is_err());
        assert!(normalize_cookies(&[json!({"name": "a", "domain": "x"})]).is_err());
        assert!(normalize_cookies(&[json!("not-an-object")]).is_err());
    }

    #[test]
    fn enforces_cookie_count_limit() {
        let many: Vec<Value> = (0..=MAX_COOKIES_PER_IMPORT)
            .map(|i| json!({"name": format!("c{i}"), "value": "v", "domain": "example.com"}))
            .collect();
        assert!(normalize_cookies(&many).is_err());
    }

    #[test]
    fn expires_is_normalized_for_firefox_limits() {
        let cookies = normalize_cookies(&[
            json!({"name": "session", "value": "1", "domain": "example.com", "expires": -1}),
            json!({"name": "expired", "value": "2", "domain": "example.com", "expires": 0}),
            json!({"name": "far", "value": "3", "domain": "example.com", "expires": 1900000000}),
        ])
        .unwrap();
        assert_eq!(cookies[0].expires, None);
        assert_eq!(cookies[1].expires, Some(0.0));
        let far = cookies[2].expires.unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs_f64();
        assert!(far <= now + 399.0 * 86_400.0 + 5.0);
        assert!(far >= now + 398.0 * 86_400.0);
    }
}
