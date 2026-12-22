//! The viewer-plugin runtime: loading a `viewer-plugin` component, opening a
//! document and translating its rendered content into host-side types.

use std::path::Path;

use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceAny, ResourceTable};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder};

use crate::bindings_viewer;
use crate::bindings_viewer::exports::lumafiles::plugin::lifecycle as guest_lifecycle;
use crate::bindings_viewer::exports::lumafiles::plugin::viewer::{
    Document, Hit, Options, SearchFlags,
};
use crate::blob::Blob;
use crate::content::HostOptions;
use crate::error::HostError;
use crate::host::HostState;
use crate::manifest::{API_VERSION, PluginManifest};
use crate::watchdog::{SHUTDOWN_TIMEOUT, Watchdog, guard_call, guard_call_with_limit};

/// A decoded RGBA image (four bytes per pixel, row-major, top-left origin).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Pixel bytes, `width * height * 4` long.
    pub rgba: Vec<u8>,
}

/// What a viewer plugin rendered for the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WasmDocument {
    /// Plain text, optionally monospace and/or with a syntax hint.
    Text {
        /// The document text.
        text: String,
        /// Whether the plugin suggests a monospace font.
        monospace: bool,
        /// Syntax highlighting hint such as `"json"`.
        syntax: Option<String>,
    },
    /// A raster image.
    Image(WasmImage),
    /// A table with columns and rows.
    Table {
        /// Column headers.
        columns: Vec<String>,
        /// Rows as string cells, one vector per row.
        rows: Vec<Vec<String>>,
        /// Total number of rows the document has (may exceed `rows.len()`).
        total_rows: u64,
    },
    /// A paginated document rendered on demand through [`WasmViewer::render_page`].
    Paged {
        /// Number of pages.
        page_count: u32,
        /// Page width in pixels.
        page_width: u32,
        /// Page height in pixels.
        page_height: u32,
    },
}

/// Display options passed to `viewer::open` and `session::set-options`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewerOptions {
    /// Wrap long lines.
    pub wrap: bool,
    /// Fit images to the viewport.
    pub fit: bool,
    /// Only shrink images larger than the viewport when fitting.
    pub fit_larger_only: bool,
    /// Center the content.
    pub center: bool,
    /// Dark theme hint.
    pub dark: bool,
}

impl Default for ViewerOptions {
    fn default() -> Self {
        Self {
            wrap: true,
            fit: true,
            fit_larger_only: true,
            center: false,
            dark: false,
        }
    }
}

impl From<ViewerOptions> for Options {
    fn from(options: ViewerOptions) -> Self {
        Self {
            wrap: options.wrap,
            fit: options.fit,
            fit_larger_only: options.fit_larger_only,
            center: options.center,
            dark: options.dark,
        }
    }
}

/// Flags for [`WasmViewer::search`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WasmSearchFlags {
    /// Match case.
    pub match_case: bool,
    /// Match whole words only.
    pub whole_words: bool,
    /// Search backwards from the cursor.
    pub backwards: bool,
}

/// One search hit inside a paginated document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmHit {
    /// Page index (zero-based).
    pub page: u32,
    /// Start offset inside the page's text.
    pub start: u32,
    /// Length of the match.
    pub len: u32,
}

/// A loaded viewer plugin (the `viewer-plugin` world of
/// `lumafiles:plugin@0.2.0`).
///
/// Holds the wasm store, the component instance and at most one open session.
/// Calls are synchronous and not re-entrant; the type is `Send` and belongs on
/// a background worker. After a guest trap the instance cannot be re-entered
/// (later calls return [`HostError::Wasm`]), so drop and reopen it.
///
/// Every guest entry point (`lifecycle::init`, `shutdown`, `detect-string`,
/// `open`, the session methods, `thumbnail`, and the resource drop performed
/// by `close_session`) runs under the epoch watchdog configured by
/// [`HostOptions::call_timeout`] ([`crate::DEFAULT_CALL_TIMEOUT`] by default).
/// `shutdown` and `close_session` use a short 250 ms limit when the watchdog
/// is enabled (`call_timeout: Some`). A call that exceeds its limit returns
/// [`HostError::Timeout`] and poisons the value:
/// [`WasmViewer::is_poisoned`] becomes `true` and every later call fails fast
/// with [`HostError::Timeout`] until the value is dropped and reopened.
pub struct WasmViewer {
    store: Store<HostState>,
    world: bindings_viewer::ViewerPlugin,
    watchdog: Watchdog,
    plugin_id: String,
    detect_override: Option<String>,
    session: Option<ResourceAny>,
    shut_down: bool,
}

