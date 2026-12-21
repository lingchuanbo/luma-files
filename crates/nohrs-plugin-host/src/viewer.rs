//! The viewer-plugin runtime: loading a `viewer-plugin` component, opening a
//! document and translating its rendered content into host-side types.

use std::path::Path;

use wasmtime::component::{Component, HasSelf, Linker, Resource, ResourceAny, ResourceTable};
use wasmtime::{Config, Engine, Store};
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
pub struct WasmViewer {
    store: Store<HostState>,
    world: bindings_viewer::ViewerPlugin,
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

        let mut config = Config::new();
        config.wasm_component_model(true);
        let engine = Engine::new(&config)
            .map_err(|error| HostError::wasm(format!("failed to create wasm engine: {error}")))?;
        let component = Component::from_file(&engine, wasm_path).map_err(|error| {
            HostError::wasm(format!(
                "failed to load component {}: {error}",
                wasm_path.display()
            ))
        })?;

        let mut linker: Linker<HostState> = Linker::new(&engine);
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
        let mut store = Store::new(&engine, state);
        let world = bindings_viewer::ViewerPlugin::instantiate(&mut store, &component, &linker)
            .map_err(|error| {
                HostError::wasm(format!(
                    "failed to instantiate plugin `{}`: {error}",
                    manifest.id
                ))
            })?;
        let config = guest_lifecycle::PluginConfig {
            api_version: API_VERSION.to_owned(),
            language: options.language.clone(),
            settings: None,
        };
        let init = world
            .lumafiles_plugin_lifecycle()
            .call_init(&mut store, &config)
            .map_err(|error| {
                HostError::wasm(format!(
                    "plugin `{}` trapped during lifecycle::init: {error}",
                    manifest.id
                ))
            })?;
        if let Err(message) = init {
            return Err(HostError::plugin(format!(
                "plugin `{}` failed to initialize: {message}",
                manifest.id
            )));
        }
        Ok(Self {
            store,
            world,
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
    /// shutdown.
    pub fn guest_detect_string(&mut self) -> Result<String, HostError> {
        self.ensure_running()?;
        self.world
            .lumafiles_plugin_viewer()
            .call_detect_string(&mut self.store)
            .map_err(|error| HostError::wasm(format!("viewer::detect-string trapped: {error}")))
    }

    /// Open `file` with a new session and return its content. Any previously
    /// open session is closed first.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — the host could not open the file.
    /// * [`HostError::Plugin`] — the guest returned a `plugin-error`.
    /// * [`HostError::Wasm`] — the guest trapped.
    pub fn open_file(
        &mut self,
        file: &Path,
        options: ViewerOptions,
    ) -> Result<WasmDocument, HostError> {
        self.ensure_running()?;
        self.close_session();
        let blob = Blob::open(file)?;
        let handle =
            self.store.data_mut().table.push(blob).map_err(|error| {
                HostError::wasm(format!("blob resource table is full: {error}"))
            })?;
        let rep = handle.rep();
        let opened =
            self.world
                .lumafiles_plugin_viewer()
                .call_open(&mut self.store, handle, options.into());
        let opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                let _ = self
                    .store
                    .data_mut()
                    .table
                    .delete(Resource::<Blob>::new_own(rep));
                return Err(HostError::wasm(format!("viewer::open trapped: {error}")));
            }
        };
        match opened {
            Ok(session) => {
                self.session = Some(session);
                self.content()
            }
            Err(error) => {
                let _ = self
                    .store
                    .data_mut()
                    .table
                    .delete(Resource::<Blob>::new_own(rep));
                Err(plugin_error_to_host(error))
            }
        }
    }

    /// The content of the currently open session.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open or after shutdown;
    /// [`HostError::Wasm`] when the guest traps.
    pub fn content(&mut self) -> Result<WasmDocument, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        let document = viewer
            .session()
            .call_content(&mut self.store, session)
            .map_err(|error| HostError::wasm(format!("session::content trapped: {error}")))?;
        Ok(convert_document(document))
    }

    /// Read a page of rows from a table document.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open or after shutdown;
    /// [`HostError::Wasm`] when the guest traps.
    pub fn rows_at(&mut self, offset: u64, count: u32) -> Result<Vec<Vec<String>>, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        viewer
            .session()
            .call_rows_at(&mut self.store, session, offset, count)
            .map_err(|error| HostError::wasm(format!("session::rows-at trapped: {error}")))
    }

    /// Render one page of a paginated document through the guest.
    ///
    /// # Errors
    ///
    /// [`HostError::Plugin`] when no session is open, the guest returns a
    /// `plugin-error`, or after shutdown; [`HostError::Wasm`] on a trap.
    pub fn render_page(
        &mut self,
        index: u32,
        width: u32,
        height: u32,
    ) -> Result<WasmImage, HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        let image = viewer
            .session()
            .call_render_page(&mut self.store, session, index, width, height)
            .map_err(|error| HostError::wasm(format!("session::render-page trapped: {error}")))?;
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
        let hit = viewer
            .session()
            .call_search(&mut self.store, session, query, flags, from)
            .map_err(|error| HostError::wasm(format!("session::search trapped: {error}")))?;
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
    pub fn set_options(&mut self, options: ViewerOptions) -> Result<(), HostError> {
        self.ensure_running()?;
        let session = self.active_session()?;
        let viewer = self.world.lumafiles_plugin_viewer();
        viewer
            .session()
            .call_set_options(&mut self.store, session, options.into())
            .map_err(|error| HostError::wasm(format!("session::set-options trapped: {error}")))
    }

    /// Ask the plugin for a thumbnail of `file`, if it supports one.
    ///
    /// # Errors
    ///
    /// * [`HostError::Io`] — the host could not open the file.
    /// * [`HostError::Wasm`] — the guest trapped.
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
        let thumbnail = self.world.lumafiles_plugin_viewer().call_thumbnail(
            &mut self.store,
            handle,
            width,
            height,
        );
        let _ = self
            .store
            .data_mut()
            .table
            .delete(Resource::<Blob>::new_own(rep));
        let thumbnail = thumbnail
            .map_err(|error| HostError::wasm(format!("viewer::thumbnail trapped: {error}")))?;
        Ok(thumbnail.map(convert_image))
    }

    /// Close the currently open session, if any.
    pub fn close_session(&mut self) {
        if let Some(session) = self.session.take() {
            let _ = session.resource_drop(&mut self.store);
        }
    }

    /// Call `lifecycle::shutdown` once and close any open session. Idempotent;
    /// also called by `Drop`.
    pub fn shutdown(&mut self) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.session = None;
        if let Err(error) = self
            .world
            .lumafiles_plugin_lifecycle()
            .call_shutdown(&mut self.store)
        {
            tracing::warn!(
                target: "nohrs_plugin_host",
                plugin = %self.plugin_id,
                "plugin trapped during lifecycle::shutdown: {error}"
            );
        }
    }

    /// Whether [`WasmViewer::shutdown`] has run.
    pub fn is_shut_down(&self) -> bool {
        self.shut_down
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
        } else {
            Ok(())
        }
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
