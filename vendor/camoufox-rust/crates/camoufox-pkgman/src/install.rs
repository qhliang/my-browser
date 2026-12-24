//! Browser download, extraction and installation.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::time::SystemTime;

use camoufox_core::error::{CamoufoxError, Result};
use camoufox_core::os::{host_os, OsName};
use futures_util::StreamExt;
use indicatif::{ProgressBar, ProgressStyle};

use crate::brand::rebrand_engine_tree;
use crate::github::{github_authorization_headers, GitHubDownloader};
use crate::paths::{install_dir, platform_arch};
use crate::version::{CamoufoxVersion, Constraints};

/// Whether a failed HTTP status is worth retrying (server-side or rate
/// limiting); other 4xx answers (404, 403…) will not change on retry.
pub(crate) fn is_retryable_status(status: reqwest::StatusCode) -> bool {
    status.is_server_error()
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
}

/// Downloads `url` with retries and a progress bar.
///
/// With a `sink`, the body is streamed straight into it and the returned
/// buffer is **empty** (nothing is held in memory). Without one, the body
/// is returned. Network errors and retryable statuses (5xx, 408, 429) are
/// retried up to `retries` attempts in total; other statuses fail at once.
pub async fn webdl(
    url: &str,
    desc: &str,
    show_progress: bool,
    mut sink: Option<&mut (dyn Write + Send)>,
    retries: u32,
) -> Result<Vec<u8>> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("camoufox-rust/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| CamoufoxError::Http(e.to_string()))?;

    let retries = retries.max(1);
    let mut attempts = 0;
    let response = loop {
        let mut request = client.get(url);
        for (key, value) in github_authorization_headers(url) {
            request = request.header(&key, &value);
        }
        attempts += 1;
        match request.send().await {
            Ok(response) if response.status().is_success() => break response,
            Ok(response) => {
                let status = response.status();
                if !is_retryable_status(status) || attempts >= retries {
                    return Err(CamoufoxError::Download(format!(
                        "Failed to download from {url} (status {status})"
                    )));
                }
                tracing::warn!("download retrying ({attempts}/{retries})...: status {status}");
            }
            Err(e) => {
                if attempts >= retries {
                    return Err(CamoufoxError::Download(format!(
                        "Failed to download from {url}: {e}"
                    )));
                }
                tracing::warn!("download retrying ({attempts}/{retries})...: {e}");
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    };

    let total_size = response.content_length().unwrap_or(0);
    let progress = if show_progress && total_size > 0 {
        let bar = ProgressBar::new(total_size);
        bar.set_style(
            ProgressStyle::with_template(
                "{msg} [{bar:40}] {percent}% | ETA: {eta_precise} | {bytes}/{total_bytes}",
            )
            .unwrap()
            .progress_chars("=>-"),
        );
        bar.set_message(desc.to_string());
        Some(bar)
    } else {
        None
    };

    let mut buffer: Vec<u8> = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| CamoufoxError::Download(format!("stream error: {e}")))?;
        match sink.as_deref_mut() {
            Some(sink) => sink
                .write_all(&chunk)
                .map_err(|e| CamoufoxError::Io(e.to_string()))?,
            None => buffer.extend_from_slice(&chunk),
        }
        if let Some(bar) = &progress {
            bar.inc(chunk.len() as u64);
        }
    }
    if let Some(sink) = sink {
        sink.flush().map_err(|e| CamoufoxError::Io(e.to_string()))?;
    }
    if let Some(bar) = &progress {
        bar.finish();
    }
    Ok(buffer)
}

/// Extracts a zip archive into `dest`.
pub fn extract_zip(zip_file: &[u8], dest: &Path) -> Result<()> {
    extract_zip_reader(std::io::Cursor::new(zip_file), dest)
}

/// Extracts a zip archive file into `dest` without loading it into memory.
pub fn extract_zip_file(zip_path: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| CamoufoxError::Io(format!("open {}: {e}", zip_path.display())))?;
    extract_zip_reader(std::io::BufReader::new(file), dest)
}

