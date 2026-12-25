//! An archive browsed as if it were a folder.
//!
//! The address is `arc:<the file on disk>|<the path inside it>`, the part
//! after the bar empty for the archive itself (`arc:C:\a.zip`, then
//! `arc:C:\a.zip|docs`). A Windows path cannot hold a `|`, so one bar is
//! enough to tell the two halves apart — no escaping, and the address can be
//! kept in the tab history like any folder's.
//!
//! The entries come from the same reader the preview pane uses
//! ([`super::preview_listing::archive_entries`]): zip here, the rest through
//! 7-Zip or `tar.exe`. Nothing is decompressed to list a folder; opening a
//! file inside one is left to the preview, which asks for the entry itself.

use std::path::{Path, PathBuf};

use nohrs_services::fs::listing::FileEntryDto;

use super::preview_listing::{hidden_command, seven_zip};

/// What an archive address starts with.
pub(crate) const PREFIX: &str = "arc:";

/// The address of `inner` inside `archive`; an empty `inner` is the archive's
/// own root.
pub(crate) fn location(archive: &str, inner: &str) -> String {
    if inner.is_empty() {
        format!("{PREFIX}{archive}")
    } else {
        format!("{PREFIX}{archive}|{}", inner.trim_matches('/'))
    }
}

/// The archive file and the path inside it, for an archive address; `None`
/// for any other path.
pub(crate) fn split(address: &str) -> Option<(&str, &str)> {
    let rest = address.strip_prefix(PREFIX)?;
    match rest.split_once('|') {
        Some((archive, inner)) => Some((archive, inner)),
        None => Some((rest, "")),
    }
}

/// Where "up" leads from an archive address: the folder holding the archive
/// from its root, the folder above it from anywhere inside.
pub(crate) fn parent(address: &str) -> Option<String> {
    let (archive, inner) = split(address)?;
    match inner.trim_matches('/').rsplit_once('/') {
        Some((parent, _)) => Some(location(archive, parent)),
        None => {
            if inner.trim_matches('/').is_empty() {
                Path::new(archive)
                    .parent()
                    .map(|parent| parent.to_string_lossy().into_owned())
            } else {
                Some(location(archive, ""))
            }
        }
    }
}

/// Whether `path` is a file this program can look inside, by its extension.
/// An archive address is not one (a zip inside a zip is a file to open later,
/// not an archive to walk into).
pub(crate) fn is_archive_file(path: &str) -> bool {
    if path.starts_with(PREFIX) {
        return false;
    }
    let extension = Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase();
    matches!(
        extension.as_str(),
        "zip" | "rar" | "7z" | "tar" | "tgz" | "gz" | "xz" | "bz2" | "zst" | "cab" | "iso"
    )
}

/// The rows of the folder at `address`: the archive's root, or one folder
/// inside it. Read off the UI thread, like any other folder.
pub(crate) fn read_folder(address: &str) -> Result<Vec<FileEntryDto>, String> {
    let Some((archive, inner)) = split(address) else {
        return Err(format!("not an archive address: {address}"));
    };
    if !Path::new(archive).is_file() {
        return Err(format!("{archive} is not a file"));
    }
    let entries = super::preview_listing::archive_entries(Path::new(archive))?;
    let inner = inner.trim_matches('/');

    // The entries under the folder being listed, each as the first name on
    // its way to the entry: a folder when it carries a slash after that.
    let mut folders: Vec<String> = Vec::new();
    let mut files: Vec<(String, u64)> = Vec::new();
    for (name, is_dir, size) in entries {
        let path = name.replace('\\', "/");
        let path = path.trim_matches('/');
        if path.is_empty() {
            continue;
        }
        let rest = if inner.is_empty() {
            path
        } else {
            let Some(rest) = path.strip_prefix(inner) else {
                continue;
            };
            // The folder's own line (`docs/`) is not one of its children.
            let Some(rest) = rest.strip_prefix('/') else {
                continue;
            };
            rest
        };
        if rest.is_empty() {
            continue;
        }
        match rest.split_once('/') {
            Some((folder, _)) => {
                if !folders.iter().any(|kept| kept == folder) {
                    folders.push(folder.to_string());
                }
            }
            None => {
                if is_dir {
                    if !folders.iter().any(|kept| kept == rest) {
                        folders.push(rest.to_string());
                    }
                } else if !files.iter().any(|(kept, _)| kept == rest) {
                    files.push((rest.to_string(), size));
                }
            }
        }
    }

    folders.sort_by_key(|folder| folder.to_lowercase());
    files.sort_by_key(|(file, _)| file.to_lowercase());
    let mut rows: Vec<FileEntryDto> = folders
        .into_iter()
        .map(|folder| row(archive, inner, &folder, "dir", 0))
        .collect();
    rows.extend(
        files
            .into_iter()
            .map(|(file, size)| row(archive, inner, &file, "file", size)),
    );
    Ok(rows)
}

// One row of the archive's listing: where it is inside the archive, and the
// address that opens it.
fn row(archive: &str, inner: &str, name: &str, kind: &str, size: u64) -> FileEntryDto {
    let path = if inner.is_empty() {
        location(archive, name)
    } else {
        location(archive, &format!("{inner}/{name}"))
    };
    FileEntryDto {
        name: name.to_string(),
        path,
        kind: kind.to_string(),
        size,
        modified: 0,
    }
}

/// What the path bar shows for an archive address: the file's name, and the
/// path inside it when there is one (`pacote.zip › docs`).
pub(crate) fn display_name(address: &str) -> Option<String> {
    let (archive, inner) = split(address)?;
    let file = Path::new(archive)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| archive.to_string());
    let inner = inner.trim_matches('/');
    Some(if inner.is_empty() {
        file
    } else {
        format!("{file} › {}", inner.replace('/', " › "))
    })
}

