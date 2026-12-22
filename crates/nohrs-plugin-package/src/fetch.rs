//! HTTPS downloads for `.lfp` packages and repository indexes.
//!
//! There is no HTTP client crate in this workspace; downloads go through the
//! system `curl` program (Windows 10+ ships `curl.exe`, Unix systems have
//! `curl`), which also owns TLS certificate verification. The command line is
//! fixed: only `https://` is allowed, redirects must stay on `https://`,
//! TLS is at least 1.2, the transfer is bounded by both a wall-clock timeout
//! and a maximum size, and the result goes to a caller-chosen file. The file
//! is removed again when curl fails, the answer is empty or it is too large,
//! so a refused download never leaves bytes that could be mistaken for a
//! package.
//!
//! Tests and unusual installations can point [`CURL_OVERRIDE_ENV`]
//! (`NOHRS_CURL`) at another curl-compatible program. On Windows a `.cmd` or
//! `.bat` override is run through `cmd.exe /C`, which is how the CLI tests
//! substitute a local HTTPS server without the public network.
//!
//! This is deliberately not a general HTTP client: there is no proxy, auth,
//! custom CA or retry configuration, and no background update check.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

/// Default largest `.lfp` or index download accepted, in bytes (128 MiB).
pub const DEFAULT_MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;

/// Default wall-clock limit for one download, in seconds.
pub const DEFAULT_DOWNLOAD_TIMEOUT_SECONDS: u64 = 120;

/// Environment variable naming a curl-compatible program to use instead of
/// `curl` from `PATH`. Mainly useful for tests and portable installations.
pub const CURL_OVERRIDE_ENV: &str = "NOHRS_CURL";

/// Longest URL accepted, in characters.
pub const MAX_URL_LENGTH: usize = 4096;

/// What can go wrong while validating a URL or downloading a file.
#[derive(Debug, Error)]
pub enum FetchError {
    /// The URL is not an `https://` URL (http, ftp, file, relative, ...).
    #[error("only https:// URLs are supported for remote downloads (got {0:?})")]
    UnsupportedScheme(String),
    /// The URL starts with `https://` but is not a usable URL.
    #[error("invalid https URL {url:?}: {why}")]
    InvalidUrl {
        /// The (possibly shortened) URL that was rejected.
        url: String,
        /// What is wrong with it.
        why: String,
    },
    /// The curl program could not be started at all.
    #[error(
        "cannot download {url}: cannot start {program}: {reason}; install curl or pass a local .lfp file"
    )]
    Spawn {
        /// The URL that was about to be downloaded.
        url: String,
        /// The program that could not be started.
        program: String,
        /// The system's reason.
        reason: String,
    },
    /// curl ran and reported failure.
    #[error("download failed for {url}: {detail}")]
    CommandFailed {
        /// The URL that was being downloaded.
        url: String,
        /// The exit status and whatever curl printed on stderr.
        detail: String,
    },
    /// The download limits are not usable.
    #[error("invalid download limits: {0}")]
    InvalidLimits(String),
    /// A temporary directory for a download could not be prepared.
    #[error("cannot prepare a temporary download: {0}")]
    Temp(String),
    /// A local file or directory for the download could not be prepared.
    #[error("cannot download {url}: {detail}")]
    Io {
        /// The URL that was being downloaded.
        url: String,
        /// The filesystem problem.
        detail: String,
    },
    /// The downloaded file is larger than the limit.
    #[error("download refused for {url}: {bytes} bytes exceeds the {limit}-byte limit")]
    TooLarge {
        /// The URL that was being downloaded.
        url: String,
        /// Size of the file curl wrote.
        bytes: u64,
        /// The limit that was exceeded.
        limit: u64,
    },
    /// curl reported success but wrote nothing usable.
    #[error("download failed for {url}: {detail}")]
    Empty {
        /// The URL that was being downloaded.
        url: String,
        /// What was wrong with the output.
        detail: String,
    },
}

/// Limits applied to one download.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchLimits {
    /// Largest file accepted, in bytes; must be positive.
    pub max_bytes: u64,
    /// Wall-clock limit for the transfer, in seconds; must be positive.
    pub timeout_seconds: u64,
}

impl Default for FetchLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
            timeout_seconds: DEFAULT_DOWNLOAD_TIMEOUT_SECONDS,
        }
    }
}

