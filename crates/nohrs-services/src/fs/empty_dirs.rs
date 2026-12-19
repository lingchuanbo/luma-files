//! Removing empty directories, for the folder menu's "delete empty folders".
//!
//! The prune walks the chosen folder bottom-up: a directory that is empty
//! after its own empty subdirectories are gone is removed, so a branch made
//! only of empty directories disappears whole, and the chosen folder itself
//! goes too when nothing is left in it. Files are never touched, and links
//! and junctions are neither entered nor removed.

use std::fs;
use std::path::Path;

/// What one prune did. `failed` counts directories that could not be read or
/// removed; `first_error` carries the first of those reasons for the footer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PruneReport {
    /// Empty directories removed, including `root` itself when it went.
    pub removed: usize,
    /// Directories that could not be read or removed.
    pub failed: usize,
    /// The first failure's reason, for the footer.
    pub first_error: Option<String>,
}

/// Whether `path` may be the root of a prune: it must have a parent, so a
/// drive root or a share root is never a candidate.
pub fn is_prunable_root(path: &Path) -> bool {
    path.parent()
        .is_some_and(|parent| !parent.as_os_str().is_empty())
}

/// Removes every empty directory under `root`, then `root` itself when it
/// ended up empty. Returns what was removed and what could not be.
pub fn prune_empty_dirs(root: &Path) -> PruneReport {
    let mut report = PruneReport::default();
    if !is_prunable_root(root) {
        fail(&mut report, "refusing to remove a root directory");
        return report;
    }
    match fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() && !is_link(&metadata) => {
            prune_dir(root, &mut report);
        }
        Ok(_) => fail(
            &mut report,
            &format!("{} is not a plain directory", root.display()),
        ),
        Err(error) => fail(&mut report, &format!("{}: {error}", root.display())),
    }
    report
}

/// Prunes one directory and answers whether it was removed. `true` means the
/// directory is gone, so its parent may become empty in turn.
fn prune_dir(dir: &Path, report: &mut PruneReport) -> bool {
    let mut children = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            fail(report, &format!("{}: {error}", dir.display()));
            return false;
        }
    };
    for entry in entries {
        match entry {
            Ok(entry) => children.push(entry.path()),
            Err(error) => {
                fail(report, &format!("{}: {error}", dir.display()));
                return false;
            }
        }
    }
    for child in &children {
        let metadata = match fs::symlink_metadata(child) {
            Ok(metadata) => metadata,
            Err(error) => {
                fail(report, &format!("{}: {error}", child.display()));
                continue;
            }
        };
        // A link or junction that happens to point at an empty directory is
        // somebody else's tree; never walk into it and never remove it.
        if metadata.is_dir() && !is_link(&metadata) {
            prune_dir(child, report);
        }
    }
    // Read again rather than trusting the list above: an entry that failed to
    // stat is still an entry, and a file that appeared meanwhile must keep the
    // directory alive. Only an empty, fully readable directory is removed.
    let empty = match fs::read_dir(dir) {
        Ok(mut entries) => match entries.next() {
            None => true,
            Some(Err(error)) => {
                fail(report, &format!("{}: {error}", dir.display()));
                false
            }
            Some(Ok(_)) => false,
        },
        Err(error) => {
            fail(report, &format!("{}: {error}", dir.display()));
            false
        }
    };
    if !empty {
        return false;
    }
    match fs::remove_dir(dir) {
        Ok(()) => {
            report.removed += 1;
            true
        }
        Err(error) => {
            fail(report, &format!("{}: {error}", dir.display()));
            false
        }
    }
}

fn fail(report: &mut PruneReport, message: &str) {
    report.failed += 1;
    if report.first_error.is_none() {
        report.first_error = Some(message.to_string());
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || is_reparse_point(metadata)
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    // The fixtures write files; there is no worker thread here.
    #![allow(clippy::disallowed_methods)]

    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nohrs-empty-dirs-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_empty_root_is_removed() {
        let root = scratch("empty-root");
        let report = prune_empty_dirs(&root);
        assert_eq!(
            report,
            PruneReport {
                removed: 1,
                failed: 0,
                first_error: None
            }
        );
        assert!(!root.exists(), "the chosen folder itself is gone");
    }

    #[test]
    fn files_survive_and_only_the_empty_branches_go() {
        let root = scratch("mixed");
        let keep = root.join("keep.txt");
        fs::write(&keep, b"keep").unwrap();
        fs::create_dir_all(root.join("empty_a")).unwrap();
        fs::create_dir_all(root.join("empty_b").join("nested")).unwrap();
        fs::create_dir_all(root.join("branch").join("empty_c")).unwrap();
        fs::create_dir_all(root.join("branch").join("empty_d")).unwrap();
        fs::create_dir_all(root.join("branch").join("deep").join("empty_e")).unwrap();
        fs::write(root.join("branch").join("file.txt"), b"file").unwrap();

        let report = prune_empty_dirs(&root);
        assert_eq!(report.removed, 7, "the empty branches and their parents");
        assert_eq!(report.failed, 0);
        assert!(keep.exists(), "a file directly in the root is untouched");
        assert!(root.join("branch").join("file.txt").exists());
        for gone in [
            "empty_a",
            "empty_b",
            "branch/empty_c",
            "branch/empty_d",
            "branch/deep",
            "branch/deep/empty_e",
        ] {
            assert!(!root.join(gone).exists(), "{gone} should be gone");
        }
        assert!(root.exists(), "the root still holds files");
        assert!(
            root.join("branch").exists(),
            "the branch still holds a file"
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_root_holding_only_empty_folders_disappears_whole() {
        let root = scratch("only-empty");
        fs::create_dir_all(root.join("a").join("b")).unwrap();
        fs::create_dir_all(root.join("c")).unwrap();
        let report = prune_empty_dirs(&root);
        assert_eq!(report.removed, 4);
        assert_eq!(report.failed, 0);
        assert!(!root.exists());
    }

    #[test]
    fn root_guards_refuse_drive_and_share_roots() {
        assert!(!is_prunable_root(Path::new("/")));
        assert!(is_prunable_root(Path::new("/tmp/folder")));
        #[cfg(windows)]
        {
            assert!(!is_prunable_root(Path::new("C:\\")));
            assert!(is_prunable_root(Path::new("C:\\folder")));
        }
        let report = prune_empty_dirs(Path::new("/"));
        assert_eq!(report.removed, 0);
        assert_eq!(report.failed, 1);
        assert!(report.first_error.is_some());
    }

    fn plain_file_root() -> PathBuf {
        let root = scratch("file-root");
        let file = root.join("not-a-folder");
        fs::write(&file, b"x").unwrap();
        file
    }

    #[test]
    fn a_file_is_not_a_prunable_directory() {
        let file = plain_file_root();
        let report = prune_empty_dirs(&file);
        assert_eq!(report.removed, 0);
        assert_eq!(report.failed, 1);
        assert!(file.exists());
        fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_an_empty_directory_is_left_alone() {
        use std::os::unix::fs::symlink;

        let root = scratch("link-root");
        let target = scratch("link-target");
        symlink(&target, root.join("link")).unwrap();
        let report = prune_empty_dirs(&root);
        assert_eq!(report.removed, 0, "the link is not an empty directory");
        assert!(root.join("link").symlink_metadata().is_ok());
        assert!(target.exists(), "the linked directory is never touched");
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&target).unwrap();
    }
}
