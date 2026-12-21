# SampleFS

A tiny read-only WASM filesystem plugin for LumaFiles (the `fs-plugin` world,
P4 slice). Root `\` holds `docs\guide.txt`, `docs\notes.md`, `readme.txt` and
`logo.bin`; listing is served in batches of at most two entries through the
`listing` resource. `execute` handles open on `readme.txt` (`done`) and opens
the `docs` folder (`navigate`), `properties` returns `done`, and other verbs
return `not-supported`. `preview` returns a 2×2 image for `readme.txt`;
`icon` returns a 1×1 image. Only the capabilities `execute`, `preview` and
`icons` are declared; file transfer and mutation are not part of this host
slice yet.

```bash
cargo build --target wasm32-wasip2 --release
noh plugin test-fs --dir . --path '\'
```
