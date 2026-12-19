use serde::Serialize;

/// A filesystem entry as produced by the services layer and consumed by the UI.
///
/// Field types are intentionally primitive (`String`, `u64`) so this type stays
/// free of any toolkit or service dependency and can live at the bottom of the
/// dependency graph in `nohrs-models`.
#[derive(Debug, Serialize, Clone)]
pub struct FileEntryDto {
    /// File or directory name (final path component).
    pub name: String,
    /// Full path to the entry.
    pub path: String,
    /// Entry kind as a string (`"file"`, `"dir"`, or `"symlink"`), matching the
    /// values emitted by the listing service.
    pub kind: String,
    /// Size in bytes.
    pub size: u64,
    /// Last modification time as a Unix timestamp in seconds.
    pub modified: u64,
}
