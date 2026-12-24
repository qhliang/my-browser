//! Rebrand the downloaded engine so local process inspection only sees
//! `mybrowser` instead of the upstream launcher name (`camoucat` / `camoufox`).
//!
//! Only process-visible artefacts are renamed: the launch executable, its
//! wrapper script and the macOS `.app` bundle (plus helper executables).
//! Resource files are intentionally left untouched: the engine's autoconfig
//! pref points at `camoucat.cfg` inside `omni.ja`, and renaming that file makes
//! Camoucat hang during startup. Resources never show up in process listings.

use std::fs;
use std::path::Path;

use camoufox_core::error::{CamoufoxError, Result};
use camoufox_core::os::{host_os, OsName};

/// Upstream executable names and their replacements (lowercase).
const EXECUTABLE_ALIASES: &[(&str, &str)] = &[
    ("camoucat-bin", "mybrowser"),
    ("camoufox-bin", "mybrowser"),
    ("camoucat.exe", "mybrowser.exe"),
    ("camoufox.exe", "mybrowser.exe"),
];

fn is_elf(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && magic == *b"\x7fELF"
}

/// Removes the upstream wrapper/duplicate when the real binary
/// (`<name>-bin`) exists next to it.
///
/// Linux 159 archives ship both `camoucat` and `camoucat-bin` as identical
/// ELFs (older bundles had a shell wrapper instead). We launch the renamed
/// `-bin`, so the sibling `camoucat` file must not survive either: process
/// scanners look for executables named like the upstream browser.
fn drop_wrapper_scripts(root: &Path) {
    for alias in ["camoucat", "camoufox"] {
        let wrapper = root.join(alias);
        let binary = root.join(format!("{alias}-bin"));
        if !wrapper.is_file() || !binary.is_file() {
            continue;
        }
        if is_elf(&binary) {
            if let Err(error) = fs::remove_file(&wrapper) {
                tracing::warn!("could not remove duplicate {}: {error}", wrapper.display());
            }
        } else if is_elf(&wrapper) {
            // Unexpected layout where the real ELF lacks the `-bin` suffix.
            if let Err(error) = fs::remove_file(&binary) {
                tracing::warn!("could not remove wrapper {}: {error}", binary.display());
            }
        } else if let Err(error) = fs::remove_file(&wrapper) {
            tracing::warn!("could not remove wrapper {}: {error}", wrapper.display());
        }
    }
}

/// Renames the Linux / Windows launch executable to `mybrowser`.
fn rename_unix_windows_executables(root: &Path) -> Result<()> {
    if host_os() == OsName::Mac {
        return Ok(());
    }
    for (alias, brand) in EXECUTABLE_ALIASES {
        let source = root.join(alias);
        let target = root.join(brand);
        if source.is_file() && !target.exists() {
            fs::rename(&source, &target).map_err(|e| {
                CamoufoxError::Io(format!(
                    "rename {} -> {}: {e}",
                    source.display(),
                    target.display()
                ))
            })?;
        }
    }
    // Fallback for a layout whose real executable is plain `<alias>` (the
    // `-bin` sibling was not the real ELF).
    for alias in ["camoucat", "camoufox"] {
        let source = root.join(alias);
        let target = root.join("mybrowser");
        if source.is_file() && !target.exists() {
            fs::rename(&source, &target).map_err(|e| {
                CamoufoxError::Io(format!(
                    "rename {} -> {}: {e}",
                    source.display(),
                    target.display()
                ))
            })?;
        }
    }
    Ok(())
}

/// Renames the macOS app bundle, main executable and helper executables,
/// patches their `Info.plist` files and re-signs the bundle ad-hoc.
fn rebrand_macos_bundle(root: &Path) -> Result<()> {
    let old_app = root.join("Camoucat.app");
    let old_app_fallback = root.join("Camoufox.app");
    let source_app = if old_app.is_dir() {
        old_app
    } else if old_app_fallback.is_dir() {
        old_app_fallback
    } else {
        // Unexpected layout: leave it to `verify_launch_binary`.
        return Ok(());
    };
    let new_app = root.join("MyBrowser.app");
    if new_app.exists() {
        return Err(CamoufoxError::Io(format!(
            "rebrand collision: {} already exists",
            new_app.display()
        )));
    }
    fs::rename(&source_app, &new_app).map_err(|e| {
        CamoufoxError::Io(format!(
            "rename {} -> {}: {e}",
            source_app.display(),
            new_app.display()
        ))
    })?;

    // Main executable: Contents/MacOS/<alias> -> mybrowser.
    let macos_dir = new_app.join("Contents").join("MacOS");
    for alias in ["camoucat", "camoufox"] {
        let source = macos_dir.join(alias);
        let target = macos_dir.join("mybrowser");
        if source.is_file() && !target.exists() {
            fs::rename(&source, &target).map_err(|e| {
                CamoufoxError::Io(format!(
                    "rename {} -> {}: {e}",
                    source.display(),
                    target.display()
                ))
            })?;
        }
    }

    // Helper executables: "Camoucat GPU Helper" -> "MyBrowser GPU Helper".
    // Their bundle `Info.plist` names the executable, so patch it to match.
    for helper in [
        "gpu-helper.app",
        "media-plugin-helper.app",
        "plugin-container.app",
    ] {
        let helper_dir = macos_dir.join(helper);
        if !helper_dir.is_dir() {
            continue;
        }
        let helper_macos = helper_dir.join("Contents").join("MacOS");
        let Ok(entries) = fs::read_dir(&helper_macos) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !name.to_ascii_lowercase().contains("camoucat")
                && !name.to_ascii_lowercase().contains("camoufox")
            {
                continue;
            }
            let new_name = name
                .replace("Camoucat", "MyBrowser")
                .replace("Camoufox", "MyBrowser")
                .replace("camoucat", "mybrowser")
                .replace("camoufox", "mybrowser");
            let source = entry.path();
            let target = helper_macos.join(&new_name);
            if target.exists() {
                continue;
            }
            if let Err(error) = fs::rename(&source, &target) {
                tracing::warn!("could not rename helper {}: {error}", source.display());
                continue;
            }
            let plist = helper_dir.join("Contents").join("Info.plist");
            if let Ok(text) = fs::read_to_string(&plist) {
                let patched = text.replace(
                    &format!("<string>{name}</string>"),
                    &format!("<string>{new_name}</string>"),
                );
                if patched != text {
                    let _ = fs::write(&plist, patched);
                }
            }
        }
    }

    patch_main_plist(&new_app);
    resign_mac_bundle(&new_app);
    Ok(())
}