/// Unpacks the entry `address` names into a folder of its own under the
/// system's temporary folder, and returns the file there: what the preview
/// and "open in another program" need, since neither can read inside an
/// archive. A file already unpacked from the same archive, newer than it, is
/// kept as it is — moving through a folder's files unpacks each once.
#[allow(clippy::disallowed_methods)]
pub(crate) fn extract(address: &str) -> Result<std::path::PathBuf, String> {
    let (archive, inner) =
        split(address).ok_or_else(|| format!("not an archive address: {address}"))?;
    let inner = inner.trim_matches('/');
    if inner.is_empty() {
        return Err("the archive itself has nothing to unpack".to_string());
    }
    let archive_path = Path::new(archive);
    let name = inner.rsplit('/').next().unwrap_or(inner);
    let folder = unpack_folder(archive_path, inner);
    let target = folder.join(name);
    // Fresh enough: unpacked from this very archive after it was written.
    if let (Ok(unpacked), Ok(archive_time)) =
        (std::fs::metadata(&target), std::fs::metadata(archive_path))
        && let (Ok(unpacked_time), Ok(archive_time)) =
            (unpacked.modified(), archive_time.modified())
        && unpacked_time >= archive_time
        && unpacked.len() > 0
    {
        return Ok(target);
    }
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let extension = archive_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_lowercase();
    if extension == "zip" {
        extract_zip(archive_path, inner, &target)?;
    } else if extension == "7z" {
        extract_sevenz(archive_path, inner, &target)?;
    } else if extension == "iso" {
        extract_iso_entry(archive_path, inner, &target)?;
    } else {
        extract_with_7z(archive_path, inner, &folder)?;
    }
    if !target.is_file() {
        return Err(format!("{name} was not found inside the archive"));
    }
    Ok(target)
}

/// Every entry of an ISO in pure Rust via `isomage`, with Unicode names from
/// Joliet / UDF instead of the ANSI names `tar.exe` prints on Windows. Unsafe
/// names (`..`, separators, drive colons) are skipped here and refused on
/// extraction.
pub(crate) fn iso_entries(path: &Path) -> Result<Vec<(String, bool, u64)>, String> {
    let mut file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let label = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root = isomage::detect_and_parse_filesystem(&mut file, &label)
        .map_err(|error| format!("ISO 解析失败：{error}"))?;
    let mut entries = Vec::new();
    collect_iso_entries(&root, "", &mut entries);
    Ok(entries)
}

fn iso_name_ok(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0', ':'])
}

fn collect_iso_entries(node: &isomage::TreeNode, prefix: &str, out: &mut Vec<(String, bool, u64)>) {
    for child in &node.children {
        if !iso_name_ok(&child.name) {
            continue;
        }
        let full = if prefix.is_empty() {
            child.name.clone()
        } else {
            format!("{prefix}/{}", child.name)
        };
        let size = if child.is_directory { 0 } else { child.size };
        out.push((full.clone(), child.is_directory, size));
        if child.is_directory {
            collect_iso_entries(child, &full, out);
        }
    }
}

fn find_iso_node<'a>(root: &'a isomage::TreeNode, inner: &str) -> Option<&'a isomage::TreeNode> {
    // Match segment by segment ourselves so `find_node` cannot misread a path
    // and we reject a leading parent-dir component outright.
    let mut node = root;
    for part in inner.split('/').filter(|part| !part.is_empty()) {
        if !iso_name_ok(part) {
            return None;
        }
        node = node.children.iter().find(|child| child.name == part)?;
    }
    (node.name != root.name || !inner.trim_matches('/').is_empty()).then_some(node)
}

#[allow(clippy::disallowed_methods)]
fn write_iso_node(
    file: &mut std::fs::File,
    node: &isomage::TreeNode,
    target: &Path,
) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let mut out = std::fs::File::create(target).map_err(|error| error.to_string())?;
    isomage::cat_node(file, node, &mut out).map_err(|error| format!("ISO 读取失败：{error}"))
}

fn extract_iso_entry(archive: &Path, inner: &str, target: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(archive).map_err(|error| error.to_string())?;
    let label = archive
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root = isomage::detect_and_parse_filesystem(&mut file, &label)
        .map_err(|error| format!("ISO 解析失败：{error}"))?;
    let node = find_iso_node(&root, inner).ok_or_else(|| format!("ISO 里找不到 {inner}"))?;
    if node.is_directory {
        return Err(format!("{inner} 是文件夹"));
    }
    write_iso_node(&mut file, node, target)
}

fn write_iso_subtree(
    file: &mut std::fs::File,
    node: &isomage::TreeNode,
    picked: &str,
    rel_in_iso: &str,
    destination: &Path,
    written: &mut usize,
) -> Result<(), String> {
    let relative = extracted_relative(picked, rel_in_iso)
        .ok_or_else(|| format!("ISO 里的路径不安全：{rel_in_iso}"))?;
    let target = destination.join(relative);
    if node.is_directory {
        std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
        for child in &node.children {
            if !iso_name_ok(&child.name) {
                return Err(format!("ISO 里的文件名不安全：{}", child.name));
            }
            write_iso_subtree(
                file,
                child,
                picked,
                &format!("{rel_in_iso}/{}", child.name),
                destination,
                written,
            )?;
        }
        return Ok(());
    }
    write_iso_node(file, node, &target)?;
    *written += 1;
    Ok(())
}

fn extract_iso_into(archive: &Path, picked: &[&str], destination: &Path) -> Result<usize, String> {
    let mut file = std::fs::File::open(archive).map_err(|error| error.to_string())?;
    let label = archive
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let root = isomage::detect_and_parse_filesystem(&mut file, &label)
        .map_err(|error| format!("ISO 解析失败：{error}"))?;
    let mut written = 0usize;
    for item in picked {
        let clean = item.trim_matches('/');
        if clean.is_empty() {
            continue;
        }
        let node = find_iso_node(&root, clean).ok_or_else(|| format!("ISO 里找不到 {clean}"))?;
        write_iso_subtree(&mut file, node, clean, clean, destination, &mut written)?;
    }
    Ok(written)
}

// The folder one entry is unpacked into: one per archive and entry, named
// from the archive so two `docs/nota.txt` never meet, and stable across runs
// so a preview is unpacked once.
fn unpack_folder(archive: &Path, inner: &str) -> std::path::PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in archive
        .to_string_lossy()
        .to_lowercase()
        .bytes()
        .chain([0u8])
        .chain(inner.bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    let folder_name = archive
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive".to_string());
    std::env::temp_dir()
        .join("nohrs-archive")
        .join(format!("{folder_name}-{hash:016x}"))
}

#[allow(clippy::disallowed_methods)]
fn extract_zip(archive: &Path, inner: &str, target: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|error| error.to_string())?;
    let mut zip =
        zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|error| error.to_string())?;
    // Names inside a zip may be written with either separator.
    let name = if zip.file_names().any(|name| name == inner) {
        inner.to_string()
    } else {
        inner.replace('/', "\\")
    };
    let mut reader = zip.by_name(&name).map_err(|error| error.to_string())?;
    let mut out = std::fs::File::create(target).map_err(|error| error.to_string())?;
    std::io::copy(&mut reader, &mut out).map_err(|error| error.to_string())?;
    Ok(())
}

