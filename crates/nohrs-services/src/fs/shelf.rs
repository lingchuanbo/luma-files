//! The shelf: paths the user parks for a moment, kept across restarts.
//!
//! A shelf holds addresses, not files. Dragging a folder onto it or sending a
//! selection there writes the path into one text file in the data directory
//! (`shelf.txt`, one absolute path per line — Windows file names cannot contain
//! a newline, so the format needs no escaping); opening a row goes to the path,
//! removing a row forgets it, and nothing on disk is copied or moved.
//!
//! The list is bounded and de-duplicated: a shelf is a working set, and two
//! copies of the same folder on it are one row.

use std::io;
use std::path::{Path, PathBuf};

use crate::fs::atomic;

/// How many paths a shelf holds; beyond this the oldest is dropped.
pub const MAX_ENTRIES: usize = 200;

/// One shelf, read from `file` and written back to it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shelf {
    file: PathBuf,
    entries: Vec<PathBuf>,
}

impl Shelf {
    /// The shelf in the data directory (`shelf.txt`).
    pub fn open() -> Self {
        Self::at(nohrs_core::config::paths::data_dir().join("shelf.txt"))
    }

    /// The shelf stored at `file`; a missing or unreadable file is an empty
    /// shelf rather than an error, because a shelf is never required to start.
    pub fn at(file: PathBuf) -> Self {
        let entries = read_entries(&file);
        Self { file, entries }
    }

    /// The paths on the shelf, most recently added first.
    pub fn entries(&self) -> &[PathBuf] {
        &self.entries
    }

    /// Adds `paths`, newest first, skipping ones already there (compared the
    /// way Windows compares names: without case) and dropping the oldest when
    /// the shelf is full. Returns how many rows were actually added.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let mut added = 0;
        for path in paths {
            if path.as_os_str().is_empty() {
                continue;
            }
            if self.contains(&path) {
                continue;
            }
            self.entries.insert(0, path);
            added += 1;
            if self.entries.len() > MAX_ENTRIES {
                self.entries.truncate(MAX_ENTRIES);
            }
        }
        added
    }

    /// Whether the shelf already lists `path`.
    pub fn contains(&self, path: &Path) -> bool {
        self.entries.iter().any(|entry| same_path(entry, path))
    }

    /// Drops one row; `false` when it was not there.
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| !same_path(entry, path));
        self.entries.len() != before
    }

    /// Drops every row.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Forgets the rows whose path is gone (a folder deleted while it was on
    /// the shelf). Returns how many were dropped.
    pub fn prune_missing(&mut self) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.exists());
        before - self.entries.len()
    }

    /// Writes the shelf back: one path per line, whole file replaced atomically
    /// so a crash cannot leave half a row behind.
    pub fn save(&self) -> io::Result<()> {
        let contents = self
            .entries
            .iter()
            .map(|entry| entry.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n");
        atomic::write_atomically(&self.file, &contents).map(|_| ())
    }

    /// Where this shelf is stored.
    pub fn file(&self) -> &Path {
        &self.file
    }
}

fn read_entries(file: &Path) -> Vec<PathBuf> {
    // Reading a small text file at startup and on each change; blocking here is
    // what the callers expect (they run it on a background thread).
    #[allow(clippy::disallowed_methods)]
    let contents = std::fs::read_to_string(file).unwrap_or_default();
    contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .take(MAX_ENTRIES)
        .collect()
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("nohrs-shelf-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_saved_shelf_comes_back_in_its_order() {
        let file = temporary("roundtrip");
        let _ = std::fs::remove_file(&file);
        let mut shelf = Shelf::at(file.clone());
        assert_eq!(
            shelf.add(vec![PathBuf::from(r"C:\one"), PathBuf::from(r"C:\two")]),
            2
        );
        // Newest first.
        assert_eq!(shelf.entries()[0], PathBuf::from(r"C:\two"));
        shelf.save().unwrap();
        let read = Shelf::at(file.clone());
        assert_eq!(read.entries(), shelf.entries());
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(file.with_extension("tmp"));
    }

    #[test]
    fn the_same_path_is_one_row() {
        let file = temporary("dedupe");
        let mut shelf = Shelf::at(file);
        assert_eq!(shelf.add(vec![PathBuf::from(r"C:\Users\a")]), 1);
        assert_eq!(shelf.add(vec![PathBuf::from(r"C:\Users\a")]), 0);
        if cfg!(windows) {
            // Windows compares names without case.
            assert_eq!(shelf.add(vec![PathBuf::from(r"c:\users\A")]), 0);
        }
        assert_eq!(shelf.entries().len(), 1);
    }

    #[test]
    fn the_shelf_is_bounded_and_drops_the_oldest() {
        let file = temporary("cap");
        let mut shelf = Shelf::at(file);
        let paths: Vec<PathBuf> = (0..MAX_ENTRIES + 50)
            .map(|index| PathBuf::from(format!(r"C:\item-{index}")))
            .collect();
        shelf.add(paths);
        assert_eq!(shelf.entries().len(), MAX_ENTRIES);
        // The last added is at the front, the first ones were dropped.
        assert_eq!(
            shelf.entries()[0],
            PathBuf::from(format!(r"C:\item-{}", MAX_ENTRIES + 49))
        );
    }

    #[test]
    fn removing_and_clearing_rows_works() {
        let file = temporary("remove");
        let mut shelf = Shelf::at(file);
        shelf.add(vec![PathBuf::from(r"C:\a"), PathBuf::from(r"C:\b")]);
        assert!(shelf.remove(Path::new(r"C:\a")));
        assert!(!shelf.remove(Path::new(r"C:\a")));
        assert_eq!(shelf.entries().len(), 1);
        shelf.clear();
        assert!(shelf.entries().is_empty());
    }

    #[test]
    fn pruning_forgets_paths_that_are_gone() {
        let file = temporary("prune");
        let mut shelf = Shelf::at(file);
        shelf.add(vec![
            std::env::temp_dir(),
            std::env::temp_dir().join("definitely-not-there-12345"),
        ]);
        assert_eq!(shelf.prune_missing(), 1);
        assert_eq!(shelf.entries().len(), 1);
    }

    #[test]
    fn an_unreadable_shelf_is_simply_empty() {
        let shelf = Shelf::at(temporary("missing"));
        assert!(shelf.entries().is_empty());
    }
}
