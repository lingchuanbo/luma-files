//! Lightweight plugin repositories: an `index.toml` listing `.lfp` packages
//! and the list of repositories the CLI knows.
//!
//! There is no server protocol and no central registry. A repository is just
//! a TOML index file, either a local file or an `https://` URL:
//!
//! ```toml
//! # index.toml
//! version = 1                     # optional; 1 is the only supported version
//!
//! [[plugin]]
//! id = "linecount"                # [a-z0-9_]{1,32}
//! name = "Line Count"             # optional; shown by search (defaults to id)
//! version = "0.2.0"               # required; the package's plugin.toml version
//! description = "Counts lines"    # optional; shown by search
//! sha256 = "<64 lowercase hex>"   # optional; SHA-256 of the .lfp file
//! url = "https://example.com/linecount-0.2.0.lfp"
//! # or a path relative to the index: "packages/linecount-0.2.0.lfp"
//! ```
//!
//! Each plugin id may appear only once per index. An entry's `url` is either
//! an absolute `https://` URL (never `http://`, `ftp://` or `file://`) or a
//! plain relative path: relative to the directory holding a local index, or
//! to the URL's directory for an `https://` index. Relative paths may not be
//! absolute, contain `..`/`.` segments, or carry a `?query`/`#fragment`.
//!
//! An optional `sha256` is checked against the downloaded `.lfp` bytes before
//! the package is verified or unpacked. The index itself is not signed or
//! authenticated: `sha256` detects a mismatched or corrupted download, it
//! does not make the index trustworthy. Package checksums and signatures are
//! still verified by `nohrs_plugin_package::verify_package` afterwards.
//!
//! The configured repository list lives at `<config dir>/plugins/repositories.toml`:
//!
//! ```toml
//! [[repo]]
//! name = "local"
//! source = "D:\\plugins\\repo\\index.toml"   # absolute path, or an https:// URL
//! ```
//!
//! Indexes are fetched afresh by `search` / `install --repo` / `repo refresh`;
//! nothing is cached on disk.

use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::fetch::{self, FetchError, FetchLimits, TempDownload};
use crate::is_valid_plugin_id;

/// File name of the configured repository list inside `<config dir>/plugins`.
pub const REPOSITORIES_FILE: &str = "repositories.toml";

/// Default file name of a repository index, used when `repo add` is given a
/// directory instead of a file.
pub const REPOSITORY_INDEX_FILE: &str = "index.toml";

/// Index format version this build reads; the only supported value.
pub const REPOSITORY_INDEX_VERSION: u32 = 1;

/// Longest repository name accepted, in characters.
pub const MAX_REPOSITORY_NAME_CHARS: usize = 32;

const REPOSITORIES_HEADER: &str = "\
# LumaFiles plugin repositories.
# Managed by `noh plugin repo add <NAME> <SOURCE>` and `noh plugin repo remove <NAME>`.
# Each [[repo]] names an https:// index.toml URL or an absolute local index.toml path.
";

/// Everything that can go wrong while loading or saving a repository list or
/// an index.
#[derive(Debug, Error)]
pub enum RepositoryError {
    /// An `https://` index could not be downloaded, or a temporary download
    /// directory could not be made.
    #[error(transparent)]
    Fetch(#[from] FetchError),
    /// A local index file could not be read.
    #[error("cannot read repository index {origin}: {detail}")]
    IndexRead {
        /// The index source (absolute path or URL).
        origin: String,
        /// The system's reason.
        detail: String,
    },
    /// The index is not valid TOML or declares an unsupported version.
    #[error("repository index {origin} is malformed: {detail}")]
    IndexMalformed {
        /// The index source (absolute path or URL).
        origin: String,
        /// What is wrong with the text.
        detail: String,
    },
    /// The index parsed but an entry is invalid.
    #[error("repository index {origin} is invalid: {detail}")]
    IndexInvalid {
        /// The index source (absolute path or URL).
        origin: String,
        /// Which entry is wrong and why.
        detail: String,
    },
    /// The repository list file could not be read.
    #[error("cannot read repositories file {path}: {detail}")]
    ListRead {
        /// Path of `repositories.toml`.
        path: String,
        /// The system's reason.
        detail: String,
    },
    /// The repository list is not valid TOML.
    #[error("repositories file {path} is malformed: {detail}")]
    ListMalformed {
        /// Path of `repositories.toml`.
        path: String,
        /// What is wrong with the text.
        detail: String,
    },
    /// The repository list parsed but an entry is invalid.
    #[error("repositories file {path} is invalid: {detail}")]
    ListInvalid {
        /// Path of `repositories.toml`.
        path: String,
        /// Which entry is wrong and why.
        detail: String,
    },
    /// The repository list could not be written.
    #[error("cannot write repositories file {path}: {detail}")]
    ListWrite {
        /// Path of `repositories.toml`.
        path: String,
        /// The system's reason.
        detail: String,
    },
}

/// Flattens multi-line parser errors into one line for the CLI.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether `name` is a usable repository name: 1 to 32 ASCII alphanumeric
/// characters, `-` or `_`, starting with a letter or digit. Names are
/// compared exactly (case-sensitively).
pub fn is_valid_repository_name(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphanumeric() => {}
        _ => return false,
    }
    name.len() <= MAX_REPOSITORY_NAME_CHARS
        && characters.all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
}

fn repository_name_error(name: &str) -> String {
    format!(
        "invalid repository name {name:?}: use 1 to {MAX_REPOSITORY_NAME_CHARS} characters from [A-Za-z0-9_-], starting with a letter or digit"
    )
}

/// Path of the configured repository list for `config_dir`:
/// `<config_dir>/plugins/repositories.toml`.
pub fn repositories_path(config_dir: &Path) -> PathBuf {
    config_dir.join("plugins").join(REPOSITORIES_FILE)
}