fn extract_zip_reader<R: std::io::Read + std::io::Seek>(reader: R, dest: &Path) -> Result<()> {
    let mut archive =
        zip::ZipArchive::new(reader).map_err(|e| CamoufoxError::Zip(e.to_string()))?;
    archive
        .extract(dest)
        .map_err(|e| CamoufoxError::Zip(e.to_string()))?;
    Ok(())
}

/// Downloads and installs the Camoufox browser from GitHub releases.
pub struct CamoufoxFetcher;

impl Default for CamoufoxFetcher {
    fn default() -> Self {
        Self::new()
    }
}

/// Size of each ranged chunk (bytes) and default concurrency for the
/// multi-connection downloader below.
const CHUNK_BYTES: u64 = 4 * 1024 * 1024;
const DOWNLOAD_CONCURRENCY: usize = 16;

/// Downloads a large release asset using parallel HTTP range requests.
///
/// GitHub's release CDN throttles a single connection heavily; 16–24 ranged
/// connections turn a multi-hour engine download into minutes. Falls back to
/// the plain streaming [`webdl`] when the server does not advertise ranges.
pub async fn download_parallel(url: &str, dest: &Path, show_progress: bool) -> Result<()> {
    use futures_util::StreamExt;
    use tokio::io::{AsyncSeekExt, AsyncWriteExt};

    // HTTP/1.1 + no idle pooling: GitHub's HTTP/2 edge occasionally resets
    // multiplexed range requests under load ("error sending request").
    let client = reqwest::Client::builder()
        .user_agent(concat!("camoufox-rust/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(240))
        .http1_only()
        .pool_max_idle_per_host(0)
        .build()
        .map_err(|e| CamoufoxError::Http(e.to_string()))?;

    // Probe: `Range: bytes=0-0` → `Content-Range: bytes 0-0/<total>`.
    let probe = client
        .get(url)
        .header(reqwest::header::RANGE, "bytes=0-0")
        .send()
        .await
        .map_err(|e| CamoufoxError::Download(format!("probe {url}: {e}")))?;
    let total = if probe.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        probe
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .and_then(|v| v.trim().parse::<u64>().ok())
    } else {
        None
    };

    let Some(total) = total.filter(|n| *n > CHUNK_BYTES) else {
        let mut file = std::fs::File::create(dest).map_err(|e| CamoufoxError::Io(e.to_string()))?;
        webdl(
            url,
            "Downloading mybrowser engine...",
            show_progress,
            Some(&mut file),
            5,
        )
        .await?;
        return Ok(());
    };

    let chunks: Vec<(u64, u64)> = (0..total)
        .step_by(CHUNK_BYTES as usize)
        .map(|start| (start, (start + CHUNK_BYTES - 1).min(total - 1)))
        .collect();
    // Create/truncate once; each chunk task opens its OWN handle below.
    // (`File::try_clone` shares the file offset on Unix, so concurrent
    // seek+write through clones corrupts the archive.)
    {
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(dest)
            .await
            .map_err(|e| CamoufoxError::Io(e.to_string()))?;
        file.set_len(total)
            .await
            .map_err(|e| CamoufoxError::Io(e.to_string()))?;
    }
    let started = SystemTime::now();
    let done_bytes = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let total_chunks = chunks.len();
    tracing::info!(
        "downloading mybrowser engine: {:.1} MB in {} chunks",
        total as f64 / 1_048_576.0,
        total_chunks
    );

    let mut tasks =
        futures_util::stream::iter(chunks.into_iter().enumerate().map(|(index, (start, end))| {
            let client = client.clone();
            let url = url.to_string();
            let dest = dest.to_path_buf();
            let done_bytes = done_bytes.clone();
            async move {
                let expect = end - start + 1;
                let mut last_error = String::new();
                for attempt in 1..=10u32 {
                    let result: Result<()> = async {
                        let response = client
                            .get(&url)
                            .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                            .send()
                            .await
                            .map_err(|e| CamoufoxError::Download(format!("chunk {index}: {e}")))?;
                        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                            return Err(CamoufoxError::Download(format!(
                                "chunk {index}: expected 206, got {}",
                                response.status()
                            )));
                        }
                        let mut out = tokio::fs::OpenOptions::new()
                            .write(true)
                            .open(&dest)
                            .await
                            .map_err(|e| CamoufoxError::Io(e.to_string()))?;
                        out.seek(std::io::SeekFrom::Start(start))
                            .await
                            .map_err(|e| CamoufoxError::Io(e.to_string()))?;
                        let mut written = 0u64;
                        let mut body = response.bytes_stream();
                        while let Some(chunk) = body.next().await {
                            let bytes = chunk.map_err(|e| {
                                CamoufoxError::Download(format!("chunk {index}: {e}"))
                            })?;
                            out.write_all(&bytes)
                                .await
                                .map_err(|e| CamoufoxError::Io(e.to_string()))?;
                            written += bytes.len() as u64;
                        }
                        out.flush()
                            .await
                            .map_err(|e| CamoufoxError::Io(e.to_string()))?;
                        if written != expect {
                            return Err(CamoufoxError::Download(format!(
                                "chunk {index}: short read ({written}/{expect})"
                            )));
                        }
                        Ok(())
                    }
                    .await;
                    match result {
                        Ok(()) => {
                            done_bytes.fetch_add(expect, std::sync::atomic::Ordering::Relaxed);
                            return Ok::<(), CamoufoxError>(());
                        }
                        Err(error) => {
                            last_error = error.to_string();
                            tracing::warn!(
                                "chunk {index} attempt {attempt}/8 failed: {last_error}"
                            );
                            if attempt < 8 {
                                tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
                            }
                        }
                    }
                }
                Err(CamoufoxError::Download(format!(
                    "chunk {index} failed after 8 attempts: {last_error}"
                )))
            }
        }))
        .buffer_unordered(DOWNLOAD_CONCURRENCY);

    while let Some(result) = tasks.next().await {
        result?;
    }
    tracing::info!(
        "engine archive downloaded in {:.1}s",
        started.elapsed().unwrap_or_default().as_secs_f64()
    );
    Ok(())
}

