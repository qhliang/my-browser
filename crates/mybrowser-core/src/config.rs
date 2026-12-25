//! Runtime configuration loaded from environment variables.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use crate::paths;

const CM_TIGERVNC_DIR: &str = "/etc/cm-tigervnc";
const X11_SOCKET_DIR: &str = "/tmp/.X11-unix";
const VNC_PORT_BASE: u16 = 5900;
const MAX_DISPLAY: u32 = 99;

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

impl Headless {
    /// Canonical value accepted by `MYBROWSER_HEADLESS`.
    pub fn as_env_value(self) -> &'static str {
        match self {
            Headless::On => "true",
            Headless::Off => "false",
            Headless::Virtual => "virtual",
        }
    }

    /// Human/API-friendly mode name used in `/health` and CLI diagnostics.
    pub fn as_api_name(self) -> &'static str {
        match self {
            Headless::On => "headless",
            Headless::Off => "headed",
            Headless::Virtual => "virtual",
        }
    }
}

/// Parses `MYBROWSER_HEADLESS`; unknown values keep the historical default (headless).
pub fn parse_headless(value: &str) -> Headless {
    match value.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" => Headless::Off,
        "virtual" | "xvfb" => Headless::Virtual,
        _ => Headless::On,
    }
}

/// Normalizes an X display specification to `:N`.
///
/// Accepts `:N`, bare `N` (as written by cloud-manager's `/etc/cm-tigervnc/display`
/// file), and `default` (alias for the system default VNC display `:0`).
pub fn normalize_display(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("default") {
        return Ok(":0".into());
    }
    let digits = trimmed.strip_prefix(':').unwrap_or(trimmed);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(format!(
            "invalid X display '{raw}' (expected :N, N, or default)"
        ));
    }
    let number: u32 = digits
        .parse()
        .map_err(|_| format!("invalid X display '{raw}'"))?;
    if number > MAX_DISPLAY {
        return Err(format!(
            "X display '{raw}' out of range (must be 0..={MAX_DISPLAY})"
        ));
    }
    Ok(format!(":{number}"))
}

/// Maps a VNC port (`5900 + display`) to an X display string.
pub fn display_from_vnc_port(port: u16) -> Result<String, String> {
    let max_port = VNC_PORT_BASE + MAX_DISPLAY as u16;
    if !(VNC_PORT_BASE..=max_port).contains(&port) {
        return Err(format!(
            "VNC port must be between {VNC_PORT_BASE} and {max_port} (got {port})"
        ));
    }
    Ok(format!(":{}", port - VNC_PORT_BASE))
}

/// Maps an X display string back to its VNC port (`5900 + N`).
pub fn display_to_vnc_port(display: &str) -> Option<u16> {
    let normalized = normalize_display(display).ok()?;
    let number: u16 = normalized.trim_start_matches(':').parse().ok()?;
    Some(VNC_PORT_BASE + number)
}

/// Finds the node's TigerVNC display from cloud-manager's metadata files,
/// falling back to the inherited `DISPLAY` environment variable.
pub fn discover_tigervnc_display() -> Option<String> {
    discover_tigervnc_display_in(Path::new(CM_TIGERVNC_DIR))
        .or_else(|| env_str("DISPLAY").and_then(|value| normalize_display(&value).ok()))
}

fn discover_tigervnc_display_in(dir: &Path) -> Option<String> {
    if let Ok(raw) = std::fs::read_to_string(dir.join("display")) {
        if let Ok(display) = normalize_display(&raw) {
            return Some(display);
        }
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join("port")) {
        if let Ok(port) = raw.trim().parse::<u16>() {
            if let Ok(display) = display_from_vnc_port(port) {
                return Some(display);
            }
        }
    }
    None
}

fn display_socket_available(display: &str) -> bool {
    display_socket_available_in(Path::new(X11_SOCKET_DIR), display)
}