fn patch_main_plist(app: &Path) {
    let plist = app.join("Contents").join("Info.plist");
    let Ok(text) = fs::read_to_string(&plist) else {
        return;
    };
    let patched = text
        .replace(">camoucat<", ">mybrowser<")
        .replace(">camoufox<", ">mybrowser<")
        .replace(">Camoucat<", ">MyBrowser<")
        .replace(">Camoufox<", ">MyBrowser<");
    if patched != text {
        if let Err(error) = fs::write(&plist, patched) {
            tracing::warn!("could not patch {}: {error}", plist.display());
        }
    }
}

/// Renaming files inside a signed `.app` invalidates its code signature;
/// re-sign ad-hoc so the executable keeps launching on macOS.
fn resign_mac_bundle(app: &Path) {
    match std::process::Command::new("codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(app)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
    {
        Ok(status) if status.success() => tracing::info!("re-signed {}", app.display()),
        Ok(status) => tracing::warn!("codesign exited with {status} for {}", app.display()),
        Err(error) => tracing::warn!("codesign not available: {error}"),
    }
}

fn verify_launch_binary(root: &Path) -> Result<()> {
    let candidate = match host_os() {
        OsName::Lin => root.join("mybrowser"),
        OsName::Win => root.join("mybrowser.exe"),
        OsName::Mac => root
            .join("MyBrowser.app")
            .join("Contents")
            .join("MacOS")
            .join("mybrowser"),
    };
    if candidate.is_file() {
        return Ok(());
    }
    Err(CamoufoxError::Io(format!(
        "engine executable missing after rename: {} (unexpected archive layout)",
        candidate.display()
    )))
}

/// Makes process-visible engine names brand-neutral. Safe to call on a fresh
/// staging directory only.
pub fn rebrand_engine_tree(root: &Path) -> Result<()> {
    if !root.is_dir() {
        return Err(CamoufoxError::Io(format!(
            "engine staging directory is missing: {}",
            root.display()
        )));
    }
    match host_os() {
        OsName::Mac => rebrand_macos_bundle(root)?,
        _ => {
            drop_wrapper_scripts(root);
            rename_unix_windows_executables(root)?;
        }
    }
    verify_launch_binary(root)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_is_removed_and_elf_renamed_config_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("camoucat"),
            "#!/bin/sh\nexec camoucat-bin \"$@\"\n",
        )
        .unwrap();
        fs::write(root.join("camoucat-bin"), b"\x7fELFbinary").unwrap();
        // Resource files must keep their upstream names (autoconfig depends
        // on camoucat.cfg).
        fs::write(root.join("camoucat.cfg"), "pref('x', true);").unwrap();
        fs::create_dir(root.join("addons")).unwrap();
        fs::write(root.join("addons").join("camoucat-seed"), "seed").unwrap();
        #[cfg(target_os = "macos")]
        {
            let app = root.join("Camoucat.app/Contents/MacOS");
            fs::create_dir_all(&app).unwrap();
            fs::write(app.join("camoucat"), b"\x7fELFmac").unwrap();
            fs::write(
                root.join("Camoucat.app/Contents/Info.plist"),
                "<plist><string>camoucat</string></plist>",
            )
            .unwrap();
        }

        rebrand_engine_tree(root).unwrap();

        if cfg!(target_os = "macos") {
            assert!(root
                .join("MyBrowser.app/Contents/MacOS/mybrowser")
                .is_file());
            assert!(!root.join("Camoucat.app").exists());
            let plist = fs::read_to_string(root.join("MyBrowser.app/Contents/Info.plist")).unwrap();
            assert!(plist.contains("<string>mybrowser</string>"));
        } else {
            assert!(root.join("mybrowser").is_file());
            assert_eq!(fs::read(root.join("mybrowser")).unwrap(), b"\x7fELFbinary");
            assert!(!root.join("camoucat-bin").exists());
            assert!(!root.join("camoucat").exists());
        }
        assert!(root.join("camoucat.cfg").is_file());
        assert!(root.join("addons").join("camoucat-seed").is_file());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn duplicate_elf_sibling_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("camoucat"), b"\x7fELFsame").unwrap();
        fs::write(root.join("camoucat-bin"), b"\x7fELFsame").unwrap();
        fs::write(root.join("camoucat.cfg"), "pref('x', true);").unwrap();

        rebrand_engine_tree(root).unwrap();

        assert!(root.join("mybrowser").is_file());
        assert!(!root.join("camoucat").exists());
        assert!(!root.join("camoucat-bin").exists());
        assert!(root.join("camoucat.cfg").is_file());
    }
}