// A 7z entry unpacked in Rust, for the same reason the directory is read in
// Rust: no 7-Zip to install, and `tar.exe` cannot read LZMA.
#[allow(clippy::disallowed_methods)]
fn extract_sevenz(archive: &Path, inner: &str, target: &Path) -> Result<(), String> {
    let wanted = inner.replace('\\', "/");
    let mut reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
        .map_err(|error| error.to_string())?;
    let mut result: Result<(), String> = Err("not found inside the archive".to_string());
    reader
        .for_each_entries(|entry, data| {
            if !entry.is_directory && entry.name.replace('\\', "/") == wanted {
                result = std::fs::File::create(target)
                    .and_then(|mut out| std::io::copy(data, &mut out).map(|_| ()))
                    .map_err(|error| error.to_string());
                return Ok(false);
            }
            Ok(true)
        })
        .map_err(|error| error.to_string())?;
    result
}

// 7-Zip unpacks one entry: `e` writes it flat into the folder, which is what
// the target path already expects. Without 7-Zip, `tar.exe` (libarchive, in
// Windows since 10) extracts the named member of the formats it reads.
fn extract_with_7z(archive: &Path, inner: &str, folder: &Path) -> Result<(), String> {
    if let Some(seven) = seven_zip() {
        let output = hidden_command(&seven)
            .arg("e")
            .arg("-y")
            .arg(format!("-o{}", folder.display()))
            .arg("-p")
            .arg("--")
            .arg(archive)
            .arg(inner)
            .output()
            .map_err(|error| error.to_string())?;
        if output.status.success() {
            return Ok(());
        }
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let output = hidden_command(Path::new(r"C:\Windows\System32\tar.exe"))
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(folder)
        .arg(inner)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(())
}

// ---- Unpacking entries onto disk -------------------------------------------
//
// The listing's rows address entries inside the archive; a drop onto a folder
// on disk has to write them out with the names the user sees. Zip and 7z are
// read in Rust, the formats Windows only shows are left to 7-Zip/`tar.exe` the
// same way the preview reads them.

/// Unpacks the entries `addresses` name into `destination`, keeping each
/// entry's own name — and, when a folder was picked, the tree under it — and
/// refusing anything that would climb out of the destination.
///
/// Returns how many files were written. This is the drop side of dragging out
/// of an archive; the archive itself is only read.
pub(crate) fn extract_into(addresses: &[String], destination: &Path) -> Result<usize, String> {
    if addresses.is_empty() {
        return Ok(0);
    }
    std::fs::create_dir_all(destination).map_err(|error| error.to_string())?;
    // One read per archive: several picked entries usually come from the same
    // file.
    let mut by_archive: Vec<(&str, Vec<&str>)> = Vec::new();
    for address in addresses {
        let (archive, inner) =
            split(address).ok_or_else(|| format!("not an archive address: {address}"))?;
        let inner = inner.trim_matches('/');
        if inner.is_empty() {
            continue;
        }
        match by_archive
            .iter_mut()
            .find(|(known, _)| known.eq_ignore_ascii_case(archive))
        {
            Some((_, inners)) => inners.push(inner),
            None => by_archive.push((archive, vec![inner])),
        }
    }
    let mut written = 0usize;
    for (archive, inners) in by_archive {
        let path = Path::new(archive);
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("")
            .to_lowercase();
        written += match extension.as_str() {
            "zip" => extract_zip_into(path, &inners, destination)?,
            "7z" => extract_sevenz_into(path, &inners, destination)?,
            "iso" => extract_iso_into(path, &inners, destination)?,
            _ => extract_tool_into(path, &inners, destination)?,
        };
    }
    Ok(written)
}

/// Where the archive entry `name` (normalized with `/`) goes when `picked` is
/// what was dragged: the picked name itself, or the same name with the rest of
/// the path under it for the tree below a picked folder.
fn extracted_relative(picked: &str, name: &str) -> Option<PathBuf> {
    let base = picked.rsplit('/').next().unwrap_or(picked);
    if name == picked {
        return Some(PathBuf::from(base));
    }
    let rest = name.strip_prefix(picked)?.strip_prefix('/')?;
    Some(PathBuf::from(base).join(safe_relative(rest)?))
}

/// A path from inside an archive, refused when it is absolute or could climb
/// out of the folder the drop is going into.
fn safe_relative(path: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') {
            return None;
        }
        out.push(part);
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

#[allow(clippy::disallowed_methods)]
fn extract_zip_into(archive: &Path, picked: &[&str], destination: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(archive).map_err(|error| error.to_string())?;
    let mut zip =
        zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|error| error.to_string())?;
    let mut names: Vec<(usize, String)> = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index).map_err(|error| error.to_string())?;
        names.push((index, entry.name().to_string()));
    }
    let wanted: Vec<String> = picked
        .iter()
        .map(|inner| normalized_entry(inner).trim_end_matches('/').to_string())
        .collect();
    let mut files: Vec<(usize, PathBuf, bool)> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    for (index, name) in names {
        let normalized = normalized_entry(&name);
        let directory = normalized.ends_with('/');
        let name = normalized.trim_end_matches('/');
        let Some(relative) = wanted
            .iter()
            .find_map(|picked| extracted_relative(picked, name))
        else {
            continue;
        };
        if !seen.insert(relative.clone()) {
            continue;
        }
        files.push((index, relative, directory));
    }
    if files.is_empty() {
        return Err("没有在压缩包里找到要解压的条目".to_string());
    }
    let mut written = 0usize;
    for (index, relative, directory) in files {
        let target = destination.join(&relative);
        if directory {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        let mut reader = zip.by_index(index).map_err(|error| error.to_string())?;
        let mut out = std::fs::File::create(&target).map_err(|error| error.to_string())?;
        std::io::copy(&mut reader, &mut out).map_err(|error| error.to_string())?;
        written += 1;
    }
    Ok(written)
}

