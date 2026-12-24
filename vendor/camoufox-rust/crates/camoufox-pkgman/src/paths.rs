//! Install-directory layout and launch paths (mybrowser-branded fork).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use camoufox_core::error::{CamoufoxError, Result};
use camoufox_core::os::{host_os, OsName};

/// Env var that relocates the engine install directory.
pub const INSTALL_DIR_ENV: &str = "MYBROWSER_INSTALL_DIR";

/// Env var that relocates the mybrowser home (default `~/.mybrowser`).
pub const HOME_ENV: &str = "MYBROWSER_HOME";

static OVERRIDE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Overrides the install directory (test seam for [`INSTALL_DIR_ENV`]).
pub fn set_install_dir(dir: Option<PathBuf>) {
    *OVERRIDE.lock().unwrap() = dir;
}

/// Per-user home directory: `$MYBROWSER_HOME` or `~/.mybrowser`.
pub fn home_dir() -> PathBuf {
    match std::env::var(HOME_ENV) {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".mybrowser"),
    }
}

/// The directory the engine is downloaded to and launched from.
///
/// `$MYBROWSER_INSTALL_DIR`, else `$MYBROWSER_HOME/engine`, else
/// `~/.mybrowser/engine`.
pub fn install_dir() -> PathBuf {
    if let Some(dir) = OVERRIDE.lock().unwrap().as_ref() {
        return dir.clone();
    }
    match std::env::var(INSTALL_DIR_ENV) {
        Ok(value) if !value.trim().is_empty() => {
            let dir = PathBuf::from(value.trim());
            dir.canonicalize().unwrap_or(dir)
        }
        _ => home_dir().join("engine"),
    }
}

/// The bundled data directory (embedded assets that ship with this crate).
pub fn local_data_dir() -> PathBuf {
    std::env::current_dir()
        .map(|p| p.join("data-files"))
        .unwrap_or_else(|_| PathBuf::from("data-files"))
}

/// OS → supported architectures matrix (from the release assets).
pub fn os_arch_matrix(os: OsName) -> &'static [&'static str] {
    match os {
        OsName::Win => &["x86_64", "i686"],
        OsName::Mac => &["x86_64", "arm64"],
        OsName::Lin => &["x86_64", "arm64", "i686"],
    }
}

/// The launch executable file name per OS.
fn launch_file(os: OsName) -> &'static str {
    match os {
        OsName::Win => "mybrowser.exe",
        OsName::Mac => "../MacOS/mybrowser",
        OsName::Lin => "mybrowser",
    }
}

/// Host architecture in release-asset naming.
pub fn platform_arch() -> Result<&'static str> {
    let arch = if cfg!(target_arch = "x86_64") {
        "x86_64"
    } else if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "i686"
    } else {
        return Err(CamoufoxError::UnsupportedArchitecture(format!(
            "Architecture {} is not supported",
            std::env::consts::ARCH
        )));
    };
    if !os_arch_matrix(host_os()).contains(&arch) {
        return Err(CamoufoxError::UnsupportedArchitecture(format!(
            "Architecture {arch} is not supported for {}",
            host_os()
        )));
    }
    Ok(arch)
}

/// Ensures the engine is installed (downloading it when missing or outdated)
/// and returns the install directory.
pub async fn camoufox_path() -> Result<PathBuf> {
    let dir = install_dir();
    let installed = dir.is_dir()
        && std::fs::read_dir(&dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);

    if installed {
        if crate::version::CamoufoxVersion::is_supported_path(&dir)? {
            return Ok(dir);
        }
        if camoufox_core::env_utils::skip_browser_download() {
            return Err(CamoufoxError::UnsupportedVersion(
                "mybrowser engine is outdated.".into(),
            ));
        }
    } else if camoufox_core::env_utils::skip_browser_download() {
        return Err(CamoufoxError::Io(format!(
            "mybrowser engine not found at {}",
            dir.display()
        )));
    }

    crate::install::CamoufoxFetcher::new().install().await?;
    Ok(install_dir())
}

/// The directory bundled resources (`properties.json`, addons) are read from.
pub fn resources_dir() -> PathBuf {
    resources_dir_of(&install_dir(), host_os())
}

fn resources_dir_of(root: &Path, os: OsName) -> PathBuf {
    if os == OsName::Mac {
        root.join("MyBrowser.app")
            .join("Contents")
            .join("Resources")
    } else {
        root.to_path_buf()
    }
}

/// Collapses `.` and `..` path components (the browser will not start from a
/// path that still contains `..`).
fn normalize(path: PathBuf) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            comp => out.push(comp.as_os_str()),
        }
    }
    out
}

/// Resolves a file inside the install directory.
pub async fn get_path(file: impl AsRef<Path>) -> Result<PathBuf> {
    let root = camoufox_path().await?;
    Ok(normalize(
        resources_dir_of(&root, host_os()).join(file.as_ref()),
    ))
}

/// The browser executable path, verifying it exists.
pub async fn launch_path() -> Result<PathBuf> {
    let path = get_path(launch_file(host_os())).await?;
    if !path.exists() {
        return Err(CamoufoxError::CamoufoxNotInstalled(format!(
            "mybrowser engine is not installed at {}. Run `mybrowser install`.",
            install_dir().display()
        )));
    }
    Ok(path)
}

/// Returns the path of the engine executable *without* triggering a download.
pub fn installed_launch_path() -> Result<PathBuf> {
    let path = normalize(resources_dir_of(&install_dir(), host_os()).join(launch_file(host_os())));
    if !path.is_file() {
        return Err(CamoufoxError::CamoufoxNotInstalled(format!(
            "mybrowser engine is not installed at {}. Run `mybrowser install`.",
            install_dir().display()
        )));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_install_dir_is_under_home() {
        let dir = install_dir();
        assert!(dir.ends_with("engine"));
    }

    #[test]
    fn normalized_mac_launch_path() {
        let clean = normalize(Path::new("Contents/Resources/../MacOS/mybrowser").to_path_buf());
        let names: Vec<_> = clean
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["Contents", "MacOS", "mybrowser"]);
    }

    #[test]
    fn mac_resources_live_in_app_bundle() {
        let dir = resources_dir_of(Path::new("/tmp/engine"), OsName::Mac);
        assert!(dir.ends_with("MyBrowser.app/Contents/Resources"));
    }
}
