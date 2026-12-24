//! Runtime configuration loaded from environment variables.

use std::net::IpAddr;
use std::path::PathBuf;

use crate::paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Open on loopback; API key required on non-loopback binds.
    Auto,
    /// API key required for every bind.
    Required,
    /// No API key auth (trusted networks only).
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Headless {
    On,
    Off,
    Virtual,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub host: String,
    pub port: u16,
    pub auth_mode: AuthMode,
    pub api_key: Option<String>,
    pub admin_key: Option<String>,
    pub allow_private_network: bool,
    pub headless: Headless,
    pub max_sessions: usize,
    pub max_tabs_per_session: usize,
    pub session_idle_timeout_secs: u64,
    pub handler_timeout_secs: u64,
    pub max_concurrent_per_user: usize,
    pub max_snapshot_chars: usize,
    pub max_snapshot_nodes: usize,
    pub max_body_bytes: usize,
    pub download_ttl_secs: u64,
    pub max_download_size_mb: u64,
    pub profile_root: PathBuf,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let host = env_str("MYBROWSER_HOST").unwrap_or_else(|| "127.0.0.1".into());
        let port = env_parse::<u16>("MYBROWSER_PORT")
            .or_else(|| env_parse::<u16>("PORT"))
            .unwrap_or(9377);
        let auth_mode = match env_str("MYBROWSER_AUTH_MODE")
            .unwrap_or_else(|| "auto".into())
            .to_ascii_lowercase()
            .as_str()
        {
            "auto" => AuthMode::Auto,
            "required" => AuthMode::Required,
            "disabled" => AuthMode::Disabled,
            other => return Err(format!("invalid MYBROWSER_AUTH_MODE: {other}")),
        };
        let api_key = env_str("MYBROWSER_API_KEY");
        let admin_key = env_str("MYBROWSER_ADMIN_KEY");
        let is_loopback = host_is_loopback(&host);
        if auth_mode == AuthMode::Disabled && !is_loopback {
            return Err("MYBROWSER_AUTH_MODE=disabled is only allowed on loopback binds".into());
        }
        if auth_mode == AuthMode::Required && api_key.is_none() {
            return Err("MYBROWSER_AUTH_MODE=required needs MYBROWSER_API_KEY".into());
        }
        if auth_mode == AuthMode::Auto && !is_loopback && api_key.is_none() {
            return Err(
                "non-loopback bind requires MYBROWSER_API_KEY (or MYBROWSER_AUTH_MODE=disabled on a trusted network)"
                    .into(),
            );
        }
        let allow_private_network =
            env_bool("MYBROWSER_ALLOW_PRIVATE_NETWORK").unwrap_or(is_loopback);
        let headless = match env_str("MYBROWSER_HEADLESS")
            .unwrap_or_else(|| "true".into())
            .to_ascii_lowercase()
            .as_str()
        {
            "0" | "false" | "off" | "no" => Headless::Off,
            "virtual" | "xvfb" => Headless::Virtual,
            _ => Headless::On,
        };
        Ok(Self {
            host,
            port,
            auth_mode,
            api_key,
            admin_key,
            allow_private_network,
            headless,
            max_sessions: env_parse("MYBROWSER_MAX_SESSIONS").unwrap_or(50),
            max_tabs_per_session: env_parse("MYBROWSER_MAX_TABS").unwrap_or(10),
            session_idle_timeout_secs: env_parse("MYBROWSER_SESSION_TIMEOUT_SECS")
                .unwrap_or(1800)
                .max(60),
            handler_timeout_secs: env_parse("MYBROWSER_HANDLER_TIMEOUT_SECS").unwrap_or(60),
            max_concurrent_per_user: env_parse("MYBROWSER_MAX_CONCURRENT_PER_USER").unwrap_or(3),
            max_snapshot_chars: env_parse("MYBROWSER_MAX_SNAPSHOT_CHARS").unwrap_or(80_000),
            max_snapshot_nodes: env_parse("MYBROWSER_MAX_SNAPSHOT_NODES").unwrap_or(2_000),
            max_body_bytes: env_parse("MYBROWSER_MAX_BODY_BYTES").unwrap_or(100 * 1024),
            download_ttl_secs: env_parse("MYBROWSER_DOWNLOAD_TTL_SECS").unwrap_or(86_400),
            max_download_size_mb: env_parse("MYBROWSER_MAX_DOWNLOAD_SIZE_MB").unwrap_or(100),
            profile_root: paths::profiles_dir(),
        })
    }

    /// Whether API-key checks are active for protected endpoints.
    pub fn requires_api_key(&self) -> bool {
        self.auth_mode != AuthMode::Disabled && self.api_key.is_some()
    }

    /// Whether the server is bound to a loopback address only.
    pub fn is_loopback_bind(&self) -> bool {
        host_is_loopback(&self.host)
    }

    pub fn listen_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn base_url(&self) -> String {
        let host = match self.host.as_str() {
            "0.0.0.0" => "127.0.0.1",
            "::" | "[::]" => "[::1]",
            other => other,
        };
        format!("http://{host}:{}", self.port)
    }
}

pub fn env_str(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

pub fn env_parse<T: std::str::FromStr>(key: &str) -> Option<T> {
    env_str(key).and_then(|v| v.parse::<T>().ok())
}

pub fn env_bool(key: &str) -> Option<bool> {
    env_str(key).map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

fn host_is_loopback(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_detection() {
        assert!(host_is_loopback("127.0.0.1"));
        assert!(host_is_loopback("::1"));
        assert!(host_is_loopback("localhost"));
        assert!(!host_is_loopback("0.0.0.0"));
    }
}