#[allow(clippy::disallowed_methods)]
fn extract_sevenz_into(
    archive: &Path,
    picked: &[&str],
    destination: &Path,
) -> Result<usize, String> {
    let wanted: Vec<String> = picked
        .iter()
        .map(|inner| normalized_entry(inner).trim_end_matches('/').to_string())
        .collect();
    let mut reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
        .map_err(|error| error.to_string())?;
    let mut written = 0usize;
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut failure: Option<String> = None;
    reader
        .for_each_entries(|entry, data| {
            let name = normalized_entry(&entry.name);
            let is_directory = entry.is_directory;
            let name = name.trim_end_matches('/');
            let Some(relative) = wanted
                .iter()
                .find_map(|picked| extracted_relative(picked, name))
            else {
                return Ok(true);
            };
            if !seen.insert(relative.clone()) {
                return Ok(true);
            }
            let target = destination.join(&relative);
            let written_entry = if is_directory {
                std::fs::create_dir_all(&target).map(|()| false)
            } else {
                target
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::File::create(&target))
                    .and_then(|mut out| std::io::copy(data, &mut out).map(|_| true))
            };
            match written_entry {
                Ok(wrote_file) => {
                    written += usize::from(wrote_file);
                    Ok(true)
                }
                Err(error) => {
                    failure = Some(error.to_string());
                    Ok(false)
                }
            }
        })
        .map_err(|error| error.to_string())?;
    if let Some(error) = failure {
        return Err(error);
    }
    if written == 0 {
        return Err("没有在压缩包里找到要解压的条目".to_string());
    }
    Ok(written)
}

/// Formats read through 7-Zip/`tar.exe`: unpacked to a scratch folder first, so
/// a picked file lands under its own name instead of the tree it sat in.
fn extract_tool_into(archive: &Path, picked: &[&str], destination: &Path) -> Result<usize, String> {
    let scratch = std::env::temp_dir().join(format!(
        "nohrs-archive-drop-{}-{}",
        std::process::id(),
        archive
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).map_err(|error| error.to_string())?;
    let unpack = if let Some(seven) = seven_zip() {
        let mut command = hidden_command(&seven);
        command
            .arg("x")
            .arg("-y")
            .arg(format!("-o{}", scratch.display()))
            .arg("--")
            .arg(archive);
        for inner in picked {
            command.arg(inner);
        }
        command.output().map_err(|error| error.to_string())
    } else {
        let mut command = hidden_command(Path::new(r"C:\Windows\System32\tar.exe"));
        command.arg("-xf").arg(archive).arg("-C").arg(&scratch);
        for inner in picked {
            command.arg(inner);
        }
        command.output().map_err(|error| error.to_string())
    };
    let output = unpack?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&scratch);
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let mut written = 0usize;
    for inner in picked {
        let normalized = normalized_entry(inner).trim_end_matches('/').to_string();
        let source = scratch.join(
            safe_relative(&normalized)
                .ok_or_else(|| format!("压缩包里的路径不能解压到目标文件夹: {inner}"))?,
        );
        if !source.exists() {
            continue;
        }
        let base = normalized
            .rsplit('/')
            .next()
            .unwrap_or(normalized.as_str())
            .to_string();
        let target = destination.join(&base);
        move_entry(&source, &target)?;
        written += 1;
    }
    let _ = std::fs::remove_dir_all(&scratch);
    if written == 0 {
        return Err("没有在压缩包里找到要解压的条目".to_string());
    }
    Ok(written)
}

/// Moves a file or a whole folder, falling back to copying when the scratch
/// folder and the destination are on different drives.
#[allow(clippy::disallowed_methods)]
fn move_entry(source: &Path, target: &Path) -> Result<(), String> {
    if std::fs::rename(source, target).is_ok() {
        return Ok(());
    }
    if source.is_dir() {
        copy_tree(source, target)
    } else {
        std::fs::copy(source, target)
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[allow(clippy::disallowed_methods)]
fn copy_tree(source: &Path, target: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target).map_err(|error| error.to_string())?;
    for entry in std::fs::read_dir(source).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

// ---- Editing a zip in place ------------------------------------------------
//
// Browsing an archive is read-only through the listing; these are the writing
// half: delete, rename and add inside a `.zip`. The crate cannot edit a zip in
// place, so each operation rewrites the file into a temporary one beside it and
// renames that over the original — a crash leaves the old archive, never half
// of one. Only zip is offered: 7z/rar writing has no pure-Rust implementation
// here yet, and the external tools do it better than a half port would.

/// A name inside the archive, with `/` separators whichever way the entry spelt
/// its slashes.
fn normalized_entry(name: &str) -> String {
    name.replace('\\', "/")
}

/// `folder` + `name` as one path inside the archive.
fn inside(folder: &str, name: &str) -> String {
    let folder = folder.trim_matches('/');
    let name = name.trim_start_matches('/');
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

/// A new name has to be one plain component: no separators, no climbing out,
/// no drive letters — the kind of name a folder listing would accept.
fn valid_new_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err("名字不能为空".to_string());
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        return Err(format!("名字里不能有路径分隔符：{name}"));
    }
    Ok(())
}

/// Every entry name in the archive, as written.
fn entry_names(archive: &Path) -> Result<Vec<String>, String> {
    let file = std::fs::File::open(archive).map_err(|error| format!("无法打开压缩包：{error}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|error| format!("压缩包读取失败：{error}"))?;
    let mut names = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let entry = zip
            .by_index(index)
            .map_err(|error| format!("压缩包读取失败：{error}"))?;
        names.push(normalized_entry(entry.name()));
    }
    Ok(names)
}

/// Rewrites `archive` into a temporary zip, mapping every entry name through
/// `rename` (`None` drops the entry), then replaces the original atomically.
fn rewrite_zip(
    archive: &Path,
    mut rename: impl FnMut(&str, bool) -> Option<String>,
) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|error| format!("无法打开压缩包：{error}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|error| format!("压缩包读取失败：{error}"))?;
    let temporary = archive.with_extension("zip.editing");
    let output =
        std::fs::File::create(&temporary).map_err(|error| format!("无法写入临时文件：{error}"))?;
    let mut writer = zip::ZipWriter::new(output);
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|error| format!("压缩包读取失败：{error}"))?;
        let Some(new_name) = rename(entry.name(), entry.is_dir()) else {
            continue;
        };
        let mut options =
            zip::write::SimpleFileOptions::default().compression_method(entry.compression());
        if let Some(modified) = entry.last_modified() {
            options = options.last_modified_time(modified);
        }
        if entry.is_dir() {
            writer
                .add_directory(new_name, options)
                .map_err(|error| format!("无法写入压缩包：{error}"))?;
        } else {
            writer
                .start_file(new_name, options)
                .map_err(|error| format!("无法写入压缩包：{error}"))?;
            std::io::copy(&mut entry, &mut writer)
                .map_err(|error| format!("无法写入压缩包：{error}"))?;
        }
    }
    writer
        .finish()
        .map_err(|error| format!("无法完成压缩包：{error}"))?;
    std::fs::rename(&temporary, archive).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("无法替换压缩包：{error}")
    })
}