impl CamoufoxFetcher {
    /// The upstream browser repository (Camoucat, formerly Camoufox).
    pub const REPO: &'static str = "daijro/camoucat";

    /// Env var forcing a specific upstream release tag, e.g. `159.0-beta.52`.
    pub const VERSION_ENV: &'static str = "MYBROWSER_ENGINE_VERSION";
    /// Env var prefixing GitHub download URLs (e.g. `https://ghfast.top/`).
    pub const MIRROR_ENV: &'static str = "MYBROWSER_GH_PROXY";
    /// Env var pointing at a pre-downloaded engine archive (offline install).
    pub const ZIP_ENV: &'static str = "MYBROWSER_ENGINE_ZIP";

    /// Creates a fetcher for the current platform.
    pub fn new() -> Self {
        Self
    }

    /// Finds the latest supported release asset for the current platform.
    ///
    /// Accepts both the current `camoucat-*` and the legacy `camoufox-*`
    /// asset names. By default only non-prerelease releases are considered;
    /// set `MYBROWSER_ENGINE_VERSION` to pin an exact release tag (including
    /// prereleases, e.g. `159.0-beta.52`).
    pub async fn latest_asset(&self) -> Result<(CamoufoxVersion, String)> {
        let os = host_os();
        let arch = platform_arch()?;
        let pattern = regex::Regex::new(&format!(
            "(?:camoucat|camoufox)-(.+)-(.+)-{}\\.{}\\.zip",
            os.as_str(),
            arch
        ))
        .map_err(|e| CamoufoxError::Io(e.to_string()))?;

        let pinned = std::env::var(Self::VERSION_ENV)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty());
        let mut downloader = GitHubDownloader::new(Self::REPO);
        if let Some(tag) = &pinned {
            downloader = downloader.with_options(true, Some(tag.clone()));
        }
        let asset = downloader
            .get_asset(
                |asset| {
                    let captures = pattern.captures(&asset.name)?;
                    let version = CamoufoxVersion::new(
                        captures.get(2)?.as_str().to_string(),
                        Some(captures.get(1)?.as_str().to_string()),
                    );
                    if !version.is_supported() {
                        return None;
                    }
                    Some((version, asset.browser_download_url.clone()))
                },
                5,
            )
            .await
            .map_err(|e| match e {
                CamoufoxError::MissingRelease(msg) => CamoufoxError::MissingRelease(format!(
                    "No matching mybrowser engine release found for {os} {arch} in the supported range: ({}). \
                     Please update the library. ({msg})",
                    Constraints::as_range()
                )),
                other => other,
            })?;
        Ok((asset.version, asset.url))
    }

    /// Removes the install directory when present.
    pub fn cleanup() -> Result<bool> {
        let dir = install_dir();
        if dir.exists() {
            std::fs::remove_dir_all(&dir).map_err(|e| {
                CamoufoxError::Io(format!("could not remove {}: {e}", dir.display()))
            })?;
            return Ok(true);
        }
        Ok(false)
    }

    /// Downloads and installs the browser, writing `version.json`.
    ///
    /// The release is downloaded and extracted into a staging directory next
    /// to the install directory and only swapped in once it is complete, so
    /// a failed or interrupted download leaves the current install (if any)
    /// untouched. Addons and the GeoIP database are carried over.
    pub async fn install(&self) -> Result<()> {
        let local_zip = std::env::var(Self::ZIP_ENV)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let (version, url) = match &local_zip {
            Some(path) => (version_from_zip_name(path)?, None),
            None => {
                let (version, url) = self.latest_asset().await?;
                (version, Some(apply_mirror(&url)))
            }
        };
        let install_dir = install_dir();
        let parent = install_dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        std::fs::create_dir_all(&parent)?;

        // Same filesystem as the install dir, so the final swap is a rename.
        let staging = tempfile::Builder::new()
            .prefix(".mybrowser-staging-")
            .tempdir_in(&parent)
            .map_err(|e| CamoufoxError::Io(e.to_string()))?;
        let zip_path = staging.path().join("engine.zip");
        let new_dir = staging.path().join("browser");
        std::fs::create_dir_all(&new_dir)?;

        match (&local_zip, &url) {
            (Some(path), _) => {
                std::fs::copy(path, &zip_path)
                    .map_err(|e| CamoufoxError::Io(format!("copy {}: {e}", path.display())))?;
                tracing::info!("using local engine archive {}", path.display());
            }
            (None, Some(url)) => {
                if let Err(error) = download_parallel(url, &zip_path, true).await {
                    tracing::warn!("parallel download failed ({error}); falling back to single-stream download");
                    let mut file = std::fs::File::create(&zip_path)
                        .map_err(|e| CamoufoxError::Io(e.to_string()))?;
                    webdl(
                        url,
                        "Downloading mybrowser engine...",
                        true,
                        Some(&mut file),
                        5,
                    )
                    .await?;
                }
            }
            _ => unreachable!(),
        }
        drop(local_zip);

        extract_zip_file(&zip_path, &new_dir)?;
        std::fs::remove_file(&zip_path).ok();
        // Requirement: no process-listing-visible `camoufox`/`camoucat` names.
        rebrand_engine_tree(&new_dir)?;
        let version_json = serde_json::json!({
            "version": version.version,
            "release": version.release,
        });
        std::fs::write(
            new_dir.join("version.json"),
            serde_json::to_string_pretty(&version_json)?,
        )?;
        if host_os() != OsName::Win {
            make_executable(&new_dir)?;
        }

        swap_into_place(&new_dir, &install_dir, staging.path())?;
        tracing::info!("mybrowser engine successfully installed.");
        Ok(())
    }
}

