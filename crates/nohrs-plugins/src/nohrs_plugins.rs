//! The plugin host of LumaFiles: what a plugin is to the rest of the program,
//! and the backends that bring real ones in (design document §2, §3).
//!
//! The rest of the program knows only the traits defined here — so far
//! [`content::ContentProvider`] — and never whether a plugin is a Total
//! Commander DLL in a bridge process or, later, a WASM component. Every method
//! is synchronous and meant to be called from a background thread; nothing in
//! here may be called on the UI thread (§3).
//!
//! This is milestone P0, the technical proof: the bridge process, the pipe
//! protocol, the handshake, the job object and restarting after a crash.
//! [`config`] holds the minimal `plugins.toml` the settings page's content
//! plugin list needs. [`host`] is the registry the explorer's plugin columns
//! share: one bridge per plugin, kept across calls.
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod config;
pub mod content;
pub mod detect;
pub mod host;
pub mod pe;
pub mod tc;
pub mod viewer;

use std::time::{Duration, SystemTime};

pub use content::{
    ContentProvider, ContentState, FieldDef, FieldFlags, FieldKind, FieldResult, FieldValue,
    SortOrder, Substitute,
};
pub use host::ContentHost;
pub use viewer::ViewOptions;

/// Why a plugin call did not come off (design document §3.1).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PluginError {
    /// The plugin has no such capability, or is of a kind nothing here can run.
    #[error("the plugin does not support this")]
    NotSupported,
    /// The plugin's file is not there.
    #[error("the plugin was not found")]
    NotFound,
    /// It is already there, and the call was to create it.
    #[error("it already exists")]
    Exists,
    /// The system would not let the plugin at it.
    #[error("access was denied")]
    AccessDenied,
    /// The user stopped it.
    #[error("it was aborted")]
    Aborted,
    /// The call was given up on after `after`; the plugin may still be busy
    /// with it.
    #[error("{call} did not answer within {after:?}")]
    Timeout {
        /// Which call, by the SDK's name for it.
        call: &'static str,
        /// How long it was given.
        after: Duration,
    },
    /// The bridge process the plugin runs in is gone. What it was doing is
    /// lost; the next call starts a new bridge.
    #[error("the plugin's process ended")]
    Crashed,
    /// A file, a pipe or a process could not be dealt with; the details say what.
    #[error("{0}")]
    Io(String),
    /// The plugin could not reach whatever it talks to.
    #[error("{0}")]
    Network(String),
    /// The plugin needs the user to sign in before it can answer.
    #[error("the plugin needs the user to sign in")]
    AuthRequired,
    /// Anything else; the text says what.
    #[error("{0}")]
    Other(String),
}

/// Where a plugin stands (design document §3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    /// Its bridge is up and answering.
    Ready,
    /// It has not been started yet, or is starting: bridges start on first use.
    Starting,
    /// Its bridge ended unexpectedly, `count` times inside the crash window,
    /// the last of them at `last`.
    Crashed {
        /// How many crashes are inside the window.
        count: u32,
        /// When the last one happened.
        last: Option<SystemTime>,
    },
    /// It crashed too often and is left alone until the user enables it again.
    Disabled,
    /// Its file is gone.
    Missing,
}