/// Deletes `names` (relative to `folder`) from `archive`; a folder takes the
/// entries under it with it.
pub(crate) fn delete_entries(archive: &Path, folder: &str, names: &[String]) -> Result<(), String> {
    let targets: Vec<String> = names.iter().map(|name| inside(folder, name)).collect();
    if targets.is_empty() {
        return Err("没有选中要删除的项目".to_string());
    }
    let dropped = |entry: &str| -> bool {
        let trimmed = normalized_entry(entry).trim_end_matches('/').to_string();
        targets.iter().any(|target| {
            let target = target.trim_end_matches('/');
            trimmed == target || trimmed.starts_with(&format!("{target}/"))
        })
    };
    if is_sevenz(archive) {
        return rewrite_sevenz(
            archive,
            |entry, _is_dir| {
                if dropped(entry) {
                    None
                } else {
                    Some(normalized_entry(entry))
                }
            },
            &[],
            &[],
        );
    }
    rewrite_zip(archive, |entry, _is_dir| {
        let entry = normalized_entry(entry);
        if dropped(&entry) {
            return None;
        }
        Some(entry)
    })
}

/// Renames one entry (or a folder and everything under it) inside `archive`.
pub(crate) fn rename_entry(
    archive: &Path,
    folder: &str,
    from: &str,
    new_name: &str,
) -> Result<(), String> {
    valid_new_name(new_name)?;
    let from_path = normalized_entry(&inside(folder, from));
    let to_path = normalized_entry(&inside(folder, new_name));
    if from_path == to_path {
        return Ok(());
    }
    let names = if is_sevenz(archive) {
        sevenz_entry_names(archive)?
    } else {
        entry_names(archive)?
    };
    if names
        .iter()
        .any(|name| normalized_entry(name).trim_end_matches('/') == to_path)
    {
        return Err(format!("{new_name} 已经存在"));
    }
    let mut found = false;
    let prefix = format!("{from_path}/");
    let renamed = |entry: &str, is_dir: bool| -> Option<String> {
        let entry = normalized_entry(entry);
        if entry.trim_end_matches('/') == from_path {
            found = true;
            return Some(if is_dir {
                format!("{to_path}/")
            } else {
                to_path.clone()
            });
        }
        if let Some(rest) = entry.strip_prefix(&prefix) {
            return Some(format!("{to_path}/{rest}"));
        }
        Some(entry)
    };
    if is_sevenz(archive) {
        rewrite_sevenz(archive, renamed, &[], &[])?;
    } else {
        rewrite_zip(archive, renamed)?;
    }
    if !found {
        return Err(format!("压缩包里没有 {from}"));
    }
    Ok(())
}

/// Adds a folder entry (and optionally files) to `archive` without rewriting
/// the whole file: the zip crate appends to the existing one.
fn append_entries(
    archive: &Path,
    entries: &[(String, Option<std::path::PathBuf>)],
) -> Result<(), String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(archive)
        .map_err(|error| format!("无法打开压缩包：{error}"))?;
    let mut writer =
        zip::ZipWriter::new_append(file).map_err(|error| format!("压缩包读取失败：{error}"))?;
    for (name, source) in entries {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        match source {
            Some(source) => {
                writer
                    .start_file(name, options)
                    .map_err(|error| format!("无法写入压缩包：{error}"))?;
                let mut input = std::fs::File::open(source)
                    .map_err(|error| format!("无法读取 {}：{error}", source.display()))?;
                std::io::copy(&mut input, &mut writer)
                    .map_err(|error| format!("无法写入压缩包：{error}"))?;
            }
            None => {
                writer
                    .add_directory(name, options)
                    .map_err(|error| format!("无法写入压缩包：{error}"))?;
            }
        }
    }
    writer
        .finish()
        .map_err(|error| format!("无法完成压缩包：{error}"))?;
    Ok(())
}

/// Creates a folder inside `archive` (under `folder`).
pub(crate) fn create_folder(archive: &Path, folder: &str, name: &str) -> Result<(), String> {
    valid_new_name(name)?;
    let path = normalized_entry(&inside(folder, name));
    let names = if is_sevenz(archive) {
        sevenz_entry_names(archive)?
    } else {
        entry_names(archive)?
    };
    if names
        .iter()
        .any(|entry| normalized_entry(entry).trim_end_matches('/') == path)
    {
        return Err(format!("{name} 已经存在"));
    }
    if is_sevenz(archive) {
        return rewrite_sevenz(
            archive,
            |entry, _| Some(normalized_entry(entry)),
            &[path],
            &[],
        );
    }
    append_entries(archive, &[(format!("{path}/"), None)])
}

/// Adds files from outside the archive into `folder` inside it. Each item is
/// `(file on disk, name in the archive)`; the caller has already checked the
/// names against the entries on screen. Reached by dropping files onto the
/// archive while it is open as a folder.
pub(crate) fn add_files(
    archive: &Path,
    folder: &str,
    files: &[(std::path::PathBuf, String)],
) -> Result<(), String> {
    if files.is_empty() {
        return Err("没有要添加的文件".to_string());
    }
    let mut entries = Vec::with_capacity(files.len());
    for (source, name) in files {
        valid_new_name(name)?;
        entries.push((
            normalized_entry(&inside(folder, name)),
            Some(source.clone()),
        ));
    }
    let existing = if is_sevenz(archive) {
        sevenz_entry_names(archive)?
    } else {
        entry_names(archive)?
    };
    for (name, _) in &entries {
        if existing
            .iter()
            .any(|entry| normalized_entry(entry) == *name)
        {
            return Err(format!("压缩包里已经有 {name}"));
        }
    }
    if is_sevenz(archive) {
        let files: Vec<(String, std::path::PathBuf)> = entries
            .iter()
            .filter_map(|(name, source)| source.clone().map(|source| (name.clone(), source)))
            .collect();
        return rewrite_sevenz(
            archive,
            |entry, _| Some(normalized_entry(entry)),
            &[],
            &files,
        );
    }
    append_entries(archive, &entries)
}

fn is_sevenz(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("7z"))
}

