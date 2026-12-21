# TextPeek

A minimal LumaFiles WASM viewer plugin: opens `.txt`, `.log` and `.md` files and
returns a monospaced text document with line numbers (first 500 lines, first
4 MiB of the file).

Build with `cargo build --target wasm32-wasip2 --release` in this directory (or
`noh plugin build .`); the component is `dist/textpeek.wasm` when built by `noh`.
