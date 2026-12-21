//! Generated bindings for the `fs-plugin` world of `lumafiles:plugin@0.2.0`.
//!
//! Same `with` mappings as [`crate::bindings`]; the `host` and `types` import
//! traits generated here get their implementations from
//! [`crate::host::impl_host_imports`].

wasmtime::component::bindgen!({
    path: "wit/lumafiles-plugin.wit",
    world: "fs-plugin",
    with: {
        "lumafiles:plugin/types.blob": crate::blob::Blob,
        "lumafiles:plugin/types.writable-blob": crate::blob::WritableBlob,
        "lumafiles:plugin/host.progress": crate::host::Progress,
    },
    imports: { default: trappable },
});
