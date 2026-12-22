//! Error type returned by every fallible host operation.

/// Everything that can go wrong while loading or driving a native plugin.
///
/// A guest that reports a `plugin-error` (or a `lifecycle::init` failure
/// string) is surfaced as [`HostError::Plugin`]; traps, malformed components
/// and engine failures are [`HostError::Wasm`]. A guest call that exceeds
/// `HostOptions::call_timeout` is interrupted by the watchdog and surfaced as
/// [`HostError::Timeout`]. A file transfer whose progress reporter declined to
/// continue (the user cancelled, or the guest returned `aborted`) is surfaced
/// as [`HostError::Cancelled`]. Callers that only want to show a message can
/// use the [`Display`](std::fmt::Display) implementation.
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    /// A filesystem operation performed by the host itself failed (reading
    /// `plugin.toml`, creating the plugin data directories, opening the
    /// selected file, ...).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// `plugin.toml` could not be read as a manifest or failed validation.
    #[error("invalid plugin manifest: {0}")]
    Manifest(String),

    /// The component could not be compiled, linked, instantiated, or trapped
    /// while running.
    #[error("wasm error: {0}")]
    Wasm(String),

    /// A guest call exceeded `HostOptions::call_timeout` and was stopped by
    /// the host's epoch watchdog.
    ///
    /// wasmtime cannot re-enter a component instance after it trapped, so the
    /// interrupted plugin value is poisoned: every later guest call on it
    /// fails fast with this variant until the caller drops the value and opens
    /// a fresh instance (see `is_poisoned()` on the plugin types).
    #[error("plugin timed out: {0}")]
    Timeout(String),

    /// The plugin itself reported an error (a WIT `plugin-error`, a failed
    /// `lifecycle::init`, or use after [`crate::ContentPlugin::shutdown`]).
    #[error("plugin error: {0}")]
    Plugin(String),

    /// A file transfer was stopped at the user's request: the progress
    /// reporter returned `false` (and the guest answered `aborted`), or the
    /// guest itself returned `plugin-error::aborted` from `get-file` /
    /// `put-file`.
    ///
    /// This is not a fault: unlike [`HostError::Wasm`] and
    /// [`HostError::Timeout`] it leaves the plugin value healthy and reusable.
    #[error("cancelled")]
    Cancelled,

    /// The host does not implement this operation yet.
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl HostError {
    /// Convenience constructor for [`HostError::Wasm`].
    pub(crate) fn wasm(message: impl Into<String>) -> Self {
        Self::Wasm(message.into())
    }

    /// Convenience constructor for [`HostError::Timeout`].
    pub(crate) fn timeout(message: impl Into<String>) -> Self {
        Self::Timeout(message.into())
    }

    /// Convenience constructor for [`HostError::Manifest`].
    pub(crate) fn manifest(message: impl Into<String>) -> Self {
        Self::Manifest(message.into())
    }

    /// Convenience constructor for [`HostError::Plugin`].
    pub(crate) fn plugin(message: impl Into<String>) -> Self {
        Self::Plugin(message.into())
    }
}

impl From<wasmtime::Error> for HostError {
    fn from(error: wasmtime::Error) -> Self {
        Self::Wasm(error.to_string())
    }
}