impl FetchLimits {
    /// Explicit limits; both values must be positive.
    pub fn new(max_bytes: u64, timeout_seconds: u64) -> Self {
        Self {
            max_bytes,
            timeout_seconds,
        }
    }
}

/// A file that was downloaded successfully.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedFile {
    /// The URL that was requested.
    pub url: String,
    /// Where the bytes were written.
    pub path: PathBuf,
    /// Number of bytes written.
    pub bytes: u64,
}

/// A unique temporary directory holding one download, removed on drop.
///
/// The directory is created under the system temporary directory with a
/// name that includes the process id, the time and a counter so a concurrent
/// caller cannot collide with it. `fetch_https` can write into
/// [`Self::path`]; dropping the value deletes the directory and its file.
#[derive(Debug)]
pub struct TempDownload {
    directory: PathBuf,
    file: PathBuf,
}

impl TempDownload {
    /// Creates a fresh temporary directory and an empty destination path.
    pub fn new() -> Result<Self, FetchError> {
        let parent = std::env::temp_dir();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        for attempt in 0..64u32 {
            let directory = parent.join(format!(
                "noh-plugin-download-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&directory) {
                Ok(()) => {
                    let file = directory.join("download.lfp");
                    return Ok(Self { directory, file });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(FetchError::Temp(format!(
                        "cannot create a temporary download directory under {}: {error}",
                        parent.display()
                    )));
                }
            }
        }
        Err(FetchError::Temp(format!(
            "cannot create a unique temporary download directory under {}",
            parent.display()
        )))
    }

    /// The file path inside the temporary directory that the caller owns.
    pub fn path(&self) -> &Path {
        &self.file
    }
}

impl Drop for TempDownload {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// The seam that runs curl. Production code uses [`SystemCurl`]; tests
/// substitute a fake so no test depends on the public network.
pub trait CurlRunner {
    /// Runs `program` with `args`, returning its captured output.
    fn run(&self, program: &OsStr, args: &[OsString]) -> io::Result<Output>;
}

/// Runs the real `curl` program (or the program named by [`CURL_OVERRIDE_ENV`]).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemCurl;

impl CurlRunner for SystemCurl {
    fn run(&self, program: &OsStr, args: &[OsString]) -> io::Result<Output> {
        #[cfg(windows)]
        {
            let path = Path::new(program);
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or("");
            if extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat") {
                return Command::new("cmd.exe")
                    .arg("/D")
                    .arg("/C")
                    .arg(path)
                    .args(args)
                    .output();
            }
        }
        Command::new(program).args(args).output()
    }
}

/// Returns the program the next download will run: `NOHRS_CURL` when set to
/// a non-empty value, otherwise `curl`.
fn curl_program() -> OsString {
    match std::env::var_os(CURL_OVERRIDE_ENV) {
        Some(program) if !program.is_empty() => program,
        _ => OsString::from("curl"),
    }
}

/// Shortens a long string for an error message without splitting a UTF-8
/// character.
fn elide(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut shortened: String = text.chars().take(max_chars.saturating_sub(3)).collect();
    shortened.push_str("...");
    shortened
}

fn invalid_url(url: &str, why: impl Into<String>) -> FetchError {
    FetchError::InvalidUrl {
        url: elide(url, 200),
        why: why.into(),
    }
}

/// Checks that `url` is an absolute `https://` URL with a host and an
/// optional valid port.
///
/// Rejected: every other scheme (`http://`, `ftp://`, `file://`, relative
/// references), a missing or empty host, credentials (`user:pass@host`),
/// whitespace and control characters, backslashes, invalid ports and URLs
/// longer than [`MAX_URL_LENGTH`] characters. Query strings and fragments are
/// allowed; only the URL text is validated here.
pub fn validate_https_url(url: &str) -> Result<(), FetchError> {
    if url.is_empty() {
        return Err(FetchError::UnsupportedScheme(String::new()));
    }
    if url.chars().count() > MAX_URL_LENGTH {
        return Err(invalid_url(
            url,
            format!("the URL is longer than {MAX_URL_LENGTH} characters"),
        ));
    }
    // Leading/trailing whitespace is a caller mistake, not a scheme: report
    // it before splitting off the scheme so `" https://..."` is not mistaken
    // for a non-https URL.
    if url.trim() != url {
        return Err(invalid_url(
            url,
            "it contains whitespace or control characters at the start or end",
        ));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(FetchError::UnsupportedScheme(elide(url, 200)));
    };
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(FetchError::UnsupportedScheme(elide(url, 200)));
    }
    if let Some(character) = url
        .chars()
        .find(|character| character.is_control() || character.is_whitespace())
    {
        return Err(invalid_url(
            url,
            format!(
                "it contains whitespace or control character U+{:04X}",
                u32::from(character)
            ),
        ));
    }
    if url.contains('\\') {
        return Err(invalid_url(
            url,
            "backslashes are not allowed in a URL; write / instead",
        ));
    }

    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err(invalid_url(url, "the URL has no host"));
    }
    if authority.contains('@') {
        return Err(invalid_url(
            url,
            "credentials in a URL are not supported; use a URL without user:password@",
        ));
    }

    let port;
    if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, tail)) = bracketed.split_once(']') else {
            return Err(invalid_url(url, "the IPv6 host has no closing ]"));
        };
        if host.is_empty() {
            return Err(invalid_url(url, "the URL has no host"));
        }
        if !host
            .chars()
            .all(|character| character.is_ascii_hexdigit() || character == ':' || character == '.')
        {
            return Err(invalid_url(
                url,
                format!(
                    "the IPv6 host {host:?} has characters that are not hexadecimal digits, : or ."
                ),
            ));
        }
        port = if tail.is_empty() {
            None
        } else if let Some(port) = tail.strip_prefix(':') {
            Some(port)
        } else {
            return Err(invalid_url(
                url,
                "unexpected characters after the IPv6 host's closing ]",
            ));
        };
    } else {
        let (host, explicit_port) = match authority.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        };
        if host.is_empty() {
            return Err(invalid_url(url, "the URL has no host"));
        }
        if host.contains(':') {
            return Err(invalid_url(
                url,
                "IPv6 addresses must be written in [brackets]",
            ));
        }
        if let Some(character) = host.chars().find(|character| {
            !(character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_'))
        }) {
            return Err(invalid_url(
                url,
                format!("the host contains the invalid character {character:?}"),
            ));
        }
        if !host
            .chars()
            .any(|character| character.is_ascii_alphanumeric())
        {
            return Err(invalid_url(url, "the host has no name"));
        }
        port = explicit_port;
    }
    if let Some(port) = port
        && (port.is_empty()
            || !port.bytes().all(|byte| byte.is_ascii_digit())
            || port.parse::<u16>().map_or(true, |number| number == 0))
    {
        return Err(invalid_url(
            url,
            format!("the port {port:?} is not a number from 1 to 65535"),
        ));
    }
    Ok(())
}