impl WasmViewer {
    /// Compile `wasm_path`, link the host imports, instantiate the component
    /// and call `lifecycle::init`.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — a plugin data/cache directory could not be created.
    /// * [`HostError::Wasm`] — the component is invalid, imports do not match,
    ///   instantiation fails, or the guest trapped during `init`.
    /// * [`HostError::Plugin`] — the guest's `init` returned an error string.
    /// * [`HostError::Timeout`] — the guest exceeded `call_timeout` while
    ///   instantiating or during `lifecycle::init`; the watchdog is stopped
    ///   and no viewer value is returned.
    pub fn open(
        manifest: PluginManifest,
        wasm_path: &Path,
        options: HostOptions,
    ) -> Result<Self, HostError> {
        let plugin_id = if options.plugin_id.is_empty() {
            manifest.id.clone()
        } else {
            options.plugin_id.clone()
        };
        std::fs::create_dir_all(&options.data_dir)?;
        std::fs::create_dir_all(&options.cache_dir)?;

        let watchdog = Watchdog::new(options.call_timeout)?;
        let engine = watchdog.engine();
        let component = Component::from_file(engine, wasm_path).map_err(|error| {
            HostError::wasm(format!(
                "failed to load component {}: {error}",
                wasm_path.display()
            ))
        })?;

        let mut linker: Linker<HostState> = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_sync(&mut linker)
            .map_err(|error| HostError::wasm(format!("failed to link WASI imports: {error}")))?;
        bindings_viewer::ViewerPlugin::add_to_linker::<HostState, HasSelf<HostState>>(
            &mut linker,
            |state| state,
        )
        .map_err(|error| {
            HostError::wasm(format!("failed to link lumafiles plugin imports: {error}"))
        })?;

        let mut wasi = WasiCtxBuilder::new();
        wasi.allow_blocking_current_thread(true);
        wasi.preopened_dir(&options.data_dir, "/data", FsPerms::ReadWrite)
            .map_err(|error| {
                HostError::wasm(format!(
                    "failed to preopen data dir {} as /data: {error}",
                    options.data_dir.display()
                ))
            })?;
        wasi.preopened_dir(&options.cache_dir, "/cache", FsPerms::ReadWrite)
            .map_err(|error| {
                HostError::wasm(format!(
                    "failed to preopen cache dir {} as /cache: {error}",
                    options.cache_dir.display()
                ))
            })?;
        let wasi = wasi.build();
        let state = HostState::new(
            wasi,
            ResourceTable::new(),
            plugin_id.clone(),
            options.data_dir.clone(),
            options.language.clone(),
            options.dark_mode,
        );
        let mut store = Store::new(engine, state);
        watchdog.idle(&mut store);
        let world = guard_call(
            &watchdog,
            &mut store,
            &format!("instantiate plugin `{}`", manifest.id),
            |store| bindings_viewer::ViewerPlugin::instantiate(store, &component, &linker),
        )?;
        let config = guest_lifecycle::PluginConfig {
            api_version: API_VERSION.to_owned(),
            language: options.language.clone(),
            settings: None,
        };
        let init = guard_call(
            &watchdog,
            &mut store,
            &format!("plugin `{}` lifecycle::init", manifest.id),
            |store| world.lumafiles_plugin_lifecycle().call_init(store, &config),
        )?;
        if let Err(message) = init {
            return Err(HostError::plugin(format!(
                "plugin `{}` failed to initialize: {message}",
                manifest.id
            )));
        }
        Ok(Self {
            store,
            world,
            watchdog,
            plugin_id,
            detect_override: manifest.viewer.detect.clone(),
            session: None,
            shut_down: false,
        })
    }

    /// The plugin id used in log records.
    pub fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    /// The effective detection string: `[viewer] detect` from the manifest
    /// when set, otherwise the guest's exported `detect-string`.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] when the guest traps; [`HostError::Plugin`] after
    /// shutdown.
    pub fn detect_string(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        if let Some(override_string) = &self.detect_override {
            return Ok(override_string.clone());
        }
        self.guest_detect_string()
    }

