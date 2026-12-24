//! Filesystem layout shared by the CLI, server and installer.

use std::path::PathBuf;

/// Environment variable relocating the mybrowser home directory.
pub const HOME_ENV: &str = "MYBROWSER_HOME";

/// `$MYBROWSER_HOME` or `~/.mybrowser`.
pub fn home() -> PathBuf {
    match std::env::var(HOME_ENV) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".mybrowser"),
    }
}

pub fn engine_dir() -> PathBuf {
    match std::env::var("MYBROWSER_INSTALL_DIR") {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => home().join("engine"),
    }
}

pub fn profiles_dir() -> PathBuf {
    home().join("profiles")
}

pub fn downloads_dir() -> PathBuf {
    home().join("downloads")
}

pub fn cookies_dir() -> PathBuf {
    home().join("cookies")
}

pub fn sessions_dir() -> PathBuf {
    home().join("sessions")
}

pub fn traces_dir() -> PathBuf {
    home().join("traces")
}

pub fn runtime_dir() -> PathBuf {
    home().join("runtime")
}

pub fn logs_dir() -> PathBuf {
    home().join("logs")
}

pub fn active_tab_file(user: &str) -> PathBuf {
    let safe: String = user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    runtime_dir().join(format!("active-tab-{safe}"))
}