/// Every entry name in a 7z, as written.
fn sevenz_entry_names(archive: &Path) -> Result<Vec<String>, String> {
    let mut reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
        .map_err(|error| format!("无法打开 7z：{error}"))?;
    let mut names = Vec::new();
    reader
        .for_each_entries(|entry, _data| {
            names.push(normalized_entry(&entry.name));
            Ok(true)
        })
        .map_err(|error| format!("无法读取 7z：{error}"))?;
    Ok(names)
}

/// Rewrites a 7z into a temporary one (the crate cannot edit in place), adding
/// the folders and files asked for, then replaces the original atomically.
fn rewrite_sevenz(
    archive: &Path,
    mut rename: impl FnMut(&str, bool) -> Option<String>,
    extra_dirs: &[String],
    extra_files: &[(String, std::path::PathBuf)],
) -> Result<(), String> {
    let mut reader = sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())
        .map_err(|error| format!("无法打开 7z：{error}"))?;
    let temporary = archive.with_extension("7z.editing");
    let mut writer = sevenz_rust2::ArchiveWriter::create(&temporary)
        .map_err(|error| format!("无法写入临时文件：{error}"))?;
    reader
        .for_each_entries(|entry, data| {
            let Some(new_name) = rename(&entry.name, entry.is_directory) else {
                return Ok(true);
            };
            let mut changed = entry.clone();
            changed.name = new_name;
            if entry.is_directory || !entry.has_stream {
                writer.push_archive_entry(changed, None::<&mut dyn std::io::Read>)?;
            } else {
                writer.push_archive_entry(changed, Some(data))?;
            }
            Ok(true)
        })
        .map_err(|error| format!("无法重写 7z：{error}"))?;
    for directory in extra_dirs {
        let entry = sevenz_rust2::ArchiveEntry::new_directory(directory);
        writer
            .push_archive_entry(entry, None::<&mut dyn std::io::Read>)
            .map_err(|error| format!("无法添加目录：{error}"))?;
    }
    for (name, source) in extra_files {
        let mut input = std::fs::File::open(source)
            .map_err(|error| format!("无法读取 {}：{error}", source.display()))?;
        let entry = sevenz_rust2::ArchiveEntry::new_file(name);
        writer
            .push_archive_entry(entry, Some(&mut input))
            .map_err(|error| format!("无法添加文件：{error}"))?;
    }
    writer
        .finish()
        .map_err(|error| format!("无法完成 7z：{error}"))?;
    std::fs::rename(&temporary, archive).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!("无法替换 7z：{error}")
    })
}

