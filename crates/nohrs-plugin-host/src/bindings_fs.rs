//! Generated bindings for the `fs-plugin` world of `lumafiles:plugin@0.2.0`.
//!
//! Same `with` mappings as [`crate::bindings`]; the `host` and `types` import
//! traits generated here get their implementations from
//! [`crate::host::impl_host_imports`].
//!
//! `wasi:io/streams@0.2.0` (implicitly imported because the exported
//! `fs-provider` interface takes `input-stream`/`output-stream` handles) is
//! mapped onto wasmtime-wasi's *synchronous* WASI bindings: the resource types
//! then are `wasmtime_wasi::p2::DynInputStream`/`DynOutputStream`
//! (`Box<dyn ...>`), exactly what `wasmtime_wasi::p2::add_to_linker_sync`
//! stores in the resource table. The WASI interfaces themselves are linked by
//! `add_to_linker_sync`; this module's `FsPlugin::add_to_linker` would add
//! them a second time and require `HostState` to implement the WASI host
//! traits, so [`crate::fs::WasmFsPlugin::open`] links only the two lumafiles
//! interfaces (`host`, `types`) with their per-interface linkers.
//!
//! `wit/deps/io.wit` is wasmtime-wasi 52's `wasi:io@0.2.12` WIT re-declared
//! as `0.2.0` (all its items are `@since(0.2.0)` upstream) so the shared WIT
//! can use the SDK's `wasi:io/streams@0.2.0` reference; the full copy note is
//! at the top of that file. The compiled guest's 0.2.0 import is linked
//! against wasmtime-wasi's semver-compatible 0.2.12 implementation.
//!
//! The fs world also imports `wasi:io/error`, `wasi:io/poll`,
//! `wasi:clocks/monotonic-clock` and the `wasi:sockets` interfaces `network`,
//! `instance-network`, `tcp`, `tcp-create-socket` and `ip-name-lookup`.
//! `wit/deps/sockets.wit` and `wit/deps/clocks.wit` are wasmtime-wasi 52's WIT
//! re-declared as 0.2.0 the same way as `io.wit`; the `"wasi"` prefix mapping
//! resolves them to wasmtime-wasi's sync bindings too, and `add_to_linker_sync`
//! already registers the matching socket/clocks host implementations. The
//! host gates them per plugin through `WasiCtxBuilder::socket_addr_check` and
//! `allow_tcp`/`allow_udp`/`allow_ip_name_lookup` in `WasmFsPlugin::open`
//! (see `crate::sockets`); `FsPlugin::add_to_linker` is still not used.

wasmtime::component::bindgen!({
    path: "wit",
    world: "fs-plugin",
    with: {
        "lumafiles:plugin/types.blob": crate::blob::Blob,
        "lumafiles:plugin/types.writable-blob": crate::blob::WritableBlob,
        "lumafiles:plugin/host.progress": crate::host::Progress,
        "wasi": wasmtime_wasi::p2::bindings::sync,
    },
    imports: { default: trappable },
});