    /// The guest's exported `detect-string`, ignoring any manifest override.
    ///
    /// # Errors
    ///
    /// [`HostError::Wasm`] when the guest traps; [`HostError::Plugin`] after
    /// shutdown; [`HostError::Timeout`] when the guest exceeds the watchdog
    /// limit (the value is then poisoned).
    pub fn guest_detect_string(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        let world = self.world.lumafiles_plugin_viewer();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "viewer::detect-string",
            |store| world.call_detect_string(store),
        )
    }

    /// Open `file` with a new session and return its content. Any previously
    /// open session is closed first.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — the host could not open the file.
    /// * [`HostError::Plugin`] — the guest returned a `plugin-error`.
    /// * [`HostError::Wasm`] — the guest trapped.
    /// * [`HostError::Timeout`] — the guest exceeded the watchdog limit in
    ///   `open` or `session::content`; the value is then poisoned.
    pub fn open_file(
        &mut self,
        file: &Path,
        options: ViewerOptions,
    ) -> Result<WasmDocument, HostError> {
        self.ensure_running()?;
        self.close_session();
        // A looping guest destructor in `close_session` poisons the value.
        self.ensure_running()?;
        let blob = Blob::open(file)?;
        let handle =
            self.store.data_mut().table.push(blob).map_err(|error| {
                HostError::wasm(format!("blob resource table is full: {error}"))
            })?;
        let rep = handle.rep();
        let opened = {
            let viewer = self.world.lumafiles_plugin_viewer();
            guard_call(&self.watchdog, &mut self.store, "viewer::open", |store| {
                viewer.call_open(store, handle, options.into())
            })
        };
        match opened {
            Ok(Ok(session)) => {
                self.session = Some(session);
                self.content()
            }
            Ok(Err(error)) => {
                self.delete_blob(rep);
                Err(plugin_error_to_host(error))
            }
            Err(error) => {
                self.delete_blob(rep);
                Err(error)
            }
        }
    }

    /// The content of the currently open session.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open or after shutdown;
    /// [`HostError::Wasm`] when the guest traps.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn content(&mut self) -> Result<WasmDocument, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        let document = guard_call(
            &self.watchdog,
            &mut self.store,
            "session::content",
            |store| viewer.session().call_content(store, session),
        )?;
        Ok(convert_document(document))
    }

    /// Read a page of rows from a table document.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open or after shutdown;
    /// [`HostError::Wasm`] when the guest traps.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn rows_at(&mut self, offset: u64, count: u32) -> Result<Vec<Vec<String>>, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "session::rows-at",
            |store| viewer.session().call_rows_at(store, session, offset, count),
        )
    }

    /// Render one page of a paginated document through the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open, the guest returns a
    /// `plugin-error`, or after shutdown; [`HostError::Wasm`] on a trap.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn render_page(
        &mut self,
        index: u32,
        width: u32,
        height: u32,
    ) -> Result<WasmImage, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        let image = guard_call(
            &self.watchdog,
            &mut self.store,
            "session::render-page",
            |store| {
                viewer
                    .session()
                    .call_render_page(store, session, index, width, height)
            },
        )?;
        match image {
            Ok(image) => Ok(convert_image(image)),
            Err(error) => Err(plugin_error_to_host(error)),
        }
    }

    /// Search the currently open paged document.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open or after shutdown;
    /// [`HostError::Wasm`] when the guest traps.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn search(
        &mut self,
        query: &str,
        flags: WasmSearchFlags,
        from: Option<WasmHit>,
    ) -> Result<Option<WasmHit>, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let flags = SearchFlags::empty()
            | if flags.match_case {
                SearchFlags::MATCH_CASE
            } else {
                SearchFlags::empty()
            }
            | if flags.whole_words {
                SearchFlags::WHOLE_WORDS
            } else {
                SearchFlags::empty()
            }
            | if flags.backwards {
                SearchFlags::BACKWARDS
            } else {
                SearchFlags::empty()
            };
        let from = from.map(|hit| Hit {
            page: hit.page,
            start: hit.start,
            len: hit.len,
        });
        let viewer = self.world.lumafiles_plugin_viewer();
        let hit = guard_call(
            &self.watchdog,
            &mut self.store,
            "session::search",
            |store| {
                viewer
                    .session()
                    .call_search(store, session, query, flags, from)
            },
        )?;
        Ok(hit.map(|hit| WasmHit {
            page: hit.page,
            start: hit.start,
            len: hit.len,
        }))
    }

    /// Tell the open session about new display options.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open or after shutdown;
    /// [`HostError::Wasm`] when the guest traps.
    /// [`HostError::Timeout`] when the guest exceeds the watchdog limit.
    pub fn set_options(&mut self, options: ViewerOptions) -> Result<(), HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        guard_call(
            &self.watchdog,
            &mut self.store,
            "session::set-options",
            |store| {
                viewer
                    .session()
                    .call_set_options(store, session, options.into())
            },
        )
    }

    /// Ask the plugin for a thumbnail of `file`, if it supports one.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — the host could not open the file.
    /// * [`HostError::Wasm`] — the guest trapped.
    /// * [`HostError::Timeout`] — the guest exceeded the watchdog limit; the
    ///   value is then poisoned.
    pub fn thumbnail(
        &mut self,
        file: &Path,
        width: u32,
        height: u32,
    ) -> Result<Option<WasmImage>, HostError> {
        self.ensure_running()?;
        let blob = Blob::open(file)?;
        let handle =
            self.store.data_mut().table.push(blob).map_err(|error| {
                HostError::wasm(format!("blob resource table is full: {error}"))
            })?;
        let rep = handle.rep();
        let thumbnail = {
            let viewer = self.world.lumafiles_plugin_viewer();
            guard_call(
                &self.watchdog,
                &mut self.store,
                "viewer::thumbnail",
                |store| viewer.call_thumbnail(store, handle, width, height),
            )
        };
        self.delete_blob(rep);
        let thumbnail = thumbnail?;
        Ok(thumbnail.map(convert_image))
    }

    /// Close the currently open session, if any.
    ///
    /// Dropping the session may run guest destructor code; when the watchdog
    /// is enabled that drop is bounded by a short 250 ms limit. A failure is
    /// logged and the session handle is forgotten; if the drop timed out the
    /// value is poisoned like any other timed-out guest call.
    pub fn close_session(&mut self) {
        if let Some(session) = self.session.take() {
            if self.is_poisoned() {
                // The instance is trapped; just forget the handle. The store
                // and its resource table are dropped with the plugin.
                return;
            }
            if let Err(error) = guard_call_with_limit(
                &self.watchdog,
                &mut self.store,
                "session drop",
                SHUTDOWN_TIMEOUT,
                |store| session.resource_drop(store),
            ) {
                tracing::warn!(
                    target: "nohrs_plugin_host",
                    plugin = %self.plugin_id,
                    "closing viewer session failed: {error}"
                );
            }
        }
    }

    /// Call `lifecycle::shutdown` once and close any open session. Idempotent;
    /// also called by `Drop`.
    ///
    /// The guest call is bounded by a short 250 ms watchdog limit when the
    /// watchdog is enabled; a trap or timeout is logged and swallowed and the
    /// ticker thread is stopped. After an earlier timeout the guest is not
    /// called at all (the instance cannot be re-entered).
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.session = None;
        if self.is_poisoned() {
            tracing::debug!(
                target: "nohrs_plugin_host",
                plugin = %self.plugin_id,
                "skipping lifecycle::shutdown for a viewer stopped by the watchdog"
            );
            self.watchdog.stop();
            return;
        }
        let world = self.world.lumafiles_plugin_lifecycle();
        if let Err(error) = guard_call_with_limit(
            &self.watchdog,
            &mut self.store,
            "lifecycle::shutdown",
            SHUTDOWN_TIMEOUT,
            |store| world.call_shutdown(store),
        ) {
            tracing::warn!(
                target: "nohrs_plugin_host",
                plugin = %self.plugin_id,
                "lifecycle::shutdown failed: {error}"
            );
        }
        self.watchdog.stop();
    }

    /// Whether [`WasmViewer::shutdown`] has run.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
    }

    /// Whether a guest call was interrupted by the watchdog.
    ///
    /// The wasmtime component instance cannot be re-entered after an
    /// interruption, so a poisoned viewer fails every later guest call fast
    /// with [`HostError::Timeout`]; drop it and open a fresh instance.
    pub fn is_poisoned(&self) -> bool {
        self.store.data().is_poisoned()
    }

    fn active_session(&self) -> Result<ResourceAny, HostError> {
        self.session.ok_or_else(|| {
            HostError::plugin(format!(
                "plugin `{}` has no open viewer session",
                self.plugin_id
            ))
        })
    }

    fn ensure_running(&self) -> Result<(), HostError> {
        if self.shut_down {
            Err(HostError::plugin(format!(
                "plugin `{}` has been shut down",
                self.plugin_id
            )))
        } else if self.is_poisoned() {
            Err(HostError::timeout(format!(
                "an earlier call was interrupted by the watchdog; drop and reopen plugin `{}`",
                self.plugin_id
            )))
        } else {
            Ok(())
        }
    }

    /// Release a host-owned blob after a failed `open`/`thumbnail` call.
    fn delete_blob(&mut self, rep: u32) {
        let _ = self
            .store
            .data_mut()
            .table
            .delete(Resource::<Blob>::new_own(rep));
    }
}

impl Drop for WasmViewer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn plugin_error_to_host(error: impl std::fmt::Debug) -> HostError {
    HostError::plugin(format!("{error:?}"))
}

fn convert_image(image: crate::bindings_viewer::lumafiles::plugin::types::Image) -> WasmImage {
    WasmImage {
        width: image.width,
        height: image.height,
        rgba: image.rgba,
    }
}

fn convert_document(document: Document) -> WasmDocument {
    match document {
        Document::Text(doc) => WasmDocument::Text {
            text: doc.text,
            monospace: doc.monospace,
            syntax: doc.syntax,
        },
        Document::Image(image) => WasmDocument::Image(convert_image(image)),
        Document::Table(doc) => WasmDocument::Table {
            columns: doc.columns,
            rows: doc.rows,
            total_rows: doc.total_rows,
        },
        Document::Paged(doc) => WasmDocument::Paged {
            page_count: doc.page_count,
            page_width: doc.page_width,
            page_height: doc.page_height,
        },
    }
}