/// Checks that a stored repository source is either an `https://` URL or an
/// absolute local path. Existence is not checked here: a local index may be
/// temporarily unavailable, and `repo add` checks it when the source is
/// normalized.
fn validate_repository_source(source: &str) -> Result<(), String> {
    if source.is_empty() {
        return Err(String::from("the repository source is empty"));
    }
    if source != source.trim() {
        return Err(format!(
            "repository source {source:?} has leading or trailing whitespace"
        ));
    }
    if source.contains("://") {
        fetch::validate_https_url(source)
            .map_err(|error| format!("invalid repository source: {error}"))?;
        return Ok(());
    }
    if !Path::new(source).is_absolute() {
        return Err(format!(
            "repository source {source:?} must be an https:// URL or an absolute path to an index.toml"
        ));
    }
    Ok(())
}

/// Normalizes what a user typed as a repository source for `repo add`:
///
/// * an `https://` URL is validated and kept as typed (trimmed);
/// * a local directory becomes `<absolute dir>/index.toml`;
/// * a local file becomes its absolute path and must exist.
///
/// `http://`, `ftp://`, `file://` and other schemes are refused as remote
/// repositories; local sources are given as plain paths.
pub fn normalize_repository_source(raw: &str) -> Result<String, String> {
    let source = raw.trim();
    if source.is_empty() {
        return Err(String::from("the repository source is empty"));
    }
    if source.contains("://") {
        fetch::validate_https_url(source).map_err(|error| error.to_string())?;
        return Ok(source.to_owned());
    }
    let path = std::path::absolute(source)
        .map_err(|error| format!("cannot resolve local repository source {source:?}: {error}"))?;
    let index = if path.is_dir() {
        path.join(REPOSITORY_INDEX_FILE)
    } else {
        path
    };
    if !index.is_file() {
        return Err(format!(
            "local repository source {} is not an index.toml file or a directory containing index.toml",
            index.display()
        ));
    }
    Ok(index.to_string_lossy().into_owned())
}

/// One `[[repo]]` entry in `repositories.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    /// Unique name used by `--repo`, `repo remove` and `repo refresh`.
    pub name: String,
    /// An absolute path to a local `index.toml`, or an `https://` URL of one.
    pub source: String,
}

/// The configured repositories, in the order they were added.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RepositoriesFile {
    repos: Vec<Repository>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepositoriesToml {
    #[serde(default)]
    repo: Vec<Repository>,
}

#[derive(Serialize)]
struct RepositoriesOut<'a> {
    #[serde(skip_serializing_if = "slice_is_empty")]
    repo: &'a [Repository],
}

fn slice_is_empty<T>(slice: &[T]) -> bool {
    slice.is_empty()
}

impl RepositoriesFile {
    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// The configured repositories in file order.
    pub fn repos(&self) -> &[Repository] {
        &self.repos
    }

    /// Finds a repository by exact name.
    pub fn get(&self, name: &str) -> Option<&Repository> {
        self.repos.iter().find(|repo| repo.name == name)
    }

    /// Whether no repository is configured.
    pub fn is_empty(&self) -> bool {
        self.repos.is_empty()
    }

    /// Number of configured repositories.
    pub fn len(&self) -> usize {
        self.repos.len()
    }

    /// Loads a `repositories.toml`. A missing file is an empty list; a file
    /// that exists but is unreadable, malformed or invalid is an error (never
    /// silently treated as "no repositories").
    pub fn load(path: &Path) -> Result<Self, RepositoryError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => {
                return Err(RepositoryError::ListRead {
                    path: path.display().to_string(),
                    detail: error.to_string(),
                });
            }
        };
        let parsed: RepositoriesToml =
            toml::from_str(&text).map_err(|error| RepositoryError::ListMalformed {
                path: path.display().to_string(),
                detail: one_line(&error.to_string()),
            })?;
        Self::validate(parsed.repo).map_err(|detail| RepositoryError::ListInvalid {
            path: path.display().to_string(),
            detail,
        })
    }

    /// Parses and validates repository-list TOML in memory; the error is the
    /// human-readable reason without a file path.
    pub fn from_toml_str(text: &str) -> Result<Self, String> {
        let parsed: RepositoriesToml = toml::from_str(text)
            .map_err(|error| format!("not valid TOML: {}", one_line(&error.to_string())))?;
        Self::validate(parsed.repo)
    }

    fn validate(repos: Vec<Repository>) -> Result<Self, String> {
        let mut seen: Vec<&str> = Vec::new();
        for repo in &repos {
            if !is_valid_repository_name(&repo.name) {
                return Err(repository_name_error(&repo.name));
            }
            validate_repository_source(&repo.source)
                .map_err(|why| format!("repository {:?}: {why}", repo.name))?;
            if seen.contains(&repo.name.as_str()) {
                return Err(format!(
                    "repository name {:?} is listed more than once",
                    repo.name
                ));
            }
            seen.push(repo.name.as_str());
        }
        Ok(Self { repos })
    }

    /// Adds a repository after checking its name is free and normalizing its
    /// source (see [`normalize_repository_source`]). An existing name is
    /// refused rather than replaced, so `repo add` never silently points a
    /// name at a different index; remove it first.
    pub fn add(&mut self, name: &str, source: &str) -> Result<(), String> {
        if !is_valid_repository_name(name) {
            return Err(repository_name_error(name));
        }
        if let Some(existing) = self.get(name) {
            return Err(format!(
                "repository {name:?} is already configured ({}); remove it first with `noh plugin repo remove {name}`",
                existing.source
            ));
        }
        let source = normalize_repository_source(source)?;
        self.repos.push(Repository {
            name: name.to_owned(),
            source,
        });
        Ok(())
    }

    /// Removes the repository named `name`, returning it when it existed.
    pub fn remove(&mut self, name: &str) -> Option<Repository> {
        let index = self.repos.iter().position(|repo| repo.name == name)?;
        Some(self.repos.remove(index))
    }

    /// Renders the list as TOML with a short header comment.
    pub fn to_toml_string(&self) -> Result<String, String> {
        let mut text = String::from(REPOSITORIES_HEADER);
        if self.repos.is_empty() {
            return Ok(text);
        }
        let body = toml::to_string(&RepositoriesOut { repo: &self.repos })
            .map_err(|error| format!("cannot render repositories TOML: {error}"))?;
        text.push('\n');
        text.push_str(&body);
        Ok(text)
    }

    /// Writes the list atomically: the TOML goes to a temporary file beside
    /// `path` and is renamed over it, so a crash or write failure leaves the
    /// previous list (or no list) intact.
    pub fn save(&self, path: &Path) -> Result<(), RepositoryError> {
        let write_error = |detail: String| RepositoryError::ListWrite {
            path: path.display().to_string(),
            detail,
        };
        let text = self.to_toml_string().map_err(write_error)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                write_error(format!("cannot create {}: {error}", parent.display()))
            })?;
        }
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(format!(".tmp-{}", unique_suffix()));
        let temporary = PathBuf::from(temporary);
        if let Err(error) = std::fs::write(&temporary, text) {
            let _ = std::fs::remove_file(&temporary);
            return Err(write_error(error.to_string()));
        }
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(write_error(error.to_string()));
        }
        Ok(())
    }
}

