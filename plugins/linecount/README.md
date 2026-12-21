# linecount

A content plugin for LumaFiles, written in Rust as a WASM component
(`lumafiles:plugin@0.2.0`).

It adds one column, **`Lines`**, to the details view: the number of `\n` bytes
in files whose extension is `TXT`, `MD`, `CSV` or `LOG`. It is the example
written by `noh plugin new linecount` from the built-in Rust content template;
use it as the starting point for your own fields.

## Layout

| Path | What it is |
|------|------------|
| `plugin.toml` | Manifest: id, name, version, API version, kinds, authors, optional detect override |
| `Cargo.toml` | The plugin crate: `cdylib`, `wit-bindgen = "0.57"`, its own `[workspace]` |
| `wit/lumafiles-plugin.wit` | Verbatim copy of the LumaFiles plugin WIT; do not edit it |
| `src/lib.rs` | The plugin: `lifecycle` hooks and the `content` interface |
| `samples/hello.txt` | A sample with five lines for `noh plugin test` |
| `.gitignore` | Keeps `target/` and `dist/` out of version control |

## Build and try it

You need Rust 1.85 or newer and the WASI Preview 2 target:

```sh
rustup target add wasm32-wasip2
noh plugin build                       # target/wasm32-wasip2/release/linecount.wasm -> dist/linecount.wasm
noh plugin test --file samples/hello.txt
```

`noh plugin test` loads the component the same way LumaFiles does, prints the
detect string, and for each field its index, name, kind, units, choices, flags
and the value for the sample file. `--wasm <WASM>` tests a component from
another location; the data and cache directories are kept under
`target/verify/` so your real LumaFiles profile is never touched.

`noh plugin dev` (install into a running LumaFiles and reload on rebuild) is
not available yet; build and test from the terminal until the in-app WASM
plugin manager lands.

## Where to change things

- **The columns**: `fields()` in `src/lib.rs` defines them; `get()` computes
  them. Field `name`s are a public contract — add new fields, never rename
  existing ones.
- **Which files apply**: the `detect_string()` function, or uncomment
  `detect` under `[content]` in `plugin.toml` to override it without a
  rebuild (syntax: SDK guide §7).
- **Slow fields**: if a value takes more than about half a second, return
  `GetResult::Slow` while `allow_slow` is false; the host calls again with
  `allow_slow == true`.
- **Identity**: `id`, `name`, `version`, `description` and `authors` in
  `plugin.toml`. `id` must stay `[a-z0-9_]{1,32}` and should not change after
  you publish.
- **Permissions**: content plugins need none for reading the file they are
  asked about. Add `[permissions] edit_fields = true` only if `set()` writes.

The full interface reference is `docs/LumaPlugin-SDK开发指南.md` in the
LumaFiles repository (§1–§10), together with `docs/LumaPlugin-设计与边界约定.md`.
