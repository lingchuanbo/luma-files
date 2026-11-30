//! Starting the preview in a process of its own.
//!
//! `LumaPreview.exe` ships beside the explorer (installer, portable folder, CI
//! artifact) and draws one file in its own window. Keeping it separate is the
//! point: a thumbnail or codec that takes its process down takes the preview
//! with it, never the file manager.

use std::path::{Path, PathBuf};

/// The preview program that sits next to `current` (this binary), when the
/// build put one there.
pub(crate) fn binary_beside(current: &Path) -> Option<PathBuf> {
    let directory = current.parent()?;
    let name = if cfg!(windows) {
        "LumaPreview.exe"
    } else {
        "LumaPreview"
    };
    let candidate = directory.join(name);
    candidate.is_file().then_some(candidate)
}

/// The preview program beside the running program, for the modules that start
/// it with arguments of their own (the embedded host does).
pub fn binary_beside_public(current: &Path) -> Option<PathBuf> {
    binary_beside(current)
}

/// Opens `path` in the out-of-process preview. Errors are for the status bar:
/// a build without the separate binary says so instead of doing nothing.
pub fn open_in_new_process(path: &str) -> Result<(), String> {
    let current = std::env::current_exe().map_err(|error| error.to_string())?;
    let Some(binary) = binary_beside(&current) else {
        return Err("找不到 LumaPreview 程序（它应与主程序在同一文件夹）".to_string());
    };
    std::process::Command::new(binary)
        .arg(path)
        .spawn()
        .map(|_child| ())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    // The fixture writes a file; there is no worker thread here.
    #![allow(clippy::disallowed_methods)]

    use super::binary_beside;

    #[test]
    fn the_preview_is_looked_for_beside_this_binary_only() {
        let folder = tempfile::tempdir().expect("temp folder");
        let current = folder.path().join("LumaFiles.exe");
        assert_eq!(binary_beside(&current), None, "nothing beside it yet");

        let sibling = folder.path().join(if cfg!(windows) {
            "LumaPreview.exe"
        } else {
            "LumaPreview"
        });
        std::fs::write(&sibling, b"x").expect("write");
        assert_eq!(binary_beside(&current), Some(sibling));
    }
}