/// A short unique suffix for temporary file names.
fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

/// One `[[plugin]]` entry of a repository index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepositoryEntry {
    /// Plugin id, `[a-z0-9_]{1,32}`; unique within an index.
    pub id: String,
    /// Display name for `search`; an empty or missing name falls back to `id`.
    #[serde(default)]
    pub name: String,
    /// Version the listed `.lfp` contains.
    pub version: String,
    /// One-line description shown by `search`.
    #[serde(default)]
    pub description: String,
    /// Optional SHA-256 of the `.lfp` file (64 lowercase hex characters).
    #[serde(default)]
    pub sha256: Option<String>,
    /// Absolute `https://` URL of the `.lfp`, or a path relative to the index.
    pub url: String,
}

impl RepositoryEntry {
    /// The name `search` shows: `name` when set, otherwise the plugin id.
    pub fn display_name(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() { &self.id } else { name }
    }

    /// Resolves `url` against the index source it came from.
    ///
    /// An absolute `https://` URL is returned as is. A relative reference is
    /// resolved against the directory holding a local index path, or against
    /// the URL's directory for an `https://` index. Relative references must
    /// be plain paths: no scheme, no leading `/`, no `.`/`..` segments, no
    /// `?query`/`#fragment`, and no backslash for an `https://` index.
    pub fn resolve_url(&self, index_source: &str) -> Result<ResolvedLocation, String> {
        let context = |detail: String| {
            format!(
                "repository entry {:?} has url {:?}: {detail}",
                self.id, self.url
            )
        };
        let url = self.url.as_str();
        if url.is_empty() {
            return Err(context(String::from("the url is empty")));
        }
        if let Some(character) = url
            .chars()
            .find(|character| character.is_control() || character.is_whitespace())
        {
            return Err(context(format!(
                "the url contains whitespace or control character U+{:04X}",
                u32::from(character)
            )));
        }
        if url.contains("://") {
            fetch::validate_https_url(url).map_err(|error| context(error.to_string()))?;
            return Ok(ResolvedLocation::Https(url.to_owned()));
        }
        if url.starts_with("//") {
            return Err(context(String::from(
                "a protocol-relative url is not supported; use an absolute https:// URL or a relative file name",
            )));
        }
        if url.contains('?') || url.contains('#') {
            return Err(context(String::from(
                "a relative url must be a plain path without ?query or #fragment",
            )));
        }
        if index_source.contains("://") {
            if url.contains('\\') {
                return Err(context(String::from(
                    "backslashes are not allowed in a URL; write / instead",
                )));
            }
            if url.starts_with('/') {
                return Err(context(String::from(
                    "an absolute path cannot be resolved against an https:// index; use an absolute https:// URL or a relative path",
                )));
            }
            for segment in url.split('/') {
                if segment.is_empty() {
                    return Err(context(String::from(
                        "the relative url has an empty path segment",
                    )));
                }
                if segment == "." || segment == ".." {
                    return Err(context(String::from(
                        "the relative url must not contain . or .. segments",
                    )));
                }
            }
            let scheme_end = "https://".len();
            let path_source =
                &index_source[..index_source.find(['?', '#']).unwrap_or(index_source.len())];
            let rest = path_source.get(scheme_end..).ok_or_else(|| {
                format!(
                    "cannot resolve {:?} against repository index {index_source:?}",
                    self.url
                )
            })?;
            let authority_len = rest.find('/').unwrap_or(rest.len());
            let after_authority = &rest[authority_len..];
            let base = match after_authority.rfind('/') {
                Some(slash) => format!(
                    "https://{}{}",
                    &rest[..authority_len],
                    &after_authority[..=slash]
                ),
                None => format!("https://{}/", &rest[..authority_len]),
            };
            let resolved = format!("{base}{url}");
            fetch::validate_https_url(&resolved)
                .map_err(|error| context(format!("the resolved URL is not usable: {error}")))?;
            Ok(ResolvedLocation::Https(resolved))
        } else {
            let relative = Path::new(url);
            let mut has_normal_segment = false;
            for component in relative.components() {
                match component {
                    Component::Normal(_) => has_normal_segment = true,
                    Component::CurDir => {
                        return Err(context(String::from(
                            "the relative url must not contain . segments",
                        )));
                    }
                    Component::ParentDir => {
                        return Err(context(String::from(
                            "the relative url must not contain .. segments",
                        )));
                    }
                    Component::RootDir | Component::Prefix(_) => {
                        return Err(context(String::from(
                            "an absolute or drive-qualified path is not allowed; use a path relative to the index directory or an absolute https:// URL",
                        )));
                    }
                }
            }
            if !has_normal_segment {
                return Err(context(String::from("the relative url is empty")));
            }
            let base = Path::new(index_source).parent().ok_or_else(|| {
                format!("cannot resolve {:?} against repository index {index_source:?}: it has no directory", self.url)
            })?;
            // Push the normal segments one by one so a forward-slash URL
            // becomes a native path (`packages/name.lfp` ->
            // `packages\name.lfp` on Windows) and the recorded source is the
            // same text every command would produce.
            let mut resolved = base.to_path_buf();
            for component in relative.components() {
                if let Component::Normal(segment) = component {
                    resolved.push(segment);
                }
            }
            Ok(ResolvedLocation::Local(resolved))
        }
    }
}