/// Prefixes a GitHub download URL with `MYBROWSER_GH_PROXY` when set.
fn apply_mirror(url: &str) -> String {
    match std::env::var(CamoufoxFetcher::MIRROR_ENV) {
        Ok(prefix) if !prefix.trim().is_empty() => {
            format!("{}/{}", prefix.trim().trim_end_matches('/'), url)
        }
        _ => url.to_string(),
    }
}

/// Extracts the engine version from a release archive name.
pub fn version_from_zip_name(path: &Path) -> Result<CamoufoxVersion> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let pattern = regex::Regex::new("(?:camoucat|camoufox)-(.+)-(.+)-[a-z]+\\.[a-z0-9_]+\\.zip")
        .map_err(|e| CamoufoxError::Io(e.to_string()))?;
    if let Some(captures) = pattern.captures(name) {
        return Ok(CamoufoxVersion::new(
            captures
                .get(2)
                .map(|m| m.as_str())
                .unwrap_or("beta.48")
                .to_string(),
            Some(
                captures
                    .get(1)
                    .map(|m| m.as_str())
                    .unwrap_or("159.0")
                    .to_string(),
            ),
        ));
    }
    // `MYBROWSER_ENGINE_VERSION=159.0-beta.52` style fallback.
    if let Ok(pinned) = std::env::var(CamoufoxFetcher::VERSION_ENV) {
        let pinned = pinned.trim().trim_start_matches('v');
        if let Some((version, release)) = pinned.split_once("-beta") {
            return Ok(CamoufoxVersion::new(
                format!("beta{release}"),
                Some(version.to_string()),
            ));
        }
        if !pinned.is_empty() {
            return Ok(CamoufoxVersion::new(pinned.to_string(), None));
        }
    }
    Err(CamoufoxError::Io(format!(
        "cannot determine engine version from archive name '{name}'; \
         set {} to the release tag (e.g. 159.0-beta.52)",
        CamoufoxFetcher::VERSION_ENV
    )))
}

