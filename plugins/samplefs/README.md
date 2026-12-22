# SampleFS

A tiny in-memory WASM filesystem plugin for LumaFiles (the `fs-plugin` world of
`lumafiles:plugin@0.2.0`). Root `\` holds `docs\guide.txt` (128 B),
`docs\notes.md` (64 B), `readme.txt` (42 B) and `logo.bin` (4 B); listing is
served in batches through the `listing` resource. `execute` handles open on
`readme.txt` (`done`) and opens the `docs` folder (`navigate`), `properties`
returns `done`, and other verbs return `not-supported`. `preview` returns a 2×2
image for `readme.txt`; `icon` returns a 1×1 image.

The plugin also demonstrates the WASI-stream transfer and mutation slice:
`get-file` writes a file's bytes (from `offset` for resume) into the host's
`output-stream` sink and `put-file` reads the host's `input-stream` source into
an in-memory file (honouring `overwrite`, `offset` and `size`), reporting
progress through `progress.report`. Both stream handles are declared in the
shared WIT as `use wasi:io/streams@0.2.0.{input-stream, output-stream}`. Files
uploaded, directories made, and attribute/time changes live only for the
lifetime of the component instance; `transfer-within`, `delete`, `make-dir`,
`remove-dir`, `set-attrs` and `set-times` are implemented too. All thirteen
capabilities are declared.

```bash
cargo build --target wasm32-wasip2 --release
noh plugin test-fs --dir . --path '\'
noh plugin test-fs --dir . --get '\readme.txt' --out readme.txt
noh plugin test-fs --dir . --put '\new.txt' --input samples/readme.txt --get '\new.txt' --path '\'
```

`--put` runs before the listing (so the new entry appears in it) and `--get`
runs after; one `noh` invocation is one fresh guest instance, so combine
`--put`/`--get` in a single run to see uploaded bytes come back.