/// Where a repository entry's package lives after resolving its `url`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedLocation {
    /// A local `.lfp` file resolved relative to a local index.
    Local(PathBuf),
    /// An absolute `https://` URL.
    Https(String),
}

impl ResolvedLocation {
    /// The text recorded as the installed plugin's `source`: the absolute
    /// local path, or the URL.
    pub fn as_source(&self) -> String {
        match self {
            Self::Local(path) => path.to_string_lossy().into_owned(),
            Self::Https(url) => url.clone(),
        }
    }

    /// Whether the package must be downloaded over HTTPS.
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Https(_))
    }
}

/// A parsed and validated repository index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIndex {
    version: u32,
    entries: Vec<RepositoryEntry>,
}

enum IndexProblem {
    Malformed(String),
    UnsupportedVersion(u32),
    Invalid(String),
}

impl IndexProblem {
    fn into_error(self, source: &str) -> RepositoryError {
        match self {
            Self::Malformed(detail) => RepositoryError::IndexMalformed {
                origin: source.to_owned(),
                detail,
            },
            Self::UnsupportedVersion(version) => RepositoryError::IndexMalformed {
                origin: source.to_owned(),
                detail: format!(
                    "unsupported index version {version} (this build reads version {REPOSITORY_INDEX_VERSION})"
                ),
            },
            Self::Invalid(detail) => RepositoryError::IndexInvalid {
                origin: source.to_owned(),
                detail,
            },
        }
    }
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Validates one entry independently of where its index lives: ids, version,
/// SHA-256 shape and any absolute URL. Relative URLs are checked when they
/// are resolved against the index source.
fn validate_entry(entry: &RepositoryEntry) -> Result<(), String> {
    if !is_valid_plugin_id(&entry.id) {
        return Err(format!(
            "plugin id {:?} must be 1 to 32 characters from [a-z0-9_]",
            entry.id
        ));
    }
    if entry.version.trim().is_empty() {
        return Err(format!("plugin {:?} has an empty version", entry.id));
    }
    if entry.version != entry.version.trim() {
        return Err(format!(
            "plugin {:?} has version {:?} with leading or trailing whitespace",
            entry.id, entry.version
        ));
    }
    if entry.url.trim().is_empty() {
        return Err(format!("plugin {:?} has an empty url", entry.id));
    }
    if entry.url != entry.url.trim() {
        return Err(format!(
            "plugin {:?} has url {:?} with leading or trailing whitespace",
            entry.id, entry.url
        ));
    }
    if let Some(sha256) = &entry.sha256
        && !is_sha256_hex(sha256)
    {
        return Err(format!(
            "plugin {:?} has sha256 {:?}; expected 64 lowercase hexadecimal characters",
            entry.id, sha256
        ));
    }
    if entry.url.contains("://") {
        fetch::validate_https_url(&entry.url)
            .map_err(|error| format!("plugin {:?} has an unusable url: {error}", entry.id))?;
    }
    Ok(())
}

fn parse_index(text: &str) -> Result<RepositoryIndex, IndexProblem> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct IndexToml {
        #[serde(default)]
        version: Option<u32>,
        #[serde(default)]
        plugin: Vec<RepositoryEntry>,
    }

    let parsed: IndexToml = toml::from_str(text).map_err(|error| {
        IndexProblem::Malformed(format!("not valid TOML: {}", one_line(&error.to_string())))
    })?;
    let version = parsed.version.unwrap_or(REPOSITORY_INDEX_VERSION);
    if version != REPOSITORY_INDEX_VERSION {
        return Err(IndexProblem::UnsupportedVersion(version));
    }
    let mut seen: Vec<&str> = Vec::new();
    for entry in &parsed.plugin {
        validate_entry(entry).map_err(IndexProblem::Invalid)?;
        if seen.contains(&entry.id.as_str()) {
            return Err(IndexProblem::Invalid(format!(
                "plugin id {:?} is listed more than once; a repository index must list each plugin id once",
                entry.id
            )));
        }
        seen.push(entry.id.as_str());
    }
    Ok(RepositoryIndex {
        version,
        entries: parsed.plugin,
    })
}

impl RepositoryIndex {
    /// Parses and validates index TOML without touching the filesystem. The
    /// error is the human-readable reason without a source path.
    pub fn from_toml_str(text: &str) -> Result<Self, String> {
        parse_index(text).map_err(|problem| match problem {
            IndexProblem::Malformed(detail) => format!("malformed: {detail}"),
            IndexProblem::UnsupportedVersion(version) => format!(
                "malformed: unsupported index version {version} (this build reads version {REPOSITORY_INDEX_VERSION})"
            ),
            IndexProblem::Invalid(detail) => format!("invalid: {detail}"),
        })
    }

    /// Index format version (always [`REPOSITORY_INDEX_VERSION`]).
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Entries in index order.
    pub fn entries(&self) -> &[RepositoryEntry] {
        &self.entries
    }

