//! Engine provisioning (Camoucat → rebranded `mybrowser` binary) and launch
//! option construction.

use std::path::{Path, PathBuf};

use camoufox::builder::{HeadlessMode, LaunchOptions};
use camoufox::proxy::ProxyConfig;
use camoufox_core::os::SupportedOs;
use serde::Serialize;

use crate::config::{Config, Headless};
use crate::error::{Error, Result};
use crate::paths;

#[derive(Debug, Clone, Serialize)]
pub struct EngineStatus {
    pub installed: bool,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub release: Option<String>,
    pub install_dir: PathBuf,
}

/// Returns the installed engine executable without downloading anything.
pub fn installed_executable() -> Result<PathBuf> {
    Ok(camoufox_pkgman::installed_launch_path()?)
}

/// Ensures the engine is installed (downloads it when missing or outdated),
/// then returns the executable path.
pub async fn ensure_installed() -> Result<PathBuf> {
    camoufox_pkgman::camoufox_path().await?;
    Ok(camoufox_pkgman::installed_launch_path()?)
}

/// Force-installs (or updates) the engine.
pub async fn install() -> Result<EngineStatus> {
    camoufox_pkgman::CamoufoxFetcher::new().install().await?;
    Ok(status())
}

pub fn status() -> EngineStatus {
    let install_dir = camoufox_pkgman::install_dir();
    let path = camoufox_pkgman::installed_launch_path().ok();
    let meta = std::fs::read_to_string(install_dir.join("version.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
    let version = meta
        .as_ref()
        .and_then(|v| v.get("version"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let release = meta
        .as_ref()
        .and_then(|v| v.get("release"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    EngineStatus {
        installed: path.is_some(),
        path,
        version,
        release,
        install_dir,
    }
}

/// Options controlling one browser process (one `userId + sessionKey`).
#[derive(Debug, Clone, Default)]
pub struct LaunchSpec {
    pub profile_dir: Option<PathBuf>,
    pub locale: Option<String>,
    pub os: Vec<String>,
    pub proxy: Option<String>,
    pub window: Option<(u32, u32)>,
    /// X display (`:N`) used when launching headed on Linux.
    pub display: Option<String>,
    pub fingerprint_seed: Option<u64>,
    pub geoip: bool,
    pub humanize: bool,
    pub extra_args: Vec<String>,
}

/// Builds validated [`LaunchOptions`] for the installed engine.
pub fn build_launch_options(config: &Config, spec: &LaunchSpec) -> Result<LaunchOptions> {
    let executable = installed_executable()?;

    // Fingerprint: generate once per persistent profile and reuse it, so a
    // relaunch keeps the same identity (and skips the 15–20 s generator).
    let mut cached_fingerprint = None;
    if let Some(dir) = &spec.profile_dir {
        let cache = dir.join(".fingerprint.json");
        if let Ok(raw) = std::fs::read_to_string(&cache) {
            if let Ok(profile) = serde_json::from_str::<
                camoufox_core::fingerprint::veilus_fingerprint::BrowserProfile,
            >(&raw)
            {
                cached_fingerprint = Some(profile);
            }
        }
        if cached_fingerprint.is_none() {
            let os_filter: Option<Vec<SupportedOs>> = if spec.os.is_empty() {
                None
            } else {
                let mut list = Vec::new();
                for os in &spec.os {
                    match os.trim().to_ascii_lowercase().as_str() {
                        "windows" | "win" => list.push(SupportedOs::Windows),
                        "macos" | "mac" | "darwin" => list.push(SupportedOs::Macos),
                        "linux" | "lin" => list.push(SupportedOs::Linux),
                        _ => {}
                    }
                }
                Some(list)
            };
            let request = camoufox_core::fingerprint::FingerprintRequest {
                window: spec.window,
                operating_systems: os_filter,
                screen: None,
                seed: spec.fingerprint_seed,
            };
            match camoufox_core::fingerprint::generate_fingerprint(&request) {
                Ok(profile) => {
                    if let Ok(serialized) = serde_json::to_string(&profile) {
                        let _ = std::fs::write(&cache, serialized);
                    }
                    cached_fingerprint = Some(profile);
                }
                Err(error) => {
                    tracing::warn!(
                        "fingerprint generation failed, letting prepare generate one: {error}"
                    );
                }
            }
        }
    }

    let mut builder = LaunchOptions::builder()
        .headless(match config.headless {
            Headless::On => HeadlessMode::On,
            Headless::Off => HeadlessMode::Off,
            Headless::Virtual => HeadlessMode::Virtual,
        })
        .executable_path(executable);

    if config.headless == Headless::Off {
        if let Some(display) = &spec.display {
            builder = builder.env("DISPLAY", display.clone());
        }
        if let Ok(xauthority) = std::env::var("MYBROWSER_XAUTHORITY") {
            let xauthority = xauthority.trim();
            if !xauthority.is_empty() {
                builder = builder.env("XAUTHORITY", xauthority.to_string());
            }
        }
    }
    if let Some(profile) = &spec.profile_dir {
        builder = builder.persistent_profile(profile.clone());
    }
    if let Some(locale) = &spec.locale {
        builder = builder.locale(locale.clone());
    }
    for os in &spec.os {
        match os.trim().to_ascii_lowercase().as_str() {
            "windows" | "win" => builder = builder.os(SupportedOs::Windows),
            "macos" | "mac" | "darwin" => builder = builder.os(SupportedOs::Macos),
            "linux" | "lin" => builder = builder.os(SupportedOs::Linux),
            other if !other.is_empty() => {
                return Err(Error::BadRequest(format!(
                    "unknown OS in MYBROWSER_OS: {other}"
                )))
            }
            _ => {}
        }
    }
    if let Some(proxy) = &spec.proxy {
        let parsed = ProxyConfig::parse(proxy)
            .map_err(|e| Error::BadRequest(format!("invalid proxy: {e}")))?;
        builder = builder.proxy(parsed);
    }
    if let Some((width, height)) = spec.window {
        builder = builder.window(width, height);
    }
    if let Some(profile) = cached_fingerprint {
        builder = builder.fingerprint(profile);
    } else if let Some(seed) = spec.fingerprint_seed {
        builder = builder.fingerprint_seed(seed);
    }
    if spec.geoip {
        builder = builder.geoip_auto();
    }
    if spec.humanize {
        builder = builder.humanize();
    }
    for arg in &spec.extra_args {
        builder = builder.arg(arg.clone());
    }
    let options = builder.build().map_err(|e| Error::Engine(e.to_string()))?;
    Ok(options)
}

/// Reads the engine version metadata directly from an install directory.
pub fn read_version(dir: &Path) -> Option<(String, String)> {
    let raw = std::fs::read_to_string(dir.join("version.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    Some((
        value.get("version")?.as_str()?.to_string(),
        value.get("release")?.as_str()?.to_string(),
    ))
}

/// Default profile directory for a user / session key.
pub fn profile_dir_for(user_id: &str, session_key: &str) -> PathBuf {
    paths::profiles_dir()
        .join(sanitize_component(user_id))
        .join(sanitize_component(session_key))
}

fn sanitize_component(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() || sanitized == "." || sanitized == ".." {
        "default".into()
    } else {
        sanitized
    }
}