/// Entries of an existing install that survive a browser update.
fn is_preserved_entry(name: &str) -> bool {
    name == "addons" || name.ends_with(".mmdb")
}

/// Replaces `install_dir` with the fully prepared `new_dir`.
///
/// The old install is first renamed aside (inside `scratch`); if moving the
/// new one into place fails, it is renamed back. Preserved entries
/// (addons, GeoIP database) move from the old install into the new one.
pub(crate) fn swap_into_place(new_dir: &Path, install_dir: &Path, scratch: &Path) -> Result<()> {
    let io = |what: &str, e: std::io::Error| CamoufoxError::Io(format!("{what}: {e}"));
    let old_dir = scratch.join("previous");
    let had_old = install_dir.exists();
    if had_old {
        std::fs::rename(install_dir, &old_dir).map_err(|e| io("move old install aside", e))?;
    }
    if let Err(e) = std::fs::rename(new_dir, install_dir) {
        if had_old {
            let _ = std::fs::rename(&old_dir, install_dir);
        }
        return Err(io("move new install into place", e));
    }
    if had_old {
        if let Ok(entries) = std::fs::read_dir(&old_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let target = install_dir.join(name.as_ref());
                if is_preserved_entry(&name) && !target.exists() {
                    if let Err(e) = std::fs::rename(entry.path(), &target) {
                        tracing::warn!("could not carry over {name}: {e}");
                    }
                }
            }
        }
        // The rest of the old install goes away with the staging dir.
    }
    Ok(())
}

