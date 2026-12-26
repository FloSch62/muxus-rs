//! YANG models of SR OS and SR Linux, from Nokia's public repositories: one tag per release
//! (`server/src/sr-language/models.ts`). They are kept where srpls looks for them, in ~/.srpls,
//! which the VS Code extension uses too, so models either of them downloaded serve both.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use muxus_core::collate::locale_compare;
use muxus_core::sr_language::{SrDownloadProgress, SrDownloadWhat, SrLanguageId};
use regex::Regex;

use super::http::{ByteSource, SrHttp};
use super::tar::{ExtractOptions, extract_tar_gz};
use super::{Promise, SrError, TIMED_OUT, promise, staging_suffix};

struct ModelSource {
    repo: &'static str,
    /// The folder of a release is this prefix and its version.
    prefix: &'static str,
    version_of_tag: fn(&str) -> Option<String>,
}

static SROS_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^sros_([0-9]+\.[0-9]+\.r[0-9]+)$").expect("a valid pattern"));
static SRLINUX_TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^v([0-9]+\.[0-9]+(?:\.[0-9]+)?)$").expect("a valid pattern"));
static VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^([0-9]+)\.([0-9]+)(?:\.R?([0-9]+))?$").expect("a valid pattern")
});

fn source(language: SrLanguageId) -> ModelSource {
    match language {
        SrLanguageId::Sros => ModelSource {
            repo: "nokia/7x50_YangModels",
            prefix: "latest_sros_",
            version_of_tag: |tag| Some(SROS_TAG.captures(tag)?[1].to_uppercase()),
        },
        SrLanguageId::Srlinux => ModelSource {
            repo: "nokia/srlinux-yang-models",
            prefix: "srlinux_",
            version_of_tag: |tag| Some(SRLINUX_TAG.captures(tag)?[1].to_string()),
        },
    }
}

/// Unpacked SR OS models are about 85 MB: anything far past that is not a model archive.
const MAX_UNPACKED_BYTES: u64 = 1024 * 1024 * 1024;
const TAGS_FRESH_MS: f64 = 12.0 * 60.0 * 60.0 * 1000.0;
const TAGS_TIMEOUT: Duration = Duration::from_secs(15);
/// SR OS models are about 6 MB to download: this allows for a slow line.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const GITHUB_JSON: &str = "application/vnd.github+json";
/// A page of a hundred tags is about 40 KB.
const MAX_TAGS_PAGE_BYTES: usize = 4 * 1024 * 1024;

/// The user's home folder (`os.homedir()`).
fn default_home() -> PathBuf {
    muxus_ssh::LocalEnv::current().home
}

fn home_or_default(home: Option<&Path>) -> PathBuf {
    home.map(Path::to_path_buf).unwrap_or_else(default_home)
}

pub fn srpls_home(home: Option<&Path>) -> PathBuf {
    home_or_default(home).join(".srpls")
}

pub fn model_root(language: SrLanguageId, home: Option<&Path>) -> PathBuf {
    srpls_home(home).join(language.as_str()).join("yang")
}

pub fn model_directory(language: SrLanguageId, version: &str, home: Option<&Path>) -> PathBuf {
    model_root(language, home).join(format!("{}{version}", source(language).prefix))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedVersion {
    pub major: u64,
    pub minor: u64,
    /// -1 for a bare "25.10".
    pub revision: i64,
}

pub fn parse_version(version: &str) -> Option<ParsedVersion> {
    let found = VERSION.captures(muxus_core::js::js_trim(version))?;
    Some(ParsedVersion {
        major: found[1].parse().ok()?,
        minor: found[2].parse().ok()?,
        revision: match found.get(3) {
            Some(revision) => revision.as_str().parse().ok()?,
            None => -1,
        },
    })
}

pub fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    match (parse_version(left), parse_version(right)) {
        (Some(a), Some(b)) => a
            .major
            .cmp(&b.major)
            .then(a.minor.cmp(&b.minor))
            .then(a.revision.cmp(&b.revision)),
        _ => locale_compare(left, right),
    }
}

/// The release whose models best check `requested`: itself, else the newest maintenance release
/// of its major.minor at or below it, else the oldest one above it. `None` when no release of
/// that major.minor exists.
pub fn nearest_version<S: AsRef<str>>(requested: &str, candidates: &[S]) -> Option<String> {
    let wanted = parse_version(requested)?;
    if let Some(exact) = candidates
        .iter()
        .find(|candidate| candidate.as_ref().to_uppercase() == requested.to_uppercase())
    {
        return Some(exact.as_ref().to_string());
    }
    let mut same_release: Vec<(&str, ParsedVersion)> = candidates
        .iter()
        .filter_map(|candidate| Some((candidate.as_ref(), parse_version(candidate.as_ref())?)))
        .filter(|(_, parsed)| parsed.major == wanted.major && parsed.minor == wanted.minor)
        .collect();
    same_release.sort_by_key(|(_, parsed)| parsed.revision);
    let newest = same_release.last()?;
    if wanted.revision == -1 {
        return Some(newest.0.to_string());
    }
    let below = same_release
        .iter()
        .rfind(|(_, parsed)| parsed.revision <= wanted.revision);
    Some(below.unwrap_or(&same_release[0]).0.to_string())
}

