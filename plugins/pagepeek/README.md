# PagePeek

A minimal LumaFiles WASM viewer plugin that returns a **paged document** (the
`viewer-plugin` world): `open` reports three 320×200 pages and `session::render-page`
draws each page as a straight-RGBA image on demand.

It claims `.pages` files. The format is a demo placeholder — a non-empty file
is enough; the three pages are generated, not decoded:

| Page | Theme | Pattern | Page marker |
|---|---|---|---|
| 1 | midnight blue + cyan | diagonal stripes | 1 accent block, first pip |
| 2 | forest green + yellow | checkerboard | 2 accent blocks, second pip |
| 3 | plum + pink | counter-diagonal stripes | 3 accent blocks, third pip |

`render-page` fills the requested size (falling back to 320×200 for a zero or
oversized request) and returns `plugin-error::not-supported` for an index past
page 3. `thumbnail` returns nothing.

Build with `cargo build --target wasm32-wasip2 --release` in this directory (or
`noh plugin build`); the component is `dist/pagepeek.wasm` when built by `noh`.
Try it with
`noh plugin test-view --dir plugins/pagepeek --file plugins/pagepeek/samples/demo.pages`.

In LumaFiles, enable the plugin and press F3 on a `.pages` file. The WASM viewer
window shows one page at a time scaled to fit; `PageDown` / `Down` and
`PageUp` / `Up` turn pages (stopping at the first and last page), while `N`/`P`
change file, `F2` reloads and `Esc` closes. The header reads
`WASM viewer · pagepeek · <i>/<n> · page <p>/3`.
