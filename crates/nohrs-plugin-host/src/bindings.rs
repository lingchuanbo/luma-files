//! Generated bindings for the `content-plugin` world of
//! `lumafiles:plugin@0.2.0`.
//!
//! The `with` table replaces the host-defined resources with types from this
//! crate so the host can store real data in its `ResourceTable`:
//!
//! * `types.blob` -> [`crate::blob::Blob`]
//! * `types.writable-blob` -> [`crate::blob::WritableBlob`]
//! * `host.progress` -> [`crate::host::Progress`]

wasmtime::component::bindgen!({
    // The directory form resolves `wit/deps/` (`wasi:io`, `wasi:clocks` and
    // `wasi:sockets` at 0.2.0, which the fs world refers to); the
    // `content-plugin` world itself imports no WASI interface.
    path: "wit",
    world: "content-plugin",
    with: {
        "lumafiles:plugin/types.blob": crate::blob::Blob,
        "lumafiles:plugin/types.writable-blob": crate::blob::WritableBlob,
        "lumafiles:plugin/host.progress": crate::host::Progress,
    },
    // Host imports may trap (e.g. on an invalid resource handle); generated
    // host functions return `wasmtime::Result<..>` so the host can use `?`.
    imports: { default: trappable },
});