#[cfg(test)]
// Tests build fixture files; there is no UI thread here.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    #[test]
    fn addresses_split_at_their_one_bar() {
        assert_eq!(split("arc:C:\\a.zip"), Some(("C:\\a.zip", "")));
        assert_eq!(split("arc:C:\\a.zip|docs"), Some(("C:\\a.zip", "docs")));
        assert_eq!(
            split("arc:C:\\a.zip|docs/2026"),
            Some(("C:\\a.zip", "docs/2026"))
        );
        assert_eq!(split("C:\\a.zip"), None);
    }

    #[test]
    fn up_from_an_archive_goes_through_its_own_folders_to_the_file() {
        // Inside a folder: its parent inside the archive.
        assert_eq!(
            parent("arc:C:\\a.zip|docs/2026").as_deref(),
            Some("arc:C:\\a.zip|docs")
        );
        // One folder deep: the archive's own root.
        assert_eq!(
            parent("arc:C:\\a.zip|docs").as_deref(),
            Some("arc:C:\\a.zip")
        );
        // At the root: the folder holding the archive.
        assert_eq!(parent("arc:C:\\a.zip").as_deref(), Some("C:\\"));
        assert_eq!(parent("arc:C:\\pasta\\a.zip").as_deref(), Some("C:\\pasta"));
    }

    #[test]
    fn a_file_is_an_archive_by_its_extension_and_an_address_never_is() {
        assert!(is_archive_file("C:\\a.zip"));
        assert!(is_archive_file("C:\\a.RAR"));
        assert!(is_archive_file("C:\\a.7z"));
        assert!(!is_archive_file("C:\\a.txt"));
        // A zip inside an archive is not walked into as a file system.
        assert!(!is_archive_file("arc:C:\\a.zip|inside.zip"));
    }

    #[test]
    fn the_path_bar_names_the_archive_and_where_it_is_inside() {
        assert_eq!(
            display_name("arc:C:\\pasta\\a.zip").as_deref(),
            Some("a.zip")
        );
        assert_eq!(
            display_name("arc:C:\\pasta\\a.zip|docs/2026").as_deref(),
            Some("a.zip › docs › 2026")
        );
        assert_eq!(display_name("C:\\a.zip"), None);
    }

    #[test]
    fn a_row_of_an_archive_nests_its_address() {
        let folder_row = row("C:\\a.zip", "", "docs", "dir", 0);
        assert_eq!(folder_row.path, "arc:C:\\a.zip|docs");
        assert_eq!(folder_row.kind, "dir");
        let file_row = row("C:\\a.zip", "docs", "nota.txt", "file", 12);
        assert_eq!(file_row.path, "arc:C:\\a.zip|docs/nota.txt");
        assert_eq!(file_row.size, 12);
    }

    #[test]
    fn an_entry_is_unpacked_where_the_preview_and_other_programs_can_read_it() {
        use std::io::Write as _;

        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path().join("pacote.zip");
        {
            let file = std::fs::File::create(&path).expect("create");
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("docs/leiame.md", options).expect("entry");
            zip.write_all(b"# oi").expect("write");
            zip.finish().expect("finish");
        }
        let archive = path.to_string_lossy().into_owned();

        let address = location(&archive, "docs/leiame.md");
        let unpacked = extract(&address).expect("unpacked");
        assert!(unpacked.is_file(), "{unpacked:?}");
        assert_eq!(std::fs::read_to_string(&unpacked).expect("read"), "# oi");
        assert_eq!(
            unpacked
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .as_deref(),
            Some("leiame.md")
        );

        // Asking again reuses the copy rather than unpacking over it.
        assert_eq!(extract(&address).expect("again"), unpacked);
        // The archive itself is not an entry.
        assert!(extract(&location(&archive, "")).is_err());
        // Neither is a path that names nothing inside it.
        assert!(extract(&location(&archive, "falta.txt")).is_err());
    }

    #[test]
    fn a_zip_reads_as_folders_and_files_the_way_a_folder_does() {
        use std::io::Write as _;

        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path().join("pacote.zip");
        {
            let file = std::fs::File::create(&path).expect("create");
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("nota.txt", options).expect("entry");
            zip.write_all(b"oi").expect("write");
            zip.add_directory("docs/", options).expect("folder");
            zip.start_file("docs/leiame.md", options).expect("entry");
            zip.write_all(b"# oi").expect("write");
            zip.start_file("docs/mais/fundo.txt", options)
                .expect("entry");
            zip.write_all(b"x").expect("write");
            zip.finish().expect("finish");
        }
        let archive = path.to_string_lossy().into_owned();

        let root = read_folder(&location(&archive, "")).expect("the archive's root");
        let names: Vec<&str> = root.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(
            names,
            ["docs", "nota.txt"],
            "folders first, as a listing shows them"
        );

        let docs = read_folder(&location(&archive, "docs")).expect("a folder inside");
        let names: Vec<&str> = docs.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["mais", "leiame.md"]);
        assert_eq!(docs[1].path, location(&archive, "docs/leiame.md"));

        // Up from a folder inside leads back to the archive's root, and from
        // there to the folder holding it.
        let inner = location(&archive, "docs/mais");
        assert_eq!(
            parent(&inner).as_deref(),
            Some(location(&archive, "docs").as_str())
        );
        assert_eq!(
            parent(&location(&archive, "")).as_deref(),
            Some(folder.path().to_string_lossy().as_ref())
        );

        // A file that is not an archive is refused rather than listed empty.
        let text = folder.path().join("nota.txt");
        std::fs::write(&text, "x").expect("write");
        assert!(read_folder(&location(&text.to_string_lossy(), "")).is_err());
    }

    // A zip holding `notes.txt`, `docs/`, `docs/leiame.md` and `docs/mais/`.
    fn editing_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        use std::io::Write as _;

        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path().join("pacote.zip");
        {
            let file = std::fs::File::create(&path).expect("create");
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("nota.txt", options).expect("entry");
            zip.write_all(b"oi").expect("write");
            zip.add_directory("docs/", options).expect("folder");
            zip.start_file("docs/leiame.md", options).expect("entry");
            zip.write_all(b"# oi").expect("write");
            zip.add_directory("docs/mais/", options).expect("folder");
            zip.start_file("docs/mais/fundo.txt", options)
                .expect("entry");
            zip.write_all(b"x").expect("write");
            zip.finish().expect("finish");
        }
        (folder, path)
    }

    fn entries_of(path: &Path) -> Vec<String> {
        let file = std::fs::File::open(path).expect("open");
        let mut zip = zip::ZipArchive::new(file).expect("read");
        (0..zip.len())
            .map(|index| {
                zip.by_index(index)
                    .expect("entry")
                    .name()
                    .replace('\\', "/")
            })
            .collect()
    }

    #[test]
    fn deleting_an_entry_or_a_folder_rewrites_the_zip() {
        let (_folder, path) = editing_fixture();
        delete_entries(&path, "", &["nota.txt".to_string()]).expect("delete a file");
        assert_eq!(
            entries_of(&path),
            [
                "docs/",
                "docs/leiame.md",
                "docs/mais/",
                "docs/mais/fundo.txt"
            ]
        );

        delete_entries(&path, "", &["docs".to_string()]).expect("delete a folder");
        assert!(
            entries_of(&path).is_empty(),
            "the folder took its children with it"
        );
    }

    #[test]
    fn renaming_a_file_or_a_folder_moves_its_children_too() {
        let (_folder, path) = editing_fixture();
        rename_entry(&path, "", "nota.txt", "nota2.txt").expect("rename a file");
        assert!(entries_of(&path).contains(&"nota2.txt".to_string()));

        rename_entry(&path, "", "docs", "documentos").expect("rename a folder");
        let names = entries_of(&path);
        assert!(
            names.contains(&"documentos/leiame.md".to_string()),
            "{names:?}"
        );
        assert!(
            names.contains(&"documentos/mais/fundo.txt".to_string()),
            "{names:?}"
        );
        assert!(names.iter().all(|name| !name.starts_with("docs/")));
    }

    #[test]
    fn new_folders_and_added_files_land_inside_the_zip() {
        let (_folder, path) = editing_fixture();
        create_folder(&path, "docs", "novo").expect("make a folder");
        assert!(entries_of(&path).contains(&"docs/novo/".to_string()));

        let outside = tempfile::tempdir().expect("temp folder");
        let source = outside.path().join("fora.txt");
        std::fs::write(&source, "fora").expect("write");
        add_files(&path, "docs", &[(source, "dentro.txt".to_string())]).expect("add a file");
        assert!(entries_of(&path).contains(&"docs/dentro.txt".to_string()));
    }

    #[test]
    fn an_edit_that_would_collide_or_escape_is_refused() {
        let (_folder, path) = editing_fixture();
        // A name that already exists.
        assert!(rename_entry(&path, "", "nota.txt", "docs").is_err());
        // Names that are not one plain component.
        assert!(rename_entry(&path, "", "nota.txt", "docs/nota.txt").is_err());
        assert!(create_folder(&path, "", "..").is_err());
        // A file whose archive name is already taken.
        let outside = tempfile::tempdir().expect("temp folder");
        let source = outside.path().join("dup.txt");
        std::fs::write(&source, "dup").expect("write");
        assert!(add_files(&path, "", &[(source, "nota.txt".to_string())]).is_err());
    }

    // A 7z holding `nota.txt`, `docs/` and `docs/leiame.md`.
    fn sevenz_fixture() -> (tempfile::TempDir, std::path::PathBuf) {
        let folder = tempfile::tempdir().expect("temp folder");
        let path = folder.path().join("pacote.7z");
        {
            let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("create");
            let mut note: &[u8] = b"oi";
            writer
                .push_archive_entry(
                    sevenz_rust2::ArchiveEntry::new_file("nota.txt"),
                    Some(&mut note),
                )
                .expect("entry");
            writer
                .push_archive_entry(
                    sevenz_rust2::ArchiveEntry::new_directory("docs/"),
                    None::<&mut dyn std::io::Read>,
                )
                .expect("folder");
            let mut readme: &[u8] = b"# oi";
            writer
                .push_archive_entry(
                    sevenz_rust2::ArchiveEntry::new_file("docs/leiame.md"),
                    Some(&mut readme),
                )
                .expect("entry");
            writer.finish().expect("finish");
        }
        (folder, path)
    }

    fn sevenz_entries_of(path: &Path) -> Vec<String> {
        let mut reader =
            sevenz_rust2::ArchiveReader::open(path, sevenz_rust2::Password::empty()).expect("read");
        let mut names = Vec::new();
        reader
            .for_each_entries(|entry, _data| {
                names.push(entry.name.clone());
                Ok(true)
            })
            .expect("entries");
        names
    }

    #[test]
    fn a_sevenz_is_rewritten_for_deletes_and_renames() {
        let (_folder, path) = sevenz_fixture();
        delete_entries(&path, "", &["nota.txt".to_string()]).expect("delete a file");
        assert!(
            !sevenz_entries_of(&path)
                .iter()
                .any(|name| name == "nota.txt")
        );

        let (_folder, path) = sevenz_fixture();
        rename_entry(&path, "", "nota.txt", "nota2.txt").expect("rename a file");
        assert!(
            sevenz_entries_of(&path)
                .iter()
                .any(|name| name == "nota2.txt")
        );

        rename_entry(&path, "", "docs", "documentos").expect("rename a folder");
        let names = sevenz_entries_of(&path);
        assert!(
            names.iter().any(|name| name == "documentos/leiame.md"),
            "{names:?}"
        );
        assert!(names.iter().all(|name| !name.starts_with("docs/")));
    }

    #[test]
    fn folders_and_dropped_files_are_added_to_a_sevenz() {
        let (_folder, path) = sevenz_fixture();
        create_folder(&path, "docs", "novo").expect("make a folder");
        assert!(
            sevenz_entries_of(&path)
                .iter()
                .any(|name| name == "docs/novo" || name == "docs/novo/")
        );

        let outside = tempfile::tempdir().expect("temp folder");
        let source = outside.path().join("fora.txt");
        std::fs::write(&source, "fora").expect("write");
        add_files(&path, "docs", &[(source, "dentro.txt".to_string())]).expect("add a file");
        assert!(
            sevenz_entries_of(&path)
                .iter()
                .any(|name| name == "docs/dentro.txt")
        );
    }

    /// A folder of this test's own, beside the build output.
    ///
    /// `None` when this process cannot write anywhere (some sandboxes deny it);
    /// the tests that need files then skip instead of failing over an
    /// environment they cannot fix. `target/` is used rather than the system
    /// temporary folder because that is where the build already writes.
    fn scratch_folder(name: &str) -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/nohrs-archive-tests")
            .join(format!("{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        if let Err(error) = std::fs::create_dir_all(&path) {
            eprintln!("skipping: no writable scratch folder for this test: {error}");
            return None;
        }
        Some(path)
    }

    fn zip_fixture_at(folder: &Path) -> PathBuf {
        use std::io::Write as _;

        let path = folder.join("pacote.zip");
        let file = std::fs::File::create(&path).expect("create");
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("nota.txt", options).expect("entry");
        zip.write_all(b"oi").expect("write");
        zip.add_directory("docs/", options).expect("folder");
        zip.start_file("docs/leiame.md", options).expect("entry");
        zip.write_all(b"# oi").expect("write");
        zip.add_directory("docs/mais/", options).expect("folder");
        zip.start_file("docs/mais/fundo.txt", options)
            .expect("entry");
        zip.write_all(b"x").expect("write");
        zip.finish().expect("finish");
        path
    }

    fn sevenz_fixture_at(folder: &Path) -> PathBuf {
        let path = folder.join("pacote.7z");
        let mut writer = sevenz_rust2::ArchiveWriter::create(&path).expect("create");
        let mut note: &[u8] = b"oi";
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("nota.txt"),
                Some(&mut note),
            )
            .expect("entry");
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_directory("docs/"),
                None::<&mut dyn std::io::Read>,
            )
            .expect("folder");
        let mut readme: &[u8] = b"# oi";
        writer
            .push_archive_entry(
                sevenz_rust2::ArchiveEntry::new_file("docs/leiame.md"),
                Some(&mut readme),
            )
            .expect("entry");
        writer.finish().expect("finish");
        path
    }

    #[test]
    fn a_path_from_inside_an_archive_cannot_climb_out() {
        assert_eq!(safe_relative("../../evil.txt"), None);
        assert_eq!(safe_relative("C:/Windows/evil.txt"), None);
        assert_eq!(
            safe_relative("docs/leiame.md"),
            Some(PathBuf::from("docs/leiame.md"))
        );
        // A picked folder keeps its tree; a picked file lands under its name.
        assert_eq!(
            extracted_relative("docs", "docs/mais/fundo.txt"),
            Some(PathBuf::from("docs/mais/fundo.txt"))
        );
        assert_eq!(
            extracted_relative("docs/leiame.md", "docs/leiame.md"),
            Some(PathBuf::from("leiame.md"))
        );
        assert_eq!(extracted_relative("docs", "outra/leiame.md"), None);
    }

    #[test]
    fn dragging_a_folder_out_of_a_zip_writes_the_tree_below_it() {
        let Some(scratch) = scratch_folder("zip-folder") else {
            return;
        };
        let path = zip_fixture_at(&scratch);
        let target = scratch.join("saida");
        let address = location(&path.to_string_lossy(), "docs");
        let written = extract_into(&[address], &target).expect("unpack");
        assert_eq!(written, 2);
        assert_eq!(
            std::fs::read_to_string(target.join("docs/leiame.md")).expect("read"),
            "# oi"
        );
        assert_eq!(
            std::fs::read_to_string(target.join("docs/mais/fundo.txt")).expect("read"),
            "x"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn dragging_one_file_out_of_a_zip_lands_it_under_its_own_name() {
        let Some(scratch) = scratch_folder("zip-file") else {
            return;
        };
        let path = zip_fixture_at(&scratch);
        let target = scratch.join("saida");
        let address = location(&path.to_string_lossy(), "docs/leiame.md");
        extract_into(&[address], &target).expect("unpack");
        assert_eq!(
            std::fs::read_to_string(target.join("leiame.md")).expect("read"),
            "# oi"
        );
        assert!(!target.join("docs").exists(), "the tree above it stays out");
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn dragging_a_folder_out_of_a_sevenz_writes_it_too() {
        let Some(scratch) = scratch_folder("sevenz-folder") else {
            return;
        };
        let path = sevenz_fixture_at(&scratch);
        let target = scratch.join("saida");
        let address = location(&path.to_string_lossy(), "docs");
        let written = extract_into(&[address], &target).expect("unpack");
        assert_eq!(written, 1);
        assert_eq!(
            std::fs::read_to_string(target.join("docs/leiame.md")).expect("read"),
            "# oi"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
