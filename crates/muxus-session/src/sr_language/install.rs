//! The srpls program on disk (`server/src/sr-language/install.ts`): where a release is kept,
//! which releases are there, and the download that keeps a program only when its SHA-256 is
//! the one Muxus was built with.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use muxus_core::collate::locale_compare;
use muxus_core::sr_language::{SrDownloadProgress, SrDownloadWhat};
use regex::Regex;
use sha2::Digest as _;

use super::http::SrHttp;
use super::release::{SRPLS_VERSION, SrplsAsset, srpls_asset};
use super::{SrError, TIMED_OUT, staging_suffix};

/// A folder of one srpls release, named after it.
static RELEASE_FOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)?$").expect("a valid pattern")
});

/// The program is about 8 MB: this allows for a slow line.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PROGRESS_EVERY: Duration = Duration::from_millis(200);

/// Where the program of a release is kept: one folder per release.
pub fn srpls_binary_path(directory: &Path, asset: Option<&SrplsAsset>, version: &str) -> PathBuf {
    let name = if asset.is_some_and(|asset| asset.name.ends_with(".exe")) {
        "srpls.exe"
    } else {
        "srpls"
    };
    directory.join(version).join(name)
}

/// [`srpls_binary_path`] of the pinned release for this computer.
pub fn pinned_srpls_binary_path(directory: &Path) -> PathBuf {
    srpls_binary_path(directory, srpls_asset().as_ref(), SRPLS_VERSION)
}

fn compare_releases(left: &str, right: &str) -> std::cmp::Ordering {
    let numbers = |version: &str| -> Vec<u64> {
        version
            .split(['-', '+'])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|part| part.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (numbers(left), numbers(right));
    for index in 0..3 {
        let (a, b) = (
            a.get(index).copied().unwrap_or(0),
            b.get(index).copied().unwrap_or(0),
        );
        if a != b {
            return a.cmp(&b);
        }
    }
    locale_compare(left, right)
}

async fn release_folders(directory: &Path) -> Vec<String> {
    let Ok(mut entries) = tokio::fs::read_dir(directory).await else {
        return Vec::new();
    };
    let mut folders = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if RELEASE_FOLDER.is_match(&name) && entry.file_type().await.is_ok_and(|kind| kind.is_dir())
        {
            folders.push(name);
        }
    }
    folders
}

/// The srpls releases in `directory` that hold a program, newest first.
pub async fn installed_srpls_versions(directory: &Path, asset: Option<&SrplsAsset>) -> Vec<String> {
    let mut installed = Vec::new();
    for version in release_folders(directory).await {
        if srpls_installed(&srpls_binary_path(directory, asset, &version)).await {
            installed.push(version);
        }
    }
    installed.sort_by(|left, right| compare_releases(right, left));
    installed
}

/// Remove every srpls release in `directory` but `keep`: an update of Muxus leaves the release
/// before it behind. A folder that cannot be removed yet, such as a program Windows still
/// runs, stays for the next time. Resolves to the releases removed.
pub async fn remove_other_srpls_versions(directory: &Path, keep: &str) -> Vec<String> {
    let mut removed = Vec::new();
    for version in release_folders(directory).await {
        if version == keep {
            continue;
        }
        let folder = directory.join(&version);
        // As `rm` with `maxRetries: 3, retryDelay: 200`: a busy folder gets a moment.
        for attempt in 0..=3u32 {
            match tokio::fs::remove_dir_all(&folder).await {
                Ok(()) => {
                    removed.push(version);
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    removed.push(version);
                    break;
                }
                // Tried again after the next update or start.
                Err(_) if attempt == 3 => {}
                Err(_) => tokio::time::sleep(Duration::from_millis(200) * (attempt + 1)).await,
            }
        }
    }
    removed
}

pub async fn srpls_installed(binary: &Path) -> bool {
    tokio::fs::metadata(binary)
        .await
        .is_ok_and(|metadata| metadata.is_file())
}

