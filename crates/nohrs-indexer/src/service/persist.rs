//! The index file the service keeps between runs: the names it last read and
//! the change-journal cursor they were read at.
//!
//! Without it every service start reads every volume's master file table
//! front to back (seconds per volume, and the app waits for the first
//! snapshot). With it a start loads the names, asks the change journal what
//! happened while the service was down, and answers in a fraction of the time;
//! the whole table is read only when the journal cannot vouch for the file
//! (another version of it, a corrupted file, a journal that was reset or
//! wrapped past the saved cursor).
//!
//! One file per volume under `%ProgramData%\Prime Files Indexer\index\`, named
//! after the volume (`C_.bin`). Written whole into a temporary file and renamed
//! into place, so a crash mid-write leaves the previous file, never half of
//! one.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::mft;

use super::journal::Cursor;

const MAGIC: &[u8; 8] = b"NOIDXIX1";
const VERSION: u32 = 1;
/// Header: magic, version, cursor id, cursor next, table length.
const HEADER: usize = 8 + 4 + 8 + 8 + 8;

fn directory() -> PathBuf {
    let data = std::env::var_os("ProgramData")
        .map_or_else(|| PathBuf::from(r"C:\ProgramData"), PathBuf::from);
    data.join("Prime Files Indexer").join("index")
}

/// The file for volume `root` ("C:" -> `C_.bin`).
fn file_for(root: &str) -> PathBuf {
    let mut name = String::with_capacity(root.len());
    for character in root.chars() {
        if character.is_ascii_alphanumeric() {
            name.push(character);
        } else if character == ':' {
            name.push('_');
        }
    }
    if name.is_empty() {
        name.push_str("volume");
    }
    directory().join(format!("{name}.bin"))
}

/// Writes the table and the cursor it is current at.
///
/// Synchronous on purpose: the service's index thread is the only caller, and
/// the file is written whole and renamed, which is what makes a crash safe.
#[allow(clippy::disallowed_methods)]
pub(super) fn save(root: &str, cursor: Cursor, table: &mft::Table) -> io::Result<()> {
    let path = file_for(root);
    save_at(&path, cursor, table)
}

#[allow(clippy::disallowed_methods)]
fn save_at(path: &Path, cursor: Cursor, table: &mft::Table) -> io::Result<()> {
    let table_bytes = table.to_bytes();
    let mut bytes = Vec::with_capacity(HEADER + table_bytes.len() + 4);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&cursor.id.to_le_bytes());
    bytes.extend_from_slice(&cursor.next.to_le_bytes());
    bytes.extend_from_slice(&(table_bytes.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&table_bytes);
    let checksum = mft::crc32(&bytes[MAGIC.len()..]);
    bytes.extend_from_slice(&checksum.to_le_bytes());

    if let Some(parent) = path.parent() {
        match fs::create_dir_all(parent) {
            Ok(()) => {}
            // Some sandboxes report an existing folder as if it refused to
            // create it; the write below is the real test.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!("could not make {}: {error}", parent.display()),
                ));
            }
        }
    }
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, &bytes).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("could not write {}: {error}", temporary.display()),
        )
    })?;
    fs::rename(&temporary, path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "could not rename {} to {}: {error}",
                temporary.display(),
                path.display()
            ),
        )
    })
}

/// Reads the file for volume `root`; `None` when there is none yet. A file that
/// does not add up is an error, and the caller takes a fresh baseline.
#[allow(clippy::disallowed_methods)]
pub(super) fn load(root: &str) -> io::Result<Option<(Cursor, mft::Table)>> {
    load_at(&file_for(root))
}

#[allow(clippy::disallowed_methods)]
fn load_at(path: &Path) -> io::Result<Option<(Cursor, mft::Table)>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    parse(&bytes).map(Some).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("{}: {error}; a fresh baseline is needed", path.display()),
        )
    })
}

/// Drops the file for volume `root`, after a rebuild that could not be tracked
/// (nothing would be able to catch it up anyway).
#[allow(dead_code)]
pub(super) fn forget(root: &str) {
    let _ = fs::remove_file(file_for(root));
}