    /// Finds an entry by plugin id.
    pub fn get(&self, id: &str) -> Option<&RepositoryEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the index lists no plugins.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// A repository index loaded from its source, together with any temporary
/// download that must stay alive while the index is in use.
#[derive(Debug)]
pub struct LoadedRepository {
    source: String,
    index: RepositoryIndex,
    _download: Option<TempDownload>,
}

impl LoadedRepository {
    /// Loads an index from `source`: an `https://` URL (downloaded to a
    /// temporary file that is removed when this value drops) or an absolute
    /// path to a local `index.toml`.
    pub fn load(source: &str) -> Result<Self, RepositoryError> {
        if source.contains("://") {
            fetch::validate_https_url(source)?;
            let temp = TempDownload::new()?;
            fetch::fetch_https(source, temp.path(), &FetchLimits::default())?;
            let text = std::fs::read_to_string(temp.path()).map_err(|error| {
                RepositoryError::IndexRead {
                    origin: source.to_owned(),
                    detail: error.to_string(),
                }
            })?;
            let index = parse_index(&text).map_err(|problem| problem.into_error(source))?;
            Ok(Self {
                source: source.to_owned(),
                index,
                _download: Some(temp),
            })
        } else {
            let text =
                std::fs::read_to_string(source).map_err(|error| RepositoryError::IndexRead {
                    origin: source.to_owned(),
                    detail: error.to_string(),
                })?;
            let index = parse_index(&text).map_err(|problem| problem.into_error(source))?;
            Ok(Self {
                source: source.to_owned(),
                index,
                _download: None,
            })
        }
    }