/// Download the srpls release for this computer (`asset`) and keep it only when its SHA-256 is
/// the one Muxus was built with.
pub async fn install_srpls(
    binary: &Path,
    asset: Option<&SrplsAsset>,
    http: &dyn SrHttp,
    on_progress: &(dyn Fn(SrDownloadProgress) + Send + Sync),
) -> Result<(), SrError> {
    let Some(asset) = asset else {
        return Err(SrError::new("srpls has no build for this computer."));
    };
    let (bytes, received, total) =
        tokio::time::timeout(DOWNLOAD_TIMEOUT, download(asset, http, on_progress))
            .await
            .map_err(|_| SrError::new(TIMED_OUT))??;
    let digest = hex(&sha2::Sha256::digest(&bytes));
    if digest != asset.sha256 {
        return Err(SrError::new(format!(
            "The downloaded {} is not the release Muxus expects (SHA-256 {digest}).",
            asset.name
        )));
    }
    if let Some(folder) = binary.parent() {
        tokio::fs::create_dir_all(folder).await?;
    }
    let staging = PathBuf::from(format!("{}.{}.part", binary.display(), staging_suffix()));
    let written = write_program(&staging, binary, bytes).await;
    let _ = tokio::fs::remove_file(&staging).await;
    written?;
    on_progress(progress(received, total));
    Ok(())
}

fn progress(received: u64, total: Option<u64>) -> SrDownloadProgress {
    SrDownloadProgress {
        what: SrDownloadWhat::Server,
        version: None,
        received,
        total,
    }
}

async fn download(
    asset: &SrplsAsset,
    http: &dyn SrHttp,
    on_progress: &(dyn Fn(SrDownloadProgress) + Send + Sync),
) -> Result<(Vec<u8>, u64, Option<u64>), SrError> {
    let mut response = http.get(&asset.url, None).await?;
    if !response.ok() {
        return Err(SrError::new(format!(
            "GitHub answered {} for {}.",
            response.status, asset.name
        )));
    }
    let total = response.content_length.filter(|total| *total > 0);
    let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(64 * 1024 * 1024) as usize);
    let mut last_report: Option<Instant> = None;
    while let Some(piece) = response.body.next().await? {
        bytes.extend_from_slice(&piece);
        if last_report.is_none_or(|at| at.elapsed() > PROGRESS_EVERY) {
            last_report = Some(Instant::now());
            on_progress(progress(bytes.len() as u64, total));
        }
    }
    let received = bytes.len() as u64;
    Ok((bytes, received, total))
}

/// Written beside its place and renamed in one step, so a program is never run half there.
async fn write_program(staging: &Path, binary: &Path, bytes: Vec<u8>) -> Result<(), SrError> {
    tokio::fs::write(staging, bytes).await?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        tokio::fs::set_permissions(staging, std::fs::Permissions::from_mode(0o755)).await?;
    }
    tokio::fs::rename(staging, binary).await?;
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_releases_by_their_numbers() {
        let mut releases = vec!["0.1.8", "0.1.10", "0.2.0-rc.1", "0.1.9", "1.0.0"];
        releases.sort_by(|left, right| compare_releases(left, right));
        assert_eq!(
            releases,
            ["0.1.8", "0.1.9", "0.1.10", "0.2.0-rc.1", "1.0.0"]
        );
        assert!(RELEASE_FOLDER.is_match("0.2.0-rc.1"));
        assert!(RELEASE_FOLDER.is_match("0.1.8+build.5"));
        assert!(!RELEASE_FOLDER.is_match("notes"));
        assert!(!RELEASE_FOLDER.is_match("0.1"));
    }

    #[test]
    fn the_program_of_windows_is_an_exe() {
        let asset = |name: &str| SrplsAsset {
            name: name.into(),
            url: String::new(),
            sha256: String::new(),
        };
        let directory = Path::new("data");
        assert_eq!(
            srpls_binary_path(directory, Some(&asset("srpls-windows-amd64.exe")), "0.1.8"),
            directory.join("0.1.8").join("srpls.exe")
        );
        assert_eq!(
            srpls_binary_path(directory, Some(&asset("srpls-linux-amd64")), "0.1.8"),
            directory.join("0.1.8").join("srpls")
        );
        assert_eq!(
            srpls_binary_path(directory, None, "0.1.8"),
            directory.join("0.1.8").join("srpls")
        );
    }
}
