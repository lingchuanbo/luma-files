//! Error type returned by every fallible host operation.

/// Everything that can go wrong while loading or driving a native plugin.
///
/// A guest that reports a `plugin-error` (or a `lifecycle::init` failure
/// string) is surfaced as [`HostError::Plugin`]; traps, malformed components
/// and engine failures are [`HostError::Wasm`]. Callers that only want to show
/// a message can use the [`Display`](fmt::Display) implementation.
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

    /// The plugin itself reported an error (a WIT `plugin-error`, a failed
    /// `lifecycle::init`, or use after [`crate::ContentPlugin::shutdown`]).
    #[error("plugin error: {0}")]
    Plugin(String),

    /// The host does not implement this operation yet.
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl HostError {
    /// Convenience constructor for [`HostError::Wasm`].
    pub(crate) fn wasm(message: impl Into<String>) -> Self {
        Self::Wasm(message.into())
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
