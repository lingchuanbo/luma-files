# `nohrs-plugin-host` test fixtures

The integration tests in `tests/content_plugin.rs` run real WebAssembly
components built for `wasm32-wasip2`:

| Fixture | Built from | Purpose |
|---|---|---|
| `fixtures/content_guest.wasm` | `tests/guest/` (this crate) | Exercises every host import (`log`, `kv-*`, `secret-*`, `ask`, `notify`, `language`, `dark-mode`), the `blob` resource (`name`, `size`, `read`, the 4 MiB cap, EOF), every `field-kind` / `field-value` / `get-result` variant, `fulltext`, `dir-changed`, `shutdown`, a guest `plugin-error`, and a guest trap. |
| `fixtures/linecount.wasm` | The SDK/template `linecount` example (`noh plugin new linecount --kind content`) | Proves the host loads exactly what the template + `noh plugin build` produce: `detect-string`, one `Lines` int64 slow field, `Slow` for files over 1 MiB on the fast pass, `Unsupported` for unknown fields. |
| `fixtures/hang.wasm` | `tests/guest_hang/` (content world) | Watchdog fixture: `get` on field 0 (`Loop`) and `fulltext`/`dir-changed` spin forever; `get` on field 1 (`Sleep`) sleeps 40 ms then returns `"slept"`; field 2 (`Value`) returns `"ok"`. Drives `tests/watchdog.rs`. |
| `fixtures/hang_viewer.wasm` | `tests/guest_hang_viewer/` (viewer world) | Watchdog fixture: a file name containing `loop-open`, `loop-thumb`, `loop-content`, `loop-render`, `loop-rows`, `loop-search`, `loop-options` or `loop-shutdown` makes the matching guest entry point spin forever; other names open a normal one-page document. |
| `fixtures/hang_fs.wasm` | `tests/guest_hang_fs/` (fs world, a copy of SampleFS) | Watchdog fixture: `root_name`/`capabilities` always spin; every other entry point spins when its path/remote argument contains `loop` (`list("\\loop-next")` spins in `listing.next`). Normal arguments behave like SampleFS. |
| `fixtures/socket_guest.wasm` | `tests/guest_socket/` (fs world) | Socket-permission fixture: `execute(path, verb::command("connect host:port"))` opens one outbound TCP connection through `wasi:sockets`, sends `ping\n` and returns the reply (trimmed) as `navigate(reply)`; `"bind"` and `"listen"` probe bind/listen denial. Drives `tests/socket_perms.rs`, which pairs it with a local `TcpListener` and manifests with/without `[permissions] sockets`. |

These are test data only; plugin authors never need them.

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

### Rebuilding the watchdog fixtures

`tests/guest_hang{,_viewer,_fs}/` are standalone workspace crates like
`tests/guest/`; only `tests/watchdog.rs` uses them. Built the same way (from a
`vcvars64` shell, with `CARGO_PROFILE_DEV_DEBUG=none` and `TEMP`/`TMP` under
the repository):

```powershell
cargo build --release --target wasm32-wasip2 `
  --manifest-path crates/nohrs-plugin-host/tests/guest_hang/Cargo.toml `
  --target-dir target/verify/p4-watchdog-guest
copy target/verify/p4-watchdog-guest/wasm32-wasip2/release/hang_guest.wasm `
  crates/nohrs-plugin-host/tests/fixtures/hang.wasm

cargo build --release --target wasm32-wasip2 `
  --manifest-path crates/nohrs-plugin-host/tests/guest_hang_viewer/Cargo.toml `
  --target-dir target/verify/p4-watchdog-guest-viewer
copy target/verify/p4-watchdog-guest-viewer/wasm32-wasip2/release/hang_viewer.wasm `
  crates/nohrs-plugin-host/tests/fixtures/hang_viewer.wasm

cargo build --release --target wasm32-wasip2 `
  --manifest-path crates/nohrs-plugin-host/tests/guest_hang_fs/Cargo.toml `
  --target-dir target/verify/p4-watchdog-guest-fs
copy target/verify/p4-watchdog-guest-fs/wasm32-wasip2/release/hang_fs.wasm `
  crates/nohrs-plugin-host/tests/fixtures/hang_fs.wasm
```

### Rebuilding the socket-permission fixture

`tests/guest_socket/` is another standalone workspace crate using the real WIT
in `../../wit` (including the `wasi:sockets` imports gated by
`[permissions] sockets`). Built the same way:

```powershell
cargo build --release --target wasm32-wasip2 `
  --manifest-path crates/nohrs-plugin-host/tests/guest_socket/Cargo.toml `
  --target-dir target/verify/p4-socket-guest
copy target/verify/p4-socket-guest/wasm32-wasip2/release/socket_guest.wasm `
  crates/nohrs-plugin-host/tests/fixtures/socket_guest.wasm
```
