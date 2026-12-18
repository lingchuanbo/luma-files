//! Directory listing with stable, case-insensitive ordering and cursor paging,
//! plus synchronous file mutation operations (see [`ops`]) and the trash
//! (see [`trash`]).

/// The atomic write the configuration files use.
pub mod atomic;
/// Removing empty directories for the folder menu's cleanup.
pub mod empty_dirs;
/// Synchronous directory listing.
pub mod listing;
/// Synchronous file mutation operations with cross-volume and conflict handling.
pub mod ops;
/// Rules that move a folder's entries into subfolders (the organizer).
pub mod organize;
/// Paths the user parks for a moment, kept across restarts.
pub mod shelf;
/// Directory sizes as a tree, and the treemap layout that draws them.
pub mod space;
/// Progress and cancellation for long copy, move and delete runs.
pub mod transfer;
/// Listing, restoring from, and emptying the trash.
pub mod trash;
pub use atomic::write_atomically;