fn display_socket_available_in(dir: &Path, display: &str) -> bool {
    let Ok(normalized) = normalize_display(display) else {
        return false;
    };
    let number = normalized.trim_start_matches(':');
    dir.join(format!("X{number}")).exists()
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
    /// Normalized X display (`:N`) used in headed mode; `None` in headless/virtual.
    pub display: Option<String>,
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
        let headless =
            parse_headless(&env_str("MYBROWSER_HEADLESS").unwrap_or_else(|| "true".into()));
        let display = if headless == Headless::Off {
            let explicit_display = if let Some(raw) = env_str("MYBROWSER_DISPLAY") {
                Some(normalize_display(&raw)?)
            } else if let Some(raw) = env_str("MYBROWSER_VNC_PORT") {
                let port: u16 = raw
                    .parse()
                    .map_err(|_| format!("invalid MYBROWSER_VNC_PORT: {raw}"))?;
                Some(display_from_vnc_port(port)?)
            } else {
                None
            };
            let resolved = match explicit_display {
                Some(display) => Some(display),
                None if cfg!(target_os = "linux") => discover_tigervnc_display(),
                None => None,
            };
            if cfg!(target_os = "linux") {
                let Some(display) = resolved else {
                    return Err(
                        "headed mode requires an X display: pass --display/--vnc-port (or set MYBROWSER_DISPLAY), start TigerVNC (/etc/cm-tigervnc/display), or set DISPLAY"
                            .into(),
                    );
                };
                if !display_socket_available(&display) {
                    let socket = format!("{X11_SOCKET_DIR}/X{}", display.trim_start_matches(':'));
                    return Err(format!(
                        "X display {display} is not available ({socket} not found); start TigerVNC or choose another display"
                    ));
                }
                Some(display)
            } else {
                resolved
            }
        } else {
            None
        };
        Ok(Self {
            host,
            port,
            auth_mode,
            api_key,
            admin_key,
            allow_private_network,
            headless,
            display,
            max_sessions: env_parse("MYBROWSER_MAX_SESSIONS").unwrap_or(50),
            max_tabs_per_session: env_parse("MYBROWSER_MAX_TABS").unwrap_or(10),
            session_idle_timeout_secs: env_parse("MYBROWSER_SESSION_TIMEOUT_SECS")
                .unwrap_or(1800)
                .max(60),
            handler_timeout_secs: env_parse("MYBROWSER_HANDLER_TIMEOUT_SECS").unwrap_or(60),
            max_concurrent_per_user: env_parse("MYBROWSER_MAX_CONCURRENT_PER_USER").unwrap_or(3),
            max_snapshot_chars: env_parse("MYBROWSER_MAX_SNAPSHOT_CHARS").unwrap_or(80_000),
            max_snapshot_nodes: env_parse("MYBROWSER_MAX_SNAPSHOT_NODES").unwrap_or(2_000),
            max_body_bytes: env_parse("MYBROWSER_MAX_BODY_BYTES").unwrap_or(512 * 1024),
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

    #[test]
    fn display_normalization_and_aliases() {
        assert_eq!(normalize_display(":1").unwrap(), ":1");
        assert_eq!(normalize_display("1").unwrap(), ":1");
        assert_eq!(normalize_display("default").unwrap(), ":0");
        assert_eq!(normalize_display(" DEFAULT ").unwrap(), ":0");
        assert_eq!(normalize_display(":0").unwrap(), ":0");
        assert!(normalize_display("").is_err());
        assert!(normalize_display(":abc").is_err());
        assert!(normalize_display(":100").is_err());
    }

    #[test]
    fn vnc_port_display_roundtrip() {
        assert_eq!(display_from_vnc_port(5900).unwrap(), ":0");
        assert_eq!(display_from_vnc_port(5901).unwrap(), ":1");
        assert_eq!(display_from_vnc_port(5999).unwrap(), ":99");
        assert!(display_from_vnc_port(5899).is_err());
        assert!(display_from_vnc_port(6000).is_err());
        assert_eq!(display_to_vnc_port(":0"), Some(5900));
        assert_eq!(display_to_vnc_port("2"), Some(5902));
        assert_eq!(display_to_vnc_port("bad"), None);
    }

    #[test]
    fn tigervnc_discovery_prefers_display_then_port() {
        let dir = tempfile::tempdir().unwrap();
        assert!(discover_tigervnc_display_in(dir.path()).is_none());

        std::fs::write(dir.path().join("port"), "5902\n").unwrap();
        assert_eq!(
            discover_tigervnc_display_in(dir.path()).as_deref(),
            Some(":2")
        );

        std::fs::write(dir.path().join("display"), "3\n").unwrap();
        assert_eq!(
            discover_tigervnc_display_in(dir.path()).as_deref(),
            Some(":3")
        );

        std::fs::write(dir.path().join("display"), "not-a-display\n").unwrap();
        assert_eq!(
            discover_tigervnc_display_in(dir.path()).as_deref(),
            Some(":2")
        );

        std::fs::write(dir.path().join("port"), "not-a-port\n").unwrap();
        assert!(discover_tigervnc_display_in(dir.path()).is_none());
    }

    #[test]
    fn x11_socket_check_uses_display_number() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!display_socket_available_in(dir.path(), ":1"));
        std::fs::write(dir.path().join("X1"), "").unwrap();
        assert!(display_socket_available_in(dir.path(), ":1"));
        assert!(display_socket_available_in(dir.path(), "1"));
        assert!(!display_socket_available_in(dir.path(), ":2"));
        assert!(!display_socket_available_in(dir.path(), "bad"));
    }

    #[test]
    fn headless_env_values() {
        assert_eq!(parse_headless("true"), Headless::On);
        assert_eq!(parse_headless("false"), Headless::Off);
        assert_eq!(parse_headless("off"), Headless::Off);
        assert_eq!(parse_headless("virtual"), Headless::Virtual);
        assert_eq!(parse_headless("xvfb"), Headless::Virtual);
        assert_eq!(parse_headless("unexpected"), Headless::On);
        assert_eq!(Headless::On.as_env_value(), "true");
        assert_eq!(Headless::Off.as_env_value(), "false");
        assert_eq!(Headless::Virtual.as_env_value(), "virtual");
    }
}
