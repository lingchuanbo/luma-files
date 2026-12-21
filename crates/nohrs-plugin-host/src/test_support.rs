//! Small temporary-directory helper for unit tests.
//!
//! The environment `tempfile` would use (`%TEMP%`) can be restricted in CI
//! sandboxes, so tests keep their scratch directories under the repository's
//! ignored `target/verify/` tree instead.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// A uniquely named directory below `target/verify/p4-host-tests`, removed on
/// drop.
pub(crate) struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Create a fresh directory for one test.
    pub(crate) fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("target")
            .join("verify")
            .join("p4-host-tests")
            .join(format!("{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).expect("create test scratch directory");
        Self { path }
    }

    /// The directory path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