    /// The source (absolute local index path or `https://` URL) the index was
    /// loaded from; relative entry URLs resolve against it.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The parsed index.
    pub fn index(&self) -> &RepositoryIndex {
        &self.index
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join(format!(
                "plugin-package-repository-{name}-{}",
                std::process::id()
            ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::canonicalize(&directory).unwrap()
    }

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    fn valid_entry(id: &str) -> String {
        format!(
            "[[plugin]]\nid = \"{id}\"\nname = \"Line Count\"\nversion = \"0.2.0\"\ndescription = \"Counts lines\"\nsha256 = \"{SHA}\"\nurl = \"linecount-0.2.0.lfp\"\n"
        )
    }

    #[test]
    fn a_valid_index_parses_every_entry_and_optional_fields_default() {
        let text = format!(
            "version = 1\n\n{}\n[[plugin]]\nid = \"minimal\"\nversion = \"1.0.0\"\nurl = \"https://example.invalid/minimal-1.0.0.lfp\"\n",
            valid_entry("linecount")
        );
        let index = RepositoryIndex::from_toml_str(&text).unwrap();
        assert_eq!(index.version(), 1);
        assert_eq!(index.len(), 2);
        let linecount = index.get("linecount").unwrap();
        assert_eq!(linecount.name, "Line Count");
        assert_eq!(linecount.version, "0.2.0");
        assert_eq!(linecount.description, "Counts lines");
        assert_eq!(linecount.sha256.as_deref(), Some(SHA));
        assert_eq!(linecount.display_name(), "Line Count");
        let minimal = index.get("minimal").unwrap();
        assert_eq!(minimal.name, "");
        assert_eq!(minimal.display_name(), "minimal");
        assert_eq!(minimal.description, "");
        assert_eq!(minimal.sha256, None);
        assert!(index.get("absent").is_none());
        assert!(!index.is_empty());

        // `version` may be omitted (defaults to 1) and an empty index is valid.
        let without_version = "[[plugin]]\nid = \"only\"\nversion = \"1.0\"\nurl = \"only.lfp\"\n";
        assert_eq!(
            RepositoryIndex::from_toml_str(without_version)
                .unwrap()
                .version(),
            1
        );
        let empty = RepositoryIndex::from_toml_str("").unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
    }

    #[test]
    fn malformed_and_invalid_indexes_are_refused_with_specific_reasons() {
        let cases: Vec<(String, &str)> = vec![
            ("plugin = [".into(), "malformed"),
            ("unknown = 1\n".into(), "malformed"),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1\"\nurl = \"a.lfp\"\nextra = true\n".into(),
                "malformed",
            ),
            (format!("version = 2\n{}", valid_entry("a")), "unsupported index version 2"),
            ("version = \"1\"\n".into(), "malformed"),
            (valid_entry("Bad-Id"), "plugin id \"Bad-Id\""),
            (valid_entry(""), "plugin id"),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"\"\nurl = \"a.lfp\"\n".into(),
                "empty version",
            ),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1.0\"\nurl = \"\"\n".into(),
                "empty url",
            ),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1.0\"\nurl = \"a.lfp\"\nsha256 = \"abc\"\n".into(),
                "expected 64 lowercase hexadecimal characters",
            ),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1.0\"\nurl = \"a.lfp\"\nsha256 = \"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA\"\n".into(),
                "lowercase",
            ),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1.0\"\nurl = \"http://example.invalid/a.lfp\"\n".into(),
                "only https:// URLs are supported",
            ),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1.0\"\nurl = \"ftp://example.invalid/a.lfp\"\n".into(),
                "only https:// URLs are supported",
            ),
            (
                "[[plugin]]\nid = \"a\"\nversion = \"1.0\"\nurl = \"https://user:pw@example.invalid/a.lfp\"\n".into(),
                "credentials",
            ),
            (
                format!("{}{}", valid_entry("dup"), valid_entry("dup")),
                "listed more than once",
            ),
        ];
        for (text, expected) in cases {
            let error = RepositoryIndex::from_toml_str(&text).unwrap_err();
            assert!(
                error.contains(expected),
                "expected {expected:?} in {error:?} for:\n{text}"
            );
        }
        // Entry validation is independent of the index location: an absolute
        // http:// URL is refused when parsing, before any resolution.
        assert!(
            RepositoryIndex::from_toml_str(&valid_entry("linecount"))
                .unwrap()
                .get("linecount")
                .is_some()
        );
    }

    #[test]
    fn relative_urls_resolve_against_a_local_index_directory() {
        let entry = RepositoryEntry {
            id: "linecount".into(),
            name: String::new(),
            version: "0.2.0".into(),
            description: String::new(),
            sha256: None,
            url: "packages/linecount-0.2.0.lfp".into(),
        };
        let index = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("fixtures")
            .join("index.toml");
        let resolved = entry.resolve_url(&index.to_string_lossy()).unwrap();
        assert_eq!(
            resolved,
            ResolvedLocation::Local(
                index
                    .parent()
                    .unwrap()
                    .join("packages")
                    .join("linecount-0.2.0.lfp")
            )
        );
        assert_eq!(
            resolved.as_source(),
            index
                .parent()
                .unwrap()
                .join("packages")
                .join("linecount-0.2.0.lfp")
                .to_string_lossy()
        );
        assert!(!resolved.is_remote());

        // A bare file name in the same directory.
        let mut bare_entry = entry.clone();
        bare_entry.url = "linecount-0.2.0.lfp".into();
        assert_eq!(
            bare_entry.resolve_url(&index.to_string_lossy()).unwrap(),
            ResolvedLocation::Local(index.parent().unwrap().join("linecount-0.2.0.lfp"))
        );

        // Absolute https URLs are allowed even in a local index.
        let mut remote_entry = entry.clone();
        remote_entry.url = "https://example.invalid/linecount-0.2.0.lfp".into();
        assert_eq!(
            remote_entry.resolve_url(&index.to_string_lossy()).unwrap(),
            ResolvedLocation::Https("https://example.invalid/linecount-0.2.0.lfp".into())
        );
    }

    #[test]
    fn relative_urls_resolve_against_an_https_index_url() {
        let entry = RepositoryEntry {
            id: "linecount".into(),
            name: String::new(),
            version: "0.2.0".into(),
            description: String::new(),
            sha256: None,
            url: "packages/linecount-0.2.0.lfp".into(),
        };
        for (index, expected) in [
            (
                "https://example.invalid/plugins/index.toml",
                "https://example.invalid/plugins/packages/linecount-0.2.0.lfp",
            ),
            (
                "https://example.invalid/index.toml",
                "https://example.invalid/packages/linecount-0.2.0.lfp",
            ),
            (
                "https://example.invalid",
                "https://example.invalid/packages/linecount-0.2.0.lfp",
            ),
            (
                "https://example.invalid:8443/a/b/index.toml",
                "https://example.invalid:8443/a/b/packages/linecount-0.2.0.lfp",
            ),
            (
                "https://example.invalid/a/index.toml?channel=stable",
                "https://example.invalid/a/packages/linecount-0.2.0.lfp",
            ),
        ] {
            assert_eq!(
                entry.resolve_url(index).unwrap(),
                ResolvedLocation::Https(expected.into()),
                "index {index}"
            );
        }
        // A bare relative file name lands beside the index.
        let mut bare = entry.clone();
        bare.url = "linecount-0.2.0.lfp".into();
        assert_eq!(
            bare.resolve_url("https://example.invalid/plugins/index.toml")
                .unwrap(),
            ResolvedLocation::Https("https://example.invalid/plugins/linecount-0.2.0.lfp".into())
        );
        // Absolute https URLs stay untouched.
        let mut absolute = entry.clone();
        absolute.url = "https://cdn.example.invalid/other/linecount.lfp?token=x".into();
        assert_eq!(
            absolute
                .resolve_url("https://example.invalid/plugins/index.toml")
                .unwrap(),
            ResolvedLocation::Https(
                "https://cdn.example.invalid/other/linecount.lfp?token=x".into()
            )
        );
    }

    #[test]
    fn unusable_entry_urls_are_refused_when_resolved() {
        let local_index = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("repo")
            .join("index.toml");
        let https_index = "https://example.invalid/plugins/index.toml";
        let base = RepositoryEntry {
            id: "linecount".into(),
            name: String::new(),
            version: "0.2.0".into(),
            description: String::new(),
            sha256: None,
            url: String::new(),
        };
        // These are refused before the index kind matters.
        let common = [
            (
                "http://example.invalid/a.lfp",
                true,
                "only https:// URLs are supported",
            ),
            (
                "ftp://example.invalid/a.lfp",
                true,
                "only https:// URLs are supported",
            ),
            ("file:///D:/a.lfp", true, "only https:// URLs are supported"),
            ("//example.invalid/a.lfp", true, "protocol-relative"),
            ("https://user:pw@example.invalid/a.lfp", true, "credentials"),
            ("", true, "empty"),
            (" a.lfp", true, "whitespace"),
            ("a b.lfp", true, "whitespace"),
            ("a\nb.lfp", true, "whitespace or control"),
            ("packages/a.lfp?x=1", true, "?query"),
            ("packages/a.lfp#frag", true, "#fragment"),
        ];
        for (url, both, expected) in common {
            let mut entry = base.clone();
            entry.url = url.into();
            let error = entry
                .resolve_url(&local_index.to_string_lossy())
                .unwrap_err();
            if both {
                assert!(
                    error.contains(expected),
                    "local {url:?}: expected {expected:?} in {error:?}"
                );
            }
            let error = entry.resolve_url(https_index).unwrap_err();
            assert!(
                error.contains(expected),
                "https {url:?}: expected {expected:?} in {error:?}"
            );
        }
        // Relative references stay inside the index directory: `..`, `.` and
        // absolute paths are refused by both backends.
        let escapes = [
            ("../escape.lfp", true, ".. segments"),
            ("packages/../../escape.lfp", true, ".. segments"),
            ("./a.lfp", true, ". segments"),
        ];
        for (url, both, expected) in escapes {
            let mut entry = base.clone();
            entry.url = url.into();
            let error = entry
                .resolve_url(&local_index.to_string_lossy())
                .unwrap_err();
            if both {
                assert!(
                    error.contains(expected),
                    "local {url:?}: expected {expected:?} in {error:?}"
                );
            }
            let error = entry.resolve_url(https_index).unwrap_err();
            assert!(
                error.contains(expected),
                "https {url:?}: expected {expected:?} in {error:?}"
            );
        }
        // Rooted paths are refused for a local index too, and drive-qualified
        // paths are not relative references.
        let mut rooted = base.clone();
        rooted.url = "/abs/a.lfp".into();
        let error = rooted
            .resolve_url(&local_index.to_string_lossy())
            .unwrap_err();
        assert!(
            error.contains("absolute or drive-qualified"),
            "local: {error:?}"
        );
        let error = rooted.resolve_url(https_index).unwrap_err();
        assert!(error.contains("absolute path"), "https: {error:?}");
        let mut drive = base.clone();
        drive.url = r"D:\packages\a.lfp".into();
        let error = drive
            .resolve_url(&local_index.to_string_lossy())
            .unwrap_err();
        #[cfg(windows)]
        assert!(error.contains("absolute or drive-qualified"), "{error:?}");
        let error = drive.resolve_url(https_index).unwrap_err();
        assert!(error.contains("backslashes"), "https index: {error:?}");

        // Only the https backend rejects these: a local path may contain
        // backslashes on Windows and repeated separators collapse there.
        #[cfg(windows)]
        {
            let mut windows_relative = base.clone();
            windows_relative.url = r"packages\a.lfp".into();
            assert!(matches!(
                windows_relative
                    .resolve_url(&local_index.to_string_lossy())
                    .unwrap(),
                ResolvedLocation::Local(_)
            ));
        }
        for (url, expected) in [
            ("packages//a.lfp", "empty path segment"),
            ("packages/../a.lfp", ".. segments"),
            ("packages\\a.lfp", "backslashes"),
        ] {
            let mut entry = base.clone();
            entry.url = url.into();
            let error = entry.resolve_url(https_index).unwrap_err();
            assert!(
                error.contains(expected),
                "https {url:?}: expected {expected:?} in {error:?}"
            );
        }
    }

    #[test]
    fn repository_names_are_restricted() {
        for name in ["local", "Official", "a", "my-repo_2", &"a".repeat(32)] {
            assert!(is_valid_repository_name(name), "{name}");
        }
        for name in [
            "",
            " ",
            "-bad",
            "_bad",
            "has space",
            "slash/name",
            "dot.name",
            &"a".repeat(33),
            "中文",
        ] {
            assert!(!is_valid_repository_name(name), "{name:?}");
        }
        let mut list = RepositoriesFile::new();
        for name in ["", "-bad", "has space", "slash/name"] {
            let error = list
                .add(name, "https://example.invalid/index.toml")
                .unwrap_err();
            assert!(
                error.contains("invalid repository name"),
                "{name:?}: {error}"
            );
        }
        assert!(list.is_empty());
    }

    #[test]
    fn normalize_repository_source_accepts_https_urls_files_and_directories() {
        let tmp = scratch("normalize");
        let repo = tmp.join("myrepo");
        std::fs::create_dir_all(&repo).unwrap();
        let index = repo.join(REPOSITORY_INDEX_FILE);
        std::fs::write(&index, "").unwrap();

        let from_dir = normalize_repository_source(repo.to_str().unwrap()).unwrap();
        assert_eq!(PathBuf::from(&from_dir), index);
        let from_file = normalize_repository_source(index.to_str().unwrap()).unwrap();
        assert_eq!(PathBuf::from(&from_file), index);
        // A relative local source is made absolute.
        let relative = normalize_repository_source("target/verify/this-file-does-not-exist.toml");
        assert!(relative.is_err());
        let error = relative.unwrap_err();
        assert!(
            error.contains("is not an index.toml file or a directory containing index.toml"),
            "{error}"
        );

        assert_eq!(
            normalize_repository_source(" https://example.invalid/index.toml ").unwrap(),
            "https://example.invalid/index.toml"
        );
        for (raw, expected) in [
            (
                "http://example.invalid/index.toml",
                "only https:// URLs are supported",
            ),
            (
                "ftp://example.invalid/index.toml",
                "only https:// URLs are supported",
            ),
            ("file:///D:/index.toml", "only https:// URLs are supported"),
            ("https://", "no host"),
            ("", "source is empty"),
            ("   ", "source is empty"),
        ] {
            let error = normalize_repository_source(raw).unwrap_err();
            assert!(
                error.contains(expected),
                "{raw:?}: expected {expected:?} in {error:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn repositories_roundtrip_save_atomically_and_remove() {
        let tmp = scratch("roundtrip");
        let config = tmp.join("config");
        let list_path = repositories_path(&config);
        assert_eq!(list_path, config.join("plugins").join("repositories.toml"));
        assert_eq!(
            RepositoriesFile::load(&list_path).unwrap(),
            RepositoriesFile::new()
        );

        let repo_dir = tmp.join("repo");
        std::fs::create_dir_all(&repo_dir).unwrap();
        let index = repo_dir.join(REPOSITORY_INDEX_FILE);
        std::fs::write(&index, "").unwrap();

        let mut list = RepositoriesFile::new();
        list.add("local", repo_dir.to_str().unwrap()).unwrap();
        list.add("web", "https://example.invalid/index.toml")
            .unwrap();
        list.add("cdn", "https://example.invalid:8443/plugins/index.toml?x=1")
            .unwrap();
        list.save(&list_path).unwrap();

        let text = std::fs::read_to_string(&list_path).unwrap();
        assert!(text.contains("# LumaFiles plugin repositories."), "{text}");
        assert!(text.contains("[[repo]]"), "{text}");
        assert!(text.contains("name = \"local\""), "{text}");
        assert!(text.contains("name = \"web\""), "{text}");
        assert!(
            text.contains(&format!("source = '{}'", index.display()))
                || text.contains(&format!(
                    "source = \"{}\"",
                    index.to_string_lossy().replace('\\', "\\\\")
                )),
            "{text}"
        );
        assert!(
            text.contains("https://example.invalid/index.toml"),
            "{text}"
        );
        // Saving leaves only the list file (and the existing repo dir).
        let mut names: Vec<String> = std::fs::read_dir(list_path.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["repositories.toml".to_owned()]);

        let loaded = RepositoriesFile::load(&list_path).unwrap();
        assert_eq!(loaded, list);
        assert_eq!(loaded.len(), 3);
        assert_eq!(loaded.repos()[0].name, "local");
        assert_eq!(loaded.repos()[0].source, index.to_string_lossy());
        assert!(loaded.get("web").is_some());
        assert!(loaded.get("absent").is_none());
        assert_eq!(
            RepositoriesFile::from_toml_str(&loaded.to_toml_string().unwrap()).unwrap(),
            loaded
        );

        // A duplicate name is refused, before looking at the new source.
        let error = list
            .add("local", "https://other.invalid/index.toml")
            .unwrap_err();
        assert!(error.contains("already configured"), "{error}");
        assert_eq!(list.get("local").unwrap().source, index.to_string_lossy());
        assert_eq!(list.len(), 3);

        let removed = list.remove("web").unwrap();
        assert_eq!(removed.name, "web");
        assert!(list.remove("web").is_none());
        list.save(&list_path).unwrap();
        let loaded = RepositoriesFile::load(&list_path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert!(loaded.get("web").is_none());

        // All repositories removed: the file is just the header and reloads empty.
        assert!(list.remove("local").is_some());
        assert!(list.remove("cdn").is_some());
        list.save(&list_path).unwrap();
        let empty_text = std::fs::read_to_string(&list_path).unwrap();
        assert!(
            empty_text.starts_with("# LumaFiles plugin repositories."),
            "{empty_text}"
        );
        assert!(
            !empty_text.lines().any(|line| line.trim() == "[[repo]]"),
            "{empty_text}"
        );
        assert!(RepositoriesFile::load(&list_path).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn broken_or_invalid_repository_lists_are_errors_not_empty_lists() {
        let tmp = scratch("broken");
        let path = tmp.join("repositories.toml");
        for (text, expected) in [
            ("repo = [".to_owned(), "malformed"),
            ("[[repo]]\nname = \"a\"\n".to_owned(), "missing field `source`"),
            ("[[repo]]\nname = \"a\"\nsource = \"x\"\nextra = 1\n".to_owned(), "unknown field"),
            ("[[repo]]\nname = \"bad name\"\nsource = \"https://example.invalid/index.toml\"\n".to_owned(), "invalid repository name"),
            ("[[repo]]\nname = \"a\"\nsource = \"relative/index.toml\"\n".to_owned(), "absolute path"),
            ("[[repo]]\nname = \"a\"\nsource = \"http://example.invalid/index.toml\"\n".to_owned(), "only https:// URLs are supported"),
            ("[[repo]]\nname = \"a\"\nsource = \"https://example.invalid/index.toml\"\n\n[[repo]]\nname = \"a\"\nsource = \"https://other.invalid/index.toml\"\n".to_owned(), "listed more than once"),
            ("[[repo]]\nname = \"a\"\nsource = \"\"\n".to_owned(), "source is empty"),
        ] {
            std::fs::write(&path, &text).unwrap();
            let error = RepositoriesFile::load(&path).unwrap_err();
            let rendered = error.to_string();
            assert!(rendered.contains(expected), "expected {expected:?} in {rendered:?}");
            assert!(rendered.contains(&path.display().to_string()), "names the file: {rendered}");
            let in_memory = RepositoriesFile::from_toml_str(&text).unwrap_err();
            assert!(!in_memory.is_empty(), "{text}: {in_memory}");
        }
        // A missing file is an empty list, not an error.
        assert!(
            RepositoriesFile::load(&tmp.join("missing.toml"))
                .unwrap()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn loading_a_local_index_reports_source_context_and_live_reads() {
        let tmp = scratch("load-local");
        let index_path = tmp.join("index.toml");
        let text = format!(
            "version = 1\n\n[[plugin]]\nid = \"linecount\"\nname = \"Line Count\"\nversion = \"0.2.0\"\ndescription = \"Counts lines\"\nsha256 = \"{SHA}\"\nurl = \"linecount-0.2.0.lfp\"\n"
        );
        std::fs::write(&index_path, &text).unwrap();
        let loaded = LoadedRepository::load(index_path.to_str().unwrap()).unwrap();
        assert_eq!(loaded.source(), index_path.to_string_lossy());
        assert_eq!(loaded.index().len(), 1);
        let entry = loaded.index().get("linecount").unwrap();
        assert_eq!(
            entry.resolve_url(loaded.source()).unwrap(),
            ResolvedLocation::Local(tmp.join("linecount-0.2.0.lfp"))
        );

        // The index is read again on every load: an edit is visible at once.
        std::fs::write(&index_path, "version = 1\n").unwrap();
        let reloaded = LoadedRepository::load(index_path.to_str().unwrap()).unwrap();
        assert!(reloaded.index().is_empty());

        // Malformed and invalid indexes name the source.
        std::fs::write(&index_path, "plugin = [").unwrap();
        let error = LoadedRepository::load(index_path.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is malformed"), "{error}");
        assert!(error.contains(&index_path.display().to_string()), "{error}");
        std::fs::write(&index_path, valid_entry("Bad-Id")).unwrap();
        let error = LoadedRepository::load(index_path.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(error.contains("is invalid"), "{error}");
        assert!(error.contains(&index_path.display().to_string()), "{error}");
        std::fs::write(&index_path, "version = 9\n").unwrap();
        let error = LoadedRepository::load(index_path.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(error.contains("unsupported index version 9"), "{error}");

        // A missing local index is a read error naming the source.
        let missing = tmp.join("missing-index.toml");
        let error = LoadedRepository::load(missing.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(error.contains("cannot read repository index"), "{error}");
        assert!(error.contains(&missing.display().to_string()), "{error}");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
