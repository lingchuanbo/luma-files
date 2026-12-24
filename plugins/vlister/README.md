# vLister

The metadata of video files as LumaFiles content columns, written in Rust as a
WASM component (`lumafiles:plugin@0.2.0`).

It keeps the name of the Total Commander `vlister` WLX plugin, which plays a
video by starting `mpv` and embedding its window. A WASM plugin runs in the
host's sandbox: it cannot start a process or embed a native window, so this
component covers the part that fits the content world — the values a media
library sorts and searches by, read from the container header without opening
the file in a player. For playback, keep using the native `.wlx64` plugin: the
TC compatibility layer loads it unchanged.

| Field | Kind | From |
|---|---|---|
| `Duration` | int64, seconds or minutes | `mvhd` / `Info` / `avih` |
| `Width` | int32 | `tkhd` / `PixelWidth` / `avih` |
| `Height` | int32 | `tkhd` / `PixelHeight` / `avih` |
| `VideoCodec` | text | sample entry fourcc / `CodecID` / `strh` |
| `AudioCodec` | text | sample entry fourcc / `CodecID` / `wFormatTag` |
| `FrameRate` | float | `stts` / `DefaultDuration` / `avih` |
| `BitRate` | int64, bits per second | file size and duration |

Containers: MP4/M4V/MOV (ISO base media), MKV/WebM (EBML), AVI (RIFF).

## Layout

| Path | What it is |
|---|---|
| `plugin.toml` | Manifest: id, version, `kinds = ["content"]`, detect string |
| `src/lib.rs` | Lifecycle and the seven fields; `get` dispatches per container |
| `src/mp4.rs` | ISO base media box walk and track parsing |
| `src/matroska.rs` | EBML element walk and track parsing |
| `src/avi.rs` | RIFF chunk walk and stream parsing |
| `src/source.rs` | `blob` reads (4 MiB per call) and the parsed-header type |
| `i18n/zh.toml` | Chinese column labels |
| `samples/` | One second of synthetic testsrc in each container |

## Build and try it

```bash
noh plugin build .          # dist/vlister.wasm
noh plugin test --file samples/sample.mp4
noh plugin dev .            # register in plugins.toml for the app
noh plugin pack --no-build . # dist/vlister-0.1.0.lfp
```

## Limits

- The MP4 walk reads at most 8 MiB of `moov`; a file whose metadata is larger
  keeps the fields the first 8 MiB cover.
- Matroska/WebM parsing reads the first 8 MiB and stops at the first `Cluster`.
- AVI reads the first 2 MiB, which covers `hdrl`.
- The audio codec is the sample entry's fourcc (for `mp4a` that is reported as
  `aac`); it does not descend into `esds`.
- `Duration` and `BitRate` are empty when the header holds no duration.

`samples/` was produced with
`ffmpeg -f lavfi -i testsrc=size=32x32:rate=5:duration=1` plus a sine track, so
the files are tiny and their values are known: 1 s, 32×32, 5 fps.