pub async fn installed_versions(language: SrLanguageId, home: Option<&Path>) -> Vec<String> {
    let prefix = source(language).prefix;
    let Ok(mut entries) = tokio::fs::read_dir(model_root(language, home)).await else {
        return Vec::new();
    };
    let mut versions = Vec::new();
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(version) = name.strip_prefix(prefix)
            && parse_version(version).is_some()
        {
            versions.push(version.to_string());
        }
    }
    versions.sort_by(|left, right| compare_versions(right, left));
    versions
}

/// The bytes of the files below `directory`; 0 for one that cannot be read.
pub async fn directory_bytes(directory: &Path) -> u64 {
    fn walk(directory: &Path) -> u64 {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return 0;
        };
        let mut total = 0;
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                total += walk(&entry.path());
            } else if kind.is_file() {
                total += entry.metadata().map(|metadata| metadata.len()).unwrap_or(0);
            }
        }
        total
    }
    let directory = directory.to_path_buf();
    tokio::task::spawn_blocking(move || walk(&directory))
        .await
        .unwrap_or(0)
}

/// Remove the models of a release; false when there are none, or `version` is not a release.
pub async fn remove_models(
    language: SrLanguageId,
    version: &str,
    home: Option<&Path>,
) -> Result<bool, SrError> {
    if parse_version(version).is_none() {
        return Ok(false);
    }
    let directory = model_directory(language, version, home);
    if tokio::fs::metadata(&directory).await.is_err() {
        return Ok(false);
    }
    match tokio::fs::remove_dir_all(&directory).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

/// The list of releases as it is cached between runs: `model-tags-<language>.json` holds
/// `{ fetchedAt, tags }`, as the TypeScript writes it.
#[derive(Debug, Clone)]
struct TagCache {
    /// Milliseconds since 1970.
    fetched_at: f64,
    /// Version → tag.
    tags: BTreeMap<String, String>,
}

/// Milliseconds since 1970 (`Date.now`).
pub type Clock = Arc<dyn Fn() -> f64 + Send + Sync>;

#[derive(Clone)]
pub struct ModelCatalogOptions {
    /// Where the list of releases is cached between runs.
    pub cache_directory: PathBuf,
    /// The home folder whose .srpls holds the models; the user's when `None`.
    pub home: Option<PathBuf>,
    pub http: Arc<dyn SrHttp>,
    /// `Date.now`; the system clock when `None`.
    pub now: Option<Clock>,
    /// Where downloads run.
    pub runtime: tokio::runtime::Handle,
}

/// Receives the progress of a download.
pub type OnProgress = Arc<dyn Fn(SrDownloadProgress) + Send + Sync>;

#[derive(Default)]
struct CatalogState {
    memory: HashMap<SrLanguageId, TagCache>,
    fetching: HashMap<SrLanguageId, Promise<Option<TagCache>>>,
    downloads: HashMap<String, Promise<Result<String, SrError>>>,
}

/// Nokia's releases with models, and their download.
pub struct ModelCatalog {
    options: ModelCatalogOptions,
    state: Mutex<CatalogState>,
}

impl ModelCatalog {
    pub fn new(options: ModelCatalogOptions) -> Arc<Self> {
        Arc::new(Self {
            options,
            state: Mutex::new(CatalogState::default()),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, CatalogState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn now(&self) -> f64 {
        match &self.options.now {
            Some(now) => now(),
            None => chrono::Utc::now().timestamp_millis() as f64,
        }
    }

    fn home(&self) -> Option<&Path> {
        self.options.home.as_deref()
    }

    fn cache_file(&self, language: SrLanguageId) -> PathBuf {
        self.options
            .cache_directory
            .join(format!("model-tags-{language}.json"))
    }

    async fn read_cache(&self, language: SrLanguageId) -> Option<TagCache> {
        if let Some(cached) = self.state().memory.get(&language) {
            return Some(cached.clone());
        }
        let text = tokio::fs::read_to_string(self.cache_file(language))
            .await
            .ok()?;
        // A list that was written by hand or by a later Muxus: what is not a tag is left out.
        let parsed: serde_json::Value = serde_json::from_str(&text).ok()?;
        let cache = TagCache {
            fetched_at: parsed.get("fetchedAt")?.as_f64()?,
            tags: parsed
                .get("tags")?
                .as_object()?
                .iter()
                .filter_map(|(version, tag)| Some((version.clone(), tag.as_str()?.to_string())))
                .collect(),
        };
        self.state().memory.insert(language, cache.clone());
        Some(cache)
    }

    async fn fetch_tags(&self, language: SrLanguageId) -> Result<Option<TagCache>, SrError> {
        let source = source(language);
        let mut tags = BTreeMap::new();
        for page in 1..=20 {
            let url = format!(
                "https://api.github.com/repos/{}/tags?per_page=100&page={page}",
                source.repo
            );
            let list = tokio::time::timeout(TAGS_TIMEOUT, async {
                let response = self.options.http.get(&url, Some(GITHUB_JSON)).await?;
                if !response.ok() {
                    return Ok(None);
                }
                let body = response.into_bytes(MAX_TAGS_PAGE_BYTES).await?;
                let list: Vec<serde_json::Value> =
                    serde_json::from_slice(&body).map_err(|error| error.to_string())?;
                Ok::<_, String>(Some(list))
            })
            .await
            .map_err(|_| SrError::new(TIMED_OUT))??;
            let Some(list) = list else {
                if page == 1 {
                    return Ok(None);
                }
                break;
            };
            for entry in &list {
                if let Some(name) = entry.get("name").and_then(|name| name.as_str())
                    && let Some(version) = (source.version_of_tag)(name)
                {
                    tags.insert(version, name.to_string());
                }
            }
            if list.len() < 100 {
                break;
            }
        }
        let cache = TagCache {
            fetched_at: self.now(),
            tags,
        };
        self.state().memory.insert(language, cache.clone());
        tokio::fs::create_dir_all(&self.options.cache_directory).await?;
        let written = serde_json::json!({
            "fetchedAt": muxus_core::js::js_number(cache.fetched_at),
            "tags": cache.tags,
        });
        let _ = tokio::fs::write(self.cache_file(language), written.to_string()).await;
        Ok(Some(cache))
    }

    /// Releases with models, newest first. The list is asked of GitHub at most twice a day;
    /// offline, or past its rate limit, the last list stands.
    pub async fn available(self: &Arc<Self>, language: SrLanguageId) -> Vec<String> {
        let mut versions: Vec<String> = self.tags(language).await.into_keys().collect();
        versions.sort_by(|left, right| compare_versions(right, left));
        versions
    }

    async fn tags(self: &Arc<Self>, language: SrLanguageId) -> BTreeMap<String, String> {
        let cached = self.read_cache(language).await;
        if let Some(cached) = &cached
            && self.now() - cached.fetched_at < TAGS_FRESH_MS
        {
            return cached.tags.clone();
        }
        let pending = {
            let mut state = self.state();
            match state.fetching.get(&language) {
                Some(pending) => pending.clone(),
                None => {
                    let this = self.clone();
                    let pending = promise(&self.options.runtime, async move {
                        let fresh = this.fetch_tags(language).await.unwrap_or(None);
                        this.state().fetching.remove(&language);
                        fresh
                    });
                    state.fetching.insert(language, pending.clone());
                    pending
                }
            }
        };
        pending
            .await
            .or(cached)
            .map(|cache| cache.tags)
            .unwrap_or_default()
    }

    /// Download the models `requested` is checked with: its own release, or the nearest one Nokia
    /// published. Resolves to the release downloaded. Callers asking for the same release at
    /// once share one download, whose progress goes to the first of them.
    pub async fn download(
        self: &Arc<Self>,
        language: SrLanguageId,
        requested: &str,
        on_progress: Option<OnProgress>,
    ) -> Result<String, SrError> {
        let key = format!("{language} {}", requested.to_uppercase());
        let pending = {
            let mut state = self.state();
            match state.downloads.get(&key) {
                Some(pending) => pending.clone(),
                None => {
                    let this = self.clone();
                    let requested = requested.to_string();
                    let finished = key.clone();
                    let on_progress = on_progress.unwrap_or_else(|| Arc::new(|_| {}));
                    let pending = promise(&self.options.runtime, async move {
                        let result = this.download_now(language, &requested, on_progress).await;
                        this.state().downloads.remove(&finished);
                        result
                    });
                    state.downloads.insert(key, pending.clone());
                    pending
                }
            }
        };
        pending.await
    }

    async fn download_now(
        self: &Arc<Self>,
        language: SrLanguageId,
        requested: &str,
        on_progress: OnProgress,
    ) -> Result<String, SrError> {
        let tags = self.tags(language).await;
        let published: Vec<&String> = tags.keys().collect();
        let Some(version) = nearest_version(requested, &published) else {
            return Err(SrError::new(if tags.is_empty() {
                "The list of releases could not be read from GitHub.".to_string()
            } else {
                format!("Nokia published no YANG models for {requested}.")
            }));
        };
        let directory = model_directory(language, &version, self.home());
        if tokio::fs::metadata(&directory).await.is_ok() {
            return Ok(version);
        }
        let url = format!(
            "https://api.github.com/repos/{}/tarball/refs/tags/{}",
            source(language).repo,
            encode_uri_component(&tags[&version])
        );
        tokio::time::timeout(
            DOWNLOAD_TIMEOUT,
            self.fetch_models(language, &version, &url, &directory, on_progress),
        )
        .await
        .map_err(|_| SrError::new(TIMED_OUT))??;
        Ok(version)
    }

    async fn fetch_models(
        &self,
        language: SrLanguageId,
        version: &str,
        url: &str,
        directory: &Path,
        on_progress: OnProgress,
    ) -> Result<(), SrError> {
        let response = self.options.http.get(url, Some(GITHUB_JSON)).await?;
        if !response.ok() {
            return Err(SrError::new(format!(
                "GitHub answered {} for the {version} models.",
                response.status
            )));
        }
        let mut counted = Counted {
            body: response.body,
            version: version.to_string(),
            received: 0,
            total: response.content_length.filter(|total| *total > 0),
            last_report: None,
            on_progress,
        };

        // Unpacked beside the final folder and renamed in one step, so srpls never loads half
        // a release.
        let root = model_root(language, self.home());
        tokio::fs::create_dir_all(&root).await?;
        let staging = Staging(root.join(format!(".muxus-{}", staging_suffix())));
        let unpacked = async {
            let options = ExtractOptions {
                strip: 1,
                max_bytes: Some(MAX_UNPACKED_BYTES),
            };
            extract_tar_gz(&mut counted, &staging.0, options).await?;
            counted.report();
            match tokio::fs::rename(&staging.0, directory).await {
                Ok(()) => Ok(()),
                // Downloaded at the same time by the VS Code extension: theirs stays.
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::DirectoryNotEmpty
                            | std::io::ErrorKind::AlreadyExists
                            | std::io::ErrorKind::PermissionDenied
                    ) =>
                {
                    Ok(())
                }
                Err(error) => Err(SrError::from(error)),
            }
        }
        .await;
        let _ = tokio::fs::remove_dir_all(&staging.0).await;
        unpacked
    }
}

/// The folder a release is unpacked into. It is removed however the download ends; this is
/// for a download that is given up half way (its time is up, the backend shuts down).
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The body of a download, counted as it passes for the progress shown.
struct Counted {
    body: Box<dyn ByteSource>,
    version: String,
    received: u64,
    total: Option<u64>,
    last_report: Option<std::time::Instant>,
    on_progress: OnProgress,
}

impl Counted {
    fn report(&self) {
        (self.on_progress)(SrDownloadProgress {
            what: SrDownloadWhat::Models,
            version: Some(self.version.clone()),
            received: self.received,
            total: self.total,
        });
    }
}

#[async_trait]
impl ByteSource for Counted {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        let piece = self.body.next().await?;
        if let Some(piece) = &piece {
            self.received += piece.len() as u64;
            if self
                .last_report
                .is_none_or(|at| at.elapsed() > Duration::from_millis(200))
            {
                self.last_report = Some(std::time::Instant::now());
                self.report();
            }
        }
        Ok(piece)
    }
}

/// `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_release_of_a_tag() {
        let sros = source(SrLanguageId::Sros).version_of_tag;
        assert_eq!(sros("sros_25.10.r1").as_deref(), Some("25.10.R1"));
        assert_eq!(sros("SROS_26.3.R2").as_deref(), Some("26.3.R2"));
        assert_eq!(sros("sros_25.10"), None);
        assert_eq!(sros("latest_sros_25.10"), None);
        let srlinux = source(SrLanguageId::Srlinux).version_of_tag;
        assert_eq!(srlinux("v26.3.1").as_deref(), Some("26.3.1"));
        assert_eq!(srlinux("v25.10").as_deref(), Some("25.10"));
        assert_eq!(srlinux("V26.3.1"), None);
        assert_eq!(srlinux("v26.3.1-rc1"), None);
    }

    #[test]
    fn names_a_tag_in_a_url() {
        assert_eq!(encode_uri_component("sros_25.10.r1"), "sros_25.10.r1");
        assert_eq!(encode_uri_component("a/b c?"), "a%2Fb%20c%3F");
    }

    #[test]
    fn keeps_models_where_srpls_looks_for_them() {
        let home = Path::new("/home/u");
        assert_eq!(srpls_home(Some(home)), home.join(".srpls"));
        assert_eq!(
            model_directory(SrLanguageId::Sros, "25.10.R1", Some(home)),
            home.join(".srpls/sros/yang/latest_sros_25.10.R1")
        );
        assert_eq!(
            model_root(SrLanguageId::Srlinux, Some(home)),
            home.join(".srpls/srlinux/yang")
        );
    }
}
