//! Host-owned `blob` and `writable-blob` resources.
//!
//! A `blob` is a read-only view of the single file the host is currently
//! asking about; it never exposes a directory path to the guest. Only the
//! host creates these values and hands them to the guest as borrowed
//! resources, tracking them in the store's [`ResourceTable`].
//!
//! [`ResourceTable`]: wasmtime::component::ResourceTable

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::bindings::lumafiles::plugin::types::PluginError;

/// Maximum number of bytes returned by one `blob.read` call (4 MiB). Larger
/// `len` values from the guest are silently clamped to this limit.
pub(crate) const MAX_BLOB_READ: u32 = 4 * 1024 * 1024;

/// A read-only snapshot handle for one host-side file.
pub struct Blob {
    /// Path of the file on the host; never revealed to the guest.
    path: PathBuf,
    /// File name only, used for extension checks and display.
    name: String,
    /// Size observed when the handle was created, in bytes.
    size: u64,
}

impl Blob {
    /// Create a handle for `path`, reading its metadata up front.
    ///
    /// # Errors
    ///
    /// Returns the host's I/O error when the file cannot be stat'ed.
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        let metadata = std::fs::metadata(path)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        Ok(Self {
            path: path.to_path_buf(),
            name,
            size: metadata.len(),
        })
    }

    /// The file name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The file size in bytes at the time the handle was created.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Read at most `MAX_BLOB_READ` bytes starting at `offset`.
    pub(crate) fn read(&self, offset: u64, len: u32) -> Result<Vec<u8>, PluginError> {
        let requested = len.min(MAX_BLOB_READ) as usize;
        if requested == 0 || offset >= self.size {
            return Ok(Vec::new());
        }
        let remaining = self.size - offset;
        let to_read = (requested as u64).min(remaining) as usize;
        let mut file = File::open(&self.path).map_err(|error| to_plugin_error(&error))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| to_plugin_error(&error))?;
        let mut buffer = vec![0u8; to_read];
        let mut filled = 0;
        while filled < to_read {
            match file.read(&mut buffer[filled..]) {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(to_plugin_error(&error)),
            }
        }
        buffer.truncate(filled);
        Ok(buffer)
    }
}

/// A writable handle as declared by the WIT `types` interface.
///
/// Editing content fields is not supported by this host slice: the host never
/// passes a `writable-blob` to a guest and `write` / `truncate` always report
/// `not-supported`. The type exists so the guest's imported `types` interface
/// links and so a future `set` implementation has a place to grow.
pub struct WritableBlob {
    /// Path of the file on the host.
    #[allow(dead_code)]
    path: PathBuf,
    /// File name only.
    #[allow(dead_code)]
    name: String,
    /// Size in bytes at the time the handle was created.
    #[allow(dead_code)]
    size: u64,
}

impl WritableBlob {
    /// The file name.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// The file size in bytes.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Read-only access, sharing the same capped semantics as [`Blob::read`].
    pub(crate) fn read(&self, offset: u64, len: u32) -> Result<Vec<u8>, PluginError> {
        let requested = len.min(MAX_BLOB_READ) as usize;
        if requested == 0 || offset >= self.size {
            return Ok(Vec::new());
        }
        let remaining = self.size - offset;
        let to_read = (requested as u64).min(remaining) as usize;
        let mut file = File::open(&self.path).map_err(|error| to_plugin_error(&error))?;
        file.seek(SeekFrom::Start(offset))
            .map_err(|error| to_plugin_error(&error))?;
        let mut buffer = vec![0u8; to_read];
        let mut filled = 0;
        while filled < to_read {
            match file.read(&mut buffer[filled..]) {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(to_plugin_error(&error)),
            }
        }
        buffer.truncate(filled);
        Ok(buffer)
    }
}

/// Translate a host I/O failure into the WIT `plugin-error` the guest sees.
pub(crate) fn to_plugin_error(error: &std::io::Error) -> PluginError {
    match error.kind() {
        std::io::ErrorKind::NotFound => PluginError::NotFound,
        std::io::ErrorKind::PermissionDenied => PluginError::AccessDenied,
        std::io::ErrorKind::AlreadyExists => PluginError::Exists,
        _ => PluginError::Io(error.to_string()),
    }
}
