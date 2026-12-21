# `nohrs-plugin-host` test fixtures

The integration tests in `tests/content_plugin.rs` run real WebAssembly
components built for `wasm32-wasip2`:

| Fixture | Built from | Purpose |
|---|---|---|
| `fixtures/content_guest.wasm` | `tests/guest/` (this crate) | Exercises every host import (`log`, `kv-*`, `secret-*`, `ask`, `notify`, `language`, `dark-mode`), the `blob` resource (`name`, `size`, `read`, the 4 MiB cap, EOF), every `field-kind` / `field-value` / `get-result` variant, `fulltext`, `dir-changed`, `shutdown`, a guest `plugin-error`, and a guest trap. |
| `fixtures/linecount.wasm` | The SDK/template `linecount` example (`noh plugin new linecount --kind content`) | Proves the host loads exactly what the template + `noh plugin build` produce: `detect-string`, one `Lines` int64 slow field, `Slow` for files over 1 MiB on the fast pass, `Unsupported` for unknown fields. |

Both are test data only; plugin authors never need them.

## Rebuilding the fixtures

Prerequisites: Rust with the `wasm32-wasip2` target (`rustup target add
wasm32-wasip2`) and the wasm32-wasip2 std component adapter that ships with it.
`wit-bindgen = "0.57.1"` is fetched from crates.io (see `tests/guest/Cargo.toml`).
On Windows, run from a `vcvars64` shell because the wit-bindgen proc macro needs
the MSVC linker.

```powershell
# From the repository root:
cargo build --release --target wasm32-wasip2 `
  --manifest-path crates/nohrs-plugin-host/tests/guest/Cargo.toml `
  --target-dir target/verify/p4-host-guest/guest-target
copy target/verify/p4-host-guest/guest-target/wasm32-wasip2/release/content_guest.wasm `
  crates/nohrs-plugin-host/tests/fixtures/content_guest.wasm
```

The guest's `wit_bindgen::generate!` points at `../../wit`, i.e. the
authoritative `crates/nohrs-plugin-host/wit/lumafiles-plugin.wit`; it does not
carry its own copy of the WIT. The WIT world used is
`lumafiles:plugin/content-plugin`, which imports `host` **and** `types` so the
guest receives the host-owned `blob` / `writable-blob` resources and can call
`file.name()`, `file.size()` and `file.read(...)`.

Rebuild `fixtures/linecount.wasm` with the `noh plugin build` flow of the
`linecount` template (or copy the built
`target/wasm32-wasip2/release/linecount.wasm` from that template). The fixture
is pinned so host tests do not depend on the template's build state.

The compiled `.wasm` artifacts are checked in deliberately: `cargo test -p
nohrs-plugin-host` must exercise real components on any machine with a Rust
toolchain, without needing the `wasm32-wasip2` target or a nested Cargo build.