/// `chmod -R 755` equivalent (POSIX only).
#[cfg(unix)]
fn make_executable(dir: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    for entry in walkdir::WalkDir::new(dir) {
        let entry = entry.map_err(|e| CamoufoxError::Io(e.to_string()))?;
        let path: PathBuf = entry.path().to_path_buf();
        let mut perms = std::fs::metadata(&path)
            .map_err(|e| CamoufoxError::Io(e.to_string()))?
            .permissions();
        perms.set_mode(perms.mode() | 0o755);
        std::fs::set_permissions(&path, perms).map_err(|e| CamoufoxError::Io(e.to_string()))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn make_executable(_dir: &Path) -> Result<()> {
    Ok(())
}

/// Installs the browser and returns the install directory.
pub async fn install() -> Result<PathBuf> {
    CamoufoxFetcher::new().install().await?;
    Ok(install_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_pattern_matches() {
        let pattern = regex::Regex::new("camoufox-(.+)-(.+)-lin\\.x86_64\\.zip").unwrap();
        let captures = pattern
            .captures("camoufox-132.0-0.9.9-lin.x86_64.zip")
            .unwrap();
        assert_eq!(captures.get(1).unwrap().as_str(), "132.0");
        assert_eq!(captures.get(2).unwrap().as_str(), "0.9.9");
        assert!(pattern
            .captures("camoufox-132.0-0.9.9-win.x86_64.zip")
            .is_none());
    }

    #[test]
    fn only_server_side_statuses_are_retried() {
        use reqwest::StatusCode;
        assert!(is_retryable_status(StatusCode::BAD_GATEWAY));
        assert!(is_retryable_status(StatusCode::TOO_MANY_REQUESTS));
        assert!(!is_retryable_status(StatusCode::NOT_FOUND));
        assert!(!is_retryable_status(StatusCode::FORBIDDEN));
    }

    #[test]
    fn swap_replaces_install_and_keeps_addons_and_geoip() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("camoufox");
        std::fs::create_dir_all(install.join("addons/UBO")).unwrap();
        std::fs::write(install.join("camoufox-bin"), "old").unwrap();
        std::fs::write(install.join("GeoLite2-City.mmdb"), "db").unwrap();

        let scratch = tempfile::tempdir_in(root.path()).unwrap();
        let new_dir = scratch.path().join("browser");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("camoufox-bin"), "new").unwrap();

        swap_into_place(&new_dir, &install, scratch.path()).unwrap();
        assert_eq!(
            std::fs::read_to_string(install.join("camoufox-bin")).unwrap(),
            "new"
        );
        assert!(install.join("addons/UBO").is_dir());
        assert_eq!(
            std::fs::read_to_string(install.join("GeoLite2-City.mmdb")).unwrap(),
            "db"
        );
        drop(scratch);
        assert!(install.is_dir());
    }

    #[test]
    fn swap_into_empty_location() {
        let root = tempfile::tempdir().unwrap();
        let install = root.path().join("camoufox");
        let scratch = tempfile::tempdir_in(root.path()).unwrap();
        let new_dir = scratch.path().join("browser");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("version.json"), "{}").unwrap();
        swap_into_place(&new_dir, &install, scratch.path()).unwrap();
        assert!(install.join("version.json").is_file());
    }

    #[test]
    fn extract_zip_file_matches_in_memory_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut buffer);
        writer
            .start_file("a/b.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"hi").unwrap();
        writer.finish().unwrap();
        let zip_path = dir.path().join("x.zip");
        std::fs::write(&zip_path, buffer.get_ref()).unwrap();
        let out = dir.path().join("out");
        extract_zip_file(&zip_path, &out).unwrap();
        assert_eq!(std::fs::read_to_string(out.join("a/b.txt")).unwrap(), "hi");
    }

    #[test]
    fn extract_zip_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        std::fs::create_dir_all(&out).unwrap();

        let mut buffer = std::io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut buffer);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("hello.txt", options).unwrap();
        writer.write_all(b"hello").unwrap();
        writer.finish().unwrap();

        extract_zip(buffer.get_ref(), &out).unwrap();
        assert_eq!(
            std::fs::read_to_string(out.join("hello.txt")).unwrap(),
            "hello"
        );
    }

    #[tokio::test]
    async fn parallel_download_reassembles_ranges_without_corruption() {
        let total = CHUNK_BYTES as usize + 12_345;
        let data: Vec<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = std::sync::Arc::new(data.clone());
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let data = shared.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        let n = socket.read(&mut chunk).await.unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        request.extend_from_slice(&chunk[..n]);
                        if request.windows(4).any(|window| window == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&request);
                    let range = text.lines().find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("range: bytes=")
                            .map(|value| value.trim().to_string())
                    });
                    let (start, end) = range
                        .and_then(|value| {
                            let (start, end) = value.split_once('-')?;
                            Some((start.parse::<usize>().ok()?, end.parse::<usize>().ok()?))
                        })
                        .unwrap_or((0, data.len() - 1));
                    let end = end.min(data.len() - 1);
                    let body = &data[start..=end];
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len(),
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("download.bin");
        download_parallel(&format!("http://{addr}/engine.zip"), &dest, false)
            .await
            .unwrap();
        let downloaded = std::fs::read(&dest).unwrap();
        assert_eq!(downloaded.len(), data.len());
        assert!(downloaded == data, "downloaded bytes differ from source");
        server.abort();
    }
}