/// The curl argument list for one download. Kept separate so tests can check
/// exactly which flags protect a download.
fn curl_args(url: &str, destination: &Path, limits: &FetchLimits) -> Vec<OsString> {
    let mut args = Vec::new();
    for argument in [
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--tlsv1.2",
        "--fail",
        "--location",
        "--silent",
        "--show-error",
        "--globoff",
        "--max-time",
    ] {
        args.push(OsString::from(argument));
    }
    args.push(OsString::from(limits.timeout_seconds.to_string()));
    args.push(OsString::from("--max-filesize"));
    args.push(OsString::from(limits.max_bytes.to_string()));
    args.push(OsString::from("--output"));
    args.push(destination.as_os_str().to_owned());
    args.push(OsString::from("--url"));
    args.push(OsString::from(url));
    args
}

/// Flattens a curl error line (which can contain newlines) for the CLI's
/// single-line `refused`/`cannot check` output.
fn one_line(text: &str, max_chars: usize) -> String {
    let flattened = text.split_whitespace().collect::<Vec<_>>().join(" ");
    elide(&flattened, max_chars)
}

fn remove_partial(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => {}
    }
}

/// Downloads `url` to `destination` for `curl`-based production use.
///
/// See [`validate_https_url`] for the accepted URLs. `destination` is a file
/// owned by this call: it is overwritten, its parent directory is created if
/// needed, and it is removed when the download fails or is refused for any
/// reason. On success the returned [`FetchedFile`] describes the bytes.
///
/// The `curl` program is `NOHRS_CURL` when set, otherwise `curl` from `PATH`.
/// A missing program is reported as a clear [`FetchError::Spawn`].
pub fn fetch_https(
    url: &str,
    destination: &Path,
    limits: &FetchLimits,
) -> Result<FetchedFile, FetchError> {
    fetch_https_with(url, destination, limits, &SystemCurl)
}

