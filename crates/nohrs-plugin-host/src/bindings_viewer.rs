//! Generated bindings for the `viewer-plugin` world of
//! `lumafiles:plugin@0.2.0`.
//!
//! Same `with` mappings as [`crate::bindings`]; the `host` and `types` import
//! traits generated here get their implementations from the same macro in
//! [`crate::host`].

wasmtime::component::bindgen!({
    path: "wit/lumafiles-plugin.wit",
    world: "viewer-plugin",
    with: {
        "lumafiles:plugin/types.blob": crate::blob::Blob,
        "lumafiles:plugin/types.writable-blob": crate::blob::WritableBlob,
        "lumafiles:plugin/host.progress": crate::host::Progress,
    },
    imports: { default: trappable },
});