fn parse(bytes: &[u8]) -> io::Result<(Cursor, mft::Table)> {
    if bytes.get(..MAGIC.len()) != Some(MAGIC) {
        return Err(invalid("not an index file"));
    }
    let version = read_u32(bytes, 8)?;
    if version != VERSION {
        return Err(invalid("index file from another version"));
    }
    let id = read_u64(bytes, 12)?;
    let next = read_i64(bytes, 20)?;
    if next < 0 {
        return Err(invalid("index file has a negative journal cursor"));
    }
    let length = read_u64(bytes, 28)? as usize;
    let start = HEADER;
    let end = start
        .checked_add(length)
        .ok_or_else(|| invalid("index file length overflows"))?;
    let table = bytes
        .get(start..end)
        .ok_or_else(|| invalid("index file ends in its table"))?;
    let stored = read_u32(bytes, end)?;
    if end + 4 != bytes.len() {
        return Err(invalid("trailing bytes after the index file"));
    }
    if mft::crc32(&bytes[MAGIC.len()..end]) != stored {
        return Err(invalid("index file checksum does not match"));
    }
    let table = mft::Table::from_bytes(table)?;
    Ok((Cursor { id, next }, table))
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}

fn read_u32(bytes: &[u8], at: usize) -> io::Result<u32> {
    bytes
        .get(
            at..at
                .checked_add(4)
                .ok_or_else(|| invalid("short index file"))?,
        )
        .and_then(|value| value.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| invalid("index file ends too early"))
}

fn read_u64(bytes: &[u8], at: usize) -> io::Result<u64> {
    bytes
        .get(
            at..at
                .checked_add(8)
                .ok_or_else(|| invalid("short index file"))?,
        )
        .and_then(|value| value.try_into().ok())
        .map(u64::from_le_bytes)
        .ok_or_else(|| invalid("index file ends too early"))
}

fn read_i64(bytes: &[u8], at: usize) -> io::Result<i64> {
    bytes
        .get(
            at..at
                .checked_add(8)
                .ok_or_else(|| invalid("short index file"))?,
        )
        .and_then(|value| value.try_into().ok())
        .map(i64::from_le_bytes)
        .ok_or_else(|| invalid("index file ends too early"))
}

#[cfg(test)]
mod tests {
    // The fixtures write files of their own into the system temporary folder.
    #![allow(clippy::disallowed_methods)]

    use super::*;
    use std::sync::Arc;

    fn sample_table() -> mft::Table {
        let mut table = mft::Table::default();
        table.records.push(mft::Info {
            in_use: true,
            dir: true,
            hidden: false,
            system: false,
            size: 0,
            modified: 5,
        });
        let text = String::from("Pictures/photo.jpg");
        table.names.push(mft::Name {
            record: 0,
            parent: 5,
            start: 0,
            len: "Pictures".len() as u16,
        });
        table.names.push(mft::Name {
            record: 0,
            parent: 5,
            start: "Pictures/".len() as u32,
            len: "photo.jpg".len() as u16,
        });
        table.text = Arc::new(text);
        table
    }

    fn temporary(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("nohrs-index-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_saved_index_comes_back_with_its_cursor_and_names() {
        let path = temporary("roundtrip");
        let _ = fs::remove_file(&path);
        let cursor = Cursor {
            id: 0x1234_5678,
            next: 4096,
        };
        let table = sample_table();
        save_at(&path, cursor, &table).unwrap();
        let (lessons_cursor, lessons_table) = load_at(&path).unwrap().unwrap();
        assert_eq!(lessons_cursor.id, cursor.id);
        assert_eq!(lessons_cursor.next, cursor.next);
        assert_eq!(lessons_table.names.len(), 2);
        assert_eq!(lessons_table.name(&lessons_table.names[1]), "photo.jpg");
        assert_eq!(lessons_table.name(&lessons_table.names[0]), "Pictures");
        assert_eq!(lessons_table.names[1].parent, 5);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn a_missing_index_is_not_an_error_but_a_damaged_one_is() {
        let missing = temporary("missing");
        let _ = fs::remove_file(&missing);
        assert!(load_at(&missing).unwrap().is_none());

        let path = temporary("damaged");
        save_at(&path, Cursor { id: 1, next: 10 }, &sample_table()).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        // The cursor's next value is corrupted: the file must not be trusted.
        bytes[20] ^= 0xFF;
        fs::write(&path, &bytes).unwrap();
        assert!(load_at(&path).is_err());
        fs::remove_file(&path).ok();
    }

    #[test]
    fn a_file_for_another_version_is_refused() {
        let path = temporary("version");
        save_at(&path, Cursor { id: 1, next: 10 }, &sample_table()).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes[8..12].copy_from_slice(&99u32.to_le_bytes());
        fs::write(&path, &bytes).unwrap();
        assert!(load_at(&path).is_err());
        fs::remove_file(&path).ok();
    }
}