/// [`fetch_https`] with the curl process supplied through a [`CurlRunner`].
///
/// Everything else is identical: the URL and limits are validated before the
/// runner is called, and the destination is checked and cleaned up here, so
/// a test runner only has to emulate writing bytes (or failing) when asked.
pub fn fetch_https_with(
    url: &str,
    destination: &Path,
    limits: &FetchLimits,
    runner: &dyn CurlRunner,
) -> Result<FetchedFile, FetchError> {
    validate_https_url(url)?;
    if limits.max_bytes == 0 || limits.timeout_seconds == 0 {
        return Err(FetchError::InvalidLimits(String::from(
            "max_bytes and timeout_seconds must both be positive",
        )));
    }
    if let Some(parent) = destination.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| FetchError::Io {
            url: url.to_owned(),
            detail: format!(
                "cannot create the destination directory {}: {error}",
                parent.display()
            ),
        })?;
    }
    // A stale file at the destination must never be mistaken for this
    // download: curl may fail before opening its output file.
    remove_partial(destination);

    let program = curl_program();
    let args = curl_args(url, destination, limits);
    let output = match runner.run(program.as_os_str(), &args) {
        Ok(output) => output,
        Err(error) => {
            remove_partial(destination);
            return Err(FetchError::Spawn {
                url: url.to_owned(),
                program: program.to_string_lossy().into_owned(),
                reason: error.to_string(),
            });
        }
    };
    if !output.status.success() {
        remove_partial(destination);
        let status = match output.status.code() {
            Some(code) => format!("curl exited with status {code}"),
            None => String::from("curl was terminated before it exited"),
        };
        let stderr = one_line(&String::from_utf8_lossy(&output.stderr), 500);
        let detail = if stderr.is_empty() {
            status
        } else {
            format!("{status}: {stderr}")
        };
        return Err(FetchError::CommandFailed {
            url: url.to_owned(),
            detail,
        });
    }

    let metadata = match std::fs::metadata(destination) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(FetchError::Empty {
                url: url.to_owned(),
                detail: String::from("curl reported success but wrote no file"),
            });
        }
        Err(error) => {
            remove_partial(destination);
            return Err(FetchError::Io {
                url: url.to_owned(),
                detail: format!(
                    "cannot inspect the downloaded file {}: {error}",
                    destination.display()
                ),
            });
        }
    };
    if !metadata.is_file() {
        remove_partial(destination);
        return Err(FetchError::Empty {
            url: url.to_owned(),
            detail: String::from("curl reported success but the output is not a regular file"),
        });
    }
    let bytes = metadata.len();
    if bytes > limits.max_bytes {
        remove_partial(destination);
        return Err(FetchError::TooLarge {
            url: url.to_owned(),
            bytes,
            limit: limits.max_bytes,
        });
    }
    if bytes == 0 {
        remove_partial(destination);
        return Err(FetchError::Empty {
            url: url.to_owned(),
            detail: String::from("curl reported success but wrote an empty file"),
        });
    }
    Ok(FetchedFile {
        url: url.to_owned(),
        path: destination.to_path_buf(),
        bytes,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]
mod tests {
    use super::*;
    use std::process::ExitStatus;

    fn scratch(name: &str) -> PathBuf {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join(format!(
                "plugin-package-fetch-{name}-{}",
                std::process::id()
            ));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn exit_status(code: i32) -> ExitStatus {
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt as _;
            ExitStatus::from_raw(code as u32)
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt as _;
            ExitStatus::from_raw(code)
        }
    }

    fn output(code: i32, stderr: &str) -> Output {
        Output {
            status: exit_status(code),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        }
    }

    /// A fake curl: the closure decides what to do with the program name and
    /// arguments (usually: write bytes to `--output`).
    type FakeBehavior = Box<dyn Fn(&OsStr, &[OsString]) -> io::Result<Output>>;

    struct FakeCurl {
        behavior: FakeBehavior,
    }

    impl FakeCurl {
        fn new<F>(behavior: F) -> Self
        where
            F: Fn(&OsStr, &[OsString]) -> io::Result<Output> + 'static,
        {
            Self {
                behavior: Box::new(behavior),
            }
        }
    }

    impl CurlRunner for FakeCurl {
        fn run(&self, program: &OsStr, args: &[OsString]) -> io::Result<Output> {
            (self.behavior)(program, args)
        }
    }

    fn argument<'a>(args: &'a [OsString], flag: &str) -> &'a OsStr {
        let index = args
            .iter()
            .position(|argument| argument == flag)
            .unwrap_or_else(|| panic!("{flag} is in {args:?}"));
        &args[index + 1]
    }

    fn output_path(args: &[OsString]) -> PathBuf {
        PathBuf::from(argument(args, "--output"))
    }

    #[test]
    fn https_urls_with_hosts_ports_queries_and_ipv6_are_accepted() {
        for url in [
            "https://example.invalid/linecount-0.2.0.lfp",
            "https://example.invalid:8443/a/b/index.toml?x=1#section",
            "HTTPS://Example.Invalid/Path",
            "https://localhost/a.lfp",
            "https://127.0.0.1:9/a.lfp",
            "https://[::1]/a.lfp",
            "https://[2001:db8::1]:443/a.lfp",
            "https://host_with_underscore.example/a",
        ] {
            assert!(validate_https_url(url).is_ok(), "{url} should be accepted");
        }
    }

    #[test]
    fn non_https_schemes_are_refused_with_the_https_only_message() {
        for url in [
            "http://example.invalid/a.lfp",
            "HTTP://example.invalid/a.lfp",
            "ftp://example.invalid/a.lfp",
            "file:///D:/packages/a.lfp",
            "file://server/share/a.lfp",
            "https:/example.invalid/a.lfp",
            "example.invalid/a.lfp",
            r"D:\packages\a.lfp",
            "",
        ] {
            let error = validate_https_url(url).unwrap_err();
            assert!(
                matches!(error, FetchError::UnsupportedScheme(_)),
                "{url}: {error:?}"
            );
            assert!(
                error
                    .to_string()
                    .contains("only https:// URLs are supported"),
                "{url}: {error}"
            );
        }
    }

    #[test]
    fn malformed_https_urls_are_refused_with_specific_reasons() {
        let cases = [
            ("https://", "no host"),
            ("https:///a.lfp", "no host"),
            ("https://:443/a.lfp", "no host"),
            ("https://user@example.invalid/a.lfp", "credentials"),
            ("https://user:secret@example.invalid/a.lfp", "credentials"),
            ("https://example.invalid/a b.lfp", "whitespace or control"),
            ("https://example.invalid/a\nb.lfp", "whitespace or control"),
            ("https://example.invalid/a\tb.lfp", "whitespace or control"),
            (" https://example.invalid/a.lfp", "whitespace or control"),
            ("https://example.invalid/a.lfp ", "whitespace or control"),
            (r"https://example.invalid\a.lfp", "backslashes"),
            ("https://example.invalid:0/a.lfp", "port"),
            ("https://example.invalid:65536/a.lfp", "port"),
            ("https://example.invalid:abc/a.lfp", "port"),
            ("https://example.invalid:/a.lfp", "port"),
            ("https://exa mple.invalid/a.lfp", "whitespace or control"),
            ("https://exa<mple.invalid/a.lfp", "invalid character"),
            ("https://[::1/a.lfp", "closing ]"),
            ("https://[zz]/a.lfp", "hexadecimal"),
            ("https://[::1]extra/a.lfp", "after the IPv6 host"),
            ("https://./a.lfp", "no name"),
        ];
        for (url, expected) in cases {
            let error = validate_https_url(url).unwrap_err();
            assert!(
                matches!(error, FetchError::InvalidUrl { .. }),
                "{url}: {error:?}"
            );
            assert!(
                error.to_string().contains(expected),
                "{url}: expected {expected:?} in {error}"
            );
        }
        let long = format!("https://example.invalid/{}", "a".repeat(MAX_URL_LENGTH));
        let error = validate_https_url(&long).unwrap_err();
        assert!(matches!(error, FetchError::InvalidUrl { .. }));
        assert!(error.to_string().contains("longer than"), "{error}");
    }

    #[test]
    fn a_successful_download_writes_the_file_and_uses_bounded_curl_flags() {
        let directory = scratch("success");
        let destination = directory.join("downloads").join("package.lfp");
        let payload = b"fake lfp bytes for the success case".to_vec();
        let expected_payload = payload.clone();
        let fake = FakeCurl::new(move |program: &OsStr, args: &[OsString]| {
            assert_eq!(program, OsStr::new("curl"));
            let rendered: Vec<String> = args
                .iter()
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect();
            for required in [
                "--proto",
                "=https",
                "--proto-redir",
                "=https",
                "--tlsv1.2",
                "--fail",
                "--location",
                "--silent",
                "--show-error",
                "--globoff",
                "--max-time",
                "30",
                "--max-filesize",
                "1024",
                "--output",
                "--url",
                "https://example.invalid/releases/linecount-0.2.0.lfp?x=1",
            ] {
                assert!(
                    rendered.iter().any(|argument| argument == required),
                    "missing {required:?} in {rendered:?}"
                );
            }
            let url = argument(args, "--url").to_string_lossy().into_owned();
            assert_eq!(
                url,
                "https://example.invalid/releases/linecount-0.2.0.lfp?x=1"
            );
            std::fs::write(output_path(args), &expected_payload).unwrap();
            Ok(output(0, ""))
        });
        let limits = FetchLimits::new(1024, 30);
        let fetched = fetch_https_with(
            "https://example.invalid/releases/linecount-0.2.0.lfp?x=1",
            &destination,
            &limits,
            &fake,
        )
        .unwrap();
        assert_eq!(
            fetched.url,
            "https://example.invalid/releases/linecount-0.2.0.lfp?x=1"
        );
        assert_eq!(fetched.path, destination);
        assert_eq!(fetched.bytes, payload.len() as u64);
        assert_eq!(std::fs::read(&destination).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn non_https_urls_are_refused_before_curl_runs() {
        let directory = scratch("refused-before-run");
        let destination = directory.join("package.lfp");
        let fake = FakeCurl::new(|_: &OsStr, _: &[OsString]| {
            panic!("curl must not run for a non-https URL")
        });
        for url in [
            "http://example.invalid/a.lfp",
            "ftp://example.invalid/a.lfp",
            "file:///D:/a.lfp",
        ] {
            let error =
                fetch_https_with(url, &destination, &FetchLimits::default(), &fake).unwrap_err();
            assert!(
                matches!(error, FetchError::UnsupportedScheme(_)),
                "{error:?}"
            );
        }
        assert!(!destination.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_failing_curl_reports_its_status_and_stderr_and_deletes_the_partial_file() {
        let directory = scratch("curl-failure");
        let destination = directory.join("package.lfp");
        let fake = FakeCurl::new(|_: &OsStr, args: &[OsString]| {
            std::fs::write(output_path(args), b"partial bytes").unwrap();
            Ok(output(
                22,
                "curl: (22) The requested URL returned error: 404\nsecond line\n",
            ))
        });
        let error = fetch_https_with(
            "https://example.invalid/missing.lfp",
            &destination,
            &FetchLimits::default(),
            &fake,
        )
        .unwrap_err();
        assert!(
            matches!(error, FetchError::CommandFailed { .. }),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(
            text.contains("download failed for https://example.invalid/missing.lfp"),
            "{text}"
        );
        assert!(text.contains("curl exited with status 22"), "{text}");
        assert!(text.contains("returned error: 404"), "{text}");
        assert!(text.contains("second line"), "{text}");
        assert!(!text.contains('\n'), "one line for the CLI: {text}");
        assert!(!destination.exists(), "a failed download leaves no file");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_missing_curl_program_is_a_clear_error_not_a_panic() {
        let directory = scratch("missing-curl");
        let destination = directory.join("package.lfp");
        let fake = FakeCurl::new(|_: &OsStr, _: &[OsString]| {
            Err(io::Error::new(io::ErrorKind::NotFound, "program not found"))
        });
        let error = fetch_https_with(
            "https://example.invalid/a.lfp",
            &destination,
            &FetchLimits::default(),
            &fake,
        )
        .unwrap_err();
        assert!(matches!(error, FetchError::Spawn { .. }), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("cannot start curl"), "{text}");
        assert!(
            text.contains("install curl or pass a local .lfp file"),
            "{text}"
        );
        assert!(!destination.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn an_oversized_download_is_refused_and_deleted() {
        let directory = scratch("too-large");
        let destination = directory.join("package.lfp");
        let fake = FakeCurl::new(|_: &OsStr, args: &[OsString]| {
            std::fs::write(output_path(args), vec![b'x'; 33]).unwrap();
            Ok(output(0, ""))
        });
        let limits = FetchLimits::new(32, 30);
        let error = fetch_https_with(
            "https://example.invalid/big.lfp",
            &destination,
            &limits,
            &fake,
        )
        .unwrap_err();
        assert!(
            matches!(
                error,
                FetchError::TooLarge {
                    bytes: 33,
                    limit: 32,
                    ..
                }
            ),
            "{error:?}"
        );
        let text = error.to_string();
        assert!(
            text.contains("33 bytes exceeds the 32-byte limit"),
            "{text}"
        );
        assert!(!destination.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn an_empty_or_missing_answer_is_refused_and_a_stale_file_is_removed_first() {
        let directory = scratch("empty");
        let destination = directory.join("package.lfp");
        std::fs::write(&destination, b"stale bytes from an earlier run").unwrap();
        let fake = FakeCurl::new(|_: &OsStr, _: &[OsString]| Ok(output(0, "")));
        let error = fetch_https_with(
            "https://example.invalid/empty.lfp",
            &destination,
            &FetchLimits::default(),
            &fake,
        )
        .unwrap_err();
        assert!(matches!(error, FetchError::Empty { .. }), "{error:?}");
        assert!(error.to_string().contains("wrote no file"), "{error}");
        assert!(!destination.exists(), "the stale file is gone");
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_zero_byte_answer_is_refused_with_a_clear_message() {
        let directory = scratch("zero");
        let destination = directory.join("package.lfp");
        let fake = FakeCurl::new(|_: &OsStr, args: &[OsString]| {
            std::fs::write(output_path(args), b"").unwrap();
            Ok(output(0, ""))
        });
        let error = fetch_https_with(
            "https://example.invalid/zero.lfp",
            &destination,
            &FetchLimits::default(),
            &fake,
        )
        .unwrap_err();
        assert!(matches!(error, FetchError::Empty { .. }), "{error:?}");
        assert!(error.to_string().contains("empty file"), "{error}");
        assert!(!destination.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn zero_limits_are_rejected_before_curl_runs() {
        let directory = scratch("limits");
        let destination = directory.join("package.lfp");
        let fake =
            FakeCurl::new(|_: &OsStr, _: &[OsString]| panic!("curl must not run with zero limits"));
        for limits in [
            FetchLimits::new(0, 30),
            FetchLimits::new(1024, 0),
            FetchLimits::new(0, 0),
        ] {
            let error = fetch_https_with(
                "https://example.invalid/a.lfp",
                &destination,
                &limits,
                &fake,
            )
            .unwrap_err();
            assert!(matches!(error, FetchError::InvalidLimits(_)), "{error:?}");
        }
        assert!(!destination.exists());
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_temp_download_directory_is_unique_and_removed_on_drop() {
        let first = TempDownload::new().unwrap();
        let second = TempDownload::new().unwrap();
        assert_ne!(first.path(), second.path());
        assert!(first.path().parent().unwrap().is_dir());
        std::fs::write(first.path(), b"temporary bytes").unwrap();
        let directory = first.path().parent().unwrap().to_path_buf();
        drop(first);
        assert!(
            !directory.exists(),
            "dropping removes the temporary directory"
        );
        assert!(second.path().parent().unwrap().is_dir());
        let second_directory = second.path().parent().unwrap().to_path_buf();
        drop(second);
        assert!(!second_directory.exists());
    }

    /// Manual smoke test for the real system `curl`/TLS path. Ignored by
    /// default so the suite never depends on the public network; run with
    /// `cargo test -p nohrs-plugin-package real_https_download_smoke -- --ignored`.
    #[test]
    #[ignore = "manual: downloads a small public HTTPS file through the real system curl"]
    fn real_https_download_smoke() {
        let temp = TempDownload::new().unwrap();
        let url = "https://raw.githubusercontent.com/rust-lang/rust/master/README.md";
        let limits = FetchLimits::new(1024 * 1024, 60);
        let fetched = fetch_https(url, temp.path(), &limits).unwrap();
        assert_eq!(fetched.url, url);
        assert!(fetched.bytes > 100, "unexpectedly small body: {fetched:?}");
        let bytes = std::fs::read(temp.path()).unwrap();
        assert_eq!(bytes.len() as u64, fetched.bytes);
        let body = String::from_utf8_lossy(&bytes);
        assert!(
            body.to_lowercase().contains("rust"),
            "not the README: {body}"
        );
    }
}
