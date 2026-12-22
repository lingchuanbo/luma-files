# PixPeek

A minimal LumaFiles WASM viewer plugin that returns an **image document** (the
`viewer-plugin` world). It claims `.pix` files: a tiny demo format of
`width: u16 LE, height: u16 LE, then width*height RGBA bytes`.

Build with `cargo build --target wasm32-wasip2 --release` (or `noh plugin build`);
try it with `noh plugin test-view --dir plugins/pixpeek --file plugins/pixpeek/samples/pattern.pix`.
In LumaFiles, F3 on a `.pix` file opens it in the WASM viewer window, which
draws image documents with `img(...)`.
