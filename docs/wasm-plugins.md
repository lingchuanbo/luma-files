# WASM 原生插件（P4）使用与验收说明

> 对应设计文档 §10；接口以 [LumaPlugin-SDK开发指南.md](./LumaPlugin-SDK开发指南.md) §1–§3 为准。
> 最后更新：2026-12-22（P4-a … P4-l；设置页 `.lfp` 安装见 §3）。本文是 P4 交付面的总览：哪些能力已可用、怎么跑、怎么验、还差什么。

## 1. 一句话状态

| world | WIT | `nohrs-plugin-host` 宿主 | CLI | Rust 模板 | 示例 | 主界面 | 状态 |
|---|---|---|---|---|---|---|---|
| **content**（列） | 完整（`content` + blob/kv/host 安全默认；`set`/writable-blob 未实现） | `ContentPlugin`：detect、fields、get（10 种 kind / 5 种结果 / Slow→allow_slow）、fulltext、dir_changed、shutdown；blob 只读 ≤4MiB；guest trap 后不可重入 | `new/build/test/dev`（dev 构建并登记 `plugins.toml`） | ✅ `--kind content` | `plugins/linecount`（Lines:int64） | ✅ `[[wasm]]` + `plugin_columns` 列（WDX→WASM→WFX 顺序）；设置页 WASM 卡片：添加/启停/字段 chips/移除；release 真机验证 | **端到端可用**（首次落地，P4-a/b/c/g） |
| **viewer**（F3） | 完整（`viewer`：text/image/table/paged、session content/rows-at/render-page/search/set-options、thumbnail） | `WasmViewer`：detect、open_file→`WasmDocument`、content/rows_at/render_page/search/set_options/thumbnail/close_session/shutdown | `new/build/test-view/dev` + `pack/install` | ✅ `--kind viewer` | `plugins/textpeek`（等宽行号文本，≤500 行/4MiB） | ✅ F3：本地文件先试 WASM viewer；文本/表格/**图像**/**分页**文档在 `LumaFiles_WasmViewer_WinClass` 窗口显示；Esc 关闭、N/P（Space/Backspace/左右）换文件、F2 重载、标题栏跟随；paged 用 PageDown/Down、PageUp/Up 翻页（不循环），头部 `… · page p/N`；release 真机验证 | **文本/表格/图像/分页端到端可用**（paged 在 F3 worker 内预先 `render_page`，≤32 页/16Mpx/页/128MiB，超出页丢弃并 warn）；WASM `thumbnail` 已接入慢缩略图（WLX 之后、类型图标之前，PixPeek 实测）；`use_in` 已分派 F3/thumbnail（quick_view 无面板）；内建预览、paged 的 `search`/缩放未接（P4-e/f/g/h/m/o/p/r/u） |
| **fs**（虚拟文件系统） | **完整结构 + I/O 切片**：`fs-provider` 的 root-name/capabilities/listing.next/list/get-file/put-file/transfer-within/delete/make-dir/remove-dir/set-attrs/set-times/execute/disconnect/preview/icon；`use wasi:io/streams@0.2.0`（`wit/deps/io.wit`）；未链接 sockets/http/网络权限；flags 类型为 `fs-capabilities`、`%from`/`%move` 转义 | `WasmFsPlugin`：open/root_name/capabilities/list/get_file/put_file/transfer_within/delete/make_dir/remove_dir/set_attrs/set_times/execute/disconnect/preview/icon/shutdown；WASI `MemoryOutputPipe`/`MemoryInputPipe` 桥接 streams；转调整体缓冲 ≤64 MiB；progress.report 恒 true（无取消） | `new --kind fs`、`build`、`test-fs`（`--put/--input/--overwrite/--get/--out/--offset`）、`pack/install`（`dev` 仍只登记 content/viewer） | ✅ `--kind fs` | `plugins/samplefs`（内存虚拟树；完整 get/put/transfer/delete/mkdir/rmdir/attrs/times；上传与变更只在实例生命周期内；preview 2×2、icon 1×1） | ✅ **读写**：`\\\<root>` 侧栏/列表、分页 listing、双击 open（Done/Navigate）、icon/preview、网格缩略图；**列表预览**（`get_file`→缓存）、**F3** 下载本地副本、`upload_back`（`put_file` 覆盖写）、**新建文件夹**（`make_dir`）、**重命名**（文件 `transfer_within move`；目录递归）、**删除**（文件/目录树自底向上；先整体预校验）、**复制/移动/剪切**（同根 `transfer_within`；目录递归模拟；本地↔WASM、WASM↔WASM 经下载+上传；剪切成功后删源，WASM→本地 cut 删源；拒绝把目录移入自身子孙）；`set_attrs`/`set_times` 未接 UI | **宿主 + CLI + 模板 + 示例可传输/变更；主界面 WASM fs 读写/传输端到端可用**（debug 全流程验证；release 见证据）（P4-i/j/n/s/t） |

打包：`noh plugin pack` / `noh plugin install` 对 content / viewer / fs 均可用（`.lfp` zip，安全解包，登记 `[[wasm]]`）。

## 2. 快速上手

所有命令在仓库根执行（先 `cargo build -p nohrs-cli`；`noh` 即 `target/debug/noh.exe`，或用 `cargo run -p nohrs-cli -- …`）。

### 2.1 内容插件（列）

```text
noh plugin new mycols --kind content --dir plugins
# 编辑 plugins/mycols/src/lib.rs 的 fields()/get()
noh plugin build plugins/mycols
noh plugin test --dir plugins/mycols --file plugins/linecount/samples/hello.txt
noh plugin dev plugins/mycols            # 构建 + 写入当前 profile 的 plugins.toml [[wasm]]
```

- 在 `[ui] plugin_columns` 加 `"<id>:<字段名>"`（或设置 → 插件 → 原生 WASM 插件 → 点字段 chip），重启/保存后列出现。
- 实测 `linecount`：`Lines` 列 `hello.txt=5`、`big.txt=3`（>1 MiB 走 Slow→`allow_slow=true` 重试）。

### 2.2 查看器插件（F3）

```text
noh plugin new myviewer --kind viewer --dir plugins
noh plugin build plugins/myviewer
noh plugin test-view --dir plugins/myviewer --file plugins/myviewer/samples/hello.txt
noh plugin dev plugins/myviewer          # 登记到 plugins.toml 后重启 LumaFiles
```

- 选中本地文件按 **F3**：按 `plugins.toml` 中已启用的 `[[wasm]]` 顺序找第一个 `kinds` 含 `viewer`、detect 匹配的插件；文档类型 `text` / `table` / **`image`** / **`paged`** 在新窗口显示（标题 `Lister - [<file>]`；头部非分页 `WASM viewer · <id> · <i>/<n>`，分页 `WASM viewer · <id> · <i>/<n> · page <p>/<pages>`；图像/页面以 RGBA→预乘 BGRA 交给 GPUI `img`，按自然尺寸居中、不超过窗口）。**paged（P4-u）**：F3 worker 在会话仍打开时对每页调 `render_page(i, page_width, page_height)`（≤32 页、单页 ≤16M 像素、总页字节 ≤128 MiB；`page_count==0`/渲染错误/像素非法 → warn 并跳过该插件回落）；之后关闭会话、窗口持有已渲染页面；`PageDown`/`Down` 下一页、`PageUp`/`Up` 上一页（首页/末页夹住不循环，仅 Paged 消费，loading 中忽略）；N/P/F2 重新加载并把页归零；页面按自然尺寸居中（不放大，320×200 示例在 1000×720 窗口中居中）。
- 窗口键：`Esc` 关闭；`N`/`Space`/`Right` 下一个；`P`/`Backspace`/`Left` 上一个（循环）；`F2` 重载当前文件；N/P/F2 会同步更新标题栏为 `Lister - [<当前文件>]`。
- `[viewer] detect` 覆盖 guest 的 `detect-string`；`use_in` 按 `viewer`（F3）/`thumbnail` 分派（空 = 仅 F3；`quick_view` 已解析但应用暂无 quick-view 面板）；`pixpeek` 示例同时用于 F3 与缩略图。
- 实测 `textpeek`：F3 打开 `hello.txt` 显示 `1 one … 5 five`；`N` 切到 `big.txt`（`1/2`）显示 `line one / xxx… / line three`；`P` 回到 hello；`Esc` 关闭窗口。证据见 `target/verify/p4g-*`、`p4h-*`（被 git 忽略）。
- 实测 `pixpeek`：`noh plugin test-view --dir plugins/pixpeek --file plugins/pixpeek/samples/pattern.pix` 输出 `document image 96x96 (36864 rgba bytes)`；F3 打开 `pattern.pix` 在窗口中居中显示 96×96 渐变+棋盘图，F2 重载正常（`p4o-debug-wasm-image.png`、release 见 §5 真机证据）；网格视图中 `pattern.pix` 的缩略图由插件 `thumbnail` 生成（`p4p-release-grid-thumb.png`，release 真实 profile；WLX viewer 优先于 WASM viewer）。

### 2.3 文件系统插件（fs 切片）

```text
noh plugin new myfs --kind fs --dir plugins
noh plugin build plugins/myfs
noh plugin test-fs --dir plugins/myfs --path '\'
noh plugin test-fs --dir plugins/myfs --path '\docs'
```

- `test-fs` 打印 `root`、`caps`（flags 中为真的能力）、`entries`（`D/R/H/S/A/L/X` 属性和 modified 秒），并对首个文件执行 `execute(Open)`、若 `preview`/`icon` 返回图像则打印尺寸与字节数。
- 样例 `plugins/samplefs` 输出：`root Sample FS`、`caps execute, preview, icons`、3 项、`open \readme.txt -> Done`、`preview \readme.txt -> 2x2 (16 rgba bytes)`、`icon \docs -> 1x1 (4 rgba bytes)`。
- **主界面（只读切片，P4-n）**：`[[wasm]]` 中 `kinds` 含 `fs` 的启用插件会以 `\\\<root_name>` 出现在侧栏“插件”和 `\\\` 列表（排在 `[[fs]]` WFX 之后）：root `\` 列 `docs`/`logo.bin`/`readme.txt`，双击 `docs` 经 `execute(Open)`→`Navigate` 进入 `\\\Sample FS\docs` 列 `guide.txt`/`notes.md`；列表行显示 guest `icon`，网格视图/缩略图用 guest `preview`（RGBA 预乘+转 BGRA 给 GPUI）；标题栏/面包屑/返回键沿用现有路径逻辑。
- **只读（主界面）**：新建文件夹、重命名、删除、复制/移动、粘贴、下载、F3、列表预览（走 `materialize`）都会返回 `WASM filesystem plugins are read-only in this build`（footer 错误可能被紧随的列表刷新清掉，属既有 `file_ops`/`navigation` 行为）；`execute(Properties)` 未接；尚无 WASM fs 的内容列。release 真机已验证（`p4n-release-{before,wasm-root,wasm-docs}.png`）。
- **宿主/CLI 已支持传输与变更（P4-s）**：`WasmFsPlugin::{get_file,put_file,transfer_within,delete,make_dir,remove_dir,set_attrs,set_times}`；SampleFS 声明全部 13 项能力并在实例内存中实现；`noh plugin test-fs --put <PATH> --input <FILE> [--overwrite] --get <PATH> [--out <FILE>] [--offset N]` 可实测下载/上传/续传/覆盖；`noh plugin new --kind fs` 模板含完整实现与 `wit/deps/io.wit`。一次 `test-fs` 是一个新 guest 实例，`--put` 在列表之前、`--get` 在列表之后；主界面接入（wfx 调用这些 API、可写/传输/下载/F3）是下一步。
- **主界面读写（P4-t）**：`wfx.rs` 去掉 `WASM_READ_ONLY`/`ensure_tc_root`，改为调用 P4-s 宿主 API：`materialize` = `get_file(path,0)` → 与 WFX 相同的缓存布局（`open_cache_dir()/root.id/cache_key/download_name`，失败清理旧副本），列表预览面板与 F3 因而可用；`upload_back` = 读本地文件 → `put_file(path, bytes, overwrite=true, 0)`（预检 ≤64 MiB）；`create_folder` = `make_dir`；`rename`：文件 `transfer_within(old,new,move=true,false)`，目录 = 递归 `make_dir` + 逐文件 `transfer_within(move)` + `remove_dir`；`delete_paths`：文件 `delete`，目录递归自底向上 `delete`+`remove_dir`，**先整体解析校验再删**（坏路径整批拒绝）；`transfer`/`copy_or_move_within`/`upload_to`/`download_from`：同根文件 `transfer_within`（保留旧命名/覆盖/剪切源不变语义），同根目录递归复制/移动；本地↔WASM、WASM↔WASM 跨根用既有临时下载+上传流程（`get_file`/`put_file`）；move 成功后删源（本地→WASM cut 删本地源；WASM→本地 cut 删 WASM 源）；拒绝把 WASM 目录复制/移动到自身子孙。`plugin_for` 仍拒绝 WASM 根（不交给 TC bridge）；`content_value` 仍返回 None（WASM fs 无内容列）；`kill_transfer_bridges` 跳过；换 DOM 根/设置保存后 `invalidate_roots()` 开新实例（SampleFS 内存状态复位，插件设计如此）。**测试**：`cargo test -p nohrs-pages --lib -- explorer::wfx` → **19 passed**（5 原 TC + 14 WASM：materialize/OpenLocally/upload_back、新建/重命名文件+目录、删除文件/目录/树/混合/预校验、同根复制/移动/覆盖/取消/自身子孙、本地↔WASM 复制/剪切文件+目录、WASM↔WASM、本地路径隔离）；`#[cfg(test)] TEST_PLUGINS_FILE` 覆写同时重定向 `open_cache_dir` 到 scratch profile；`cargo clippy -p nohrs-pages --lib -- -D warnings` 干净；debug 真机（重建 `target\debug\LumaFiles.exe`，profile 已含 samplefs/pixpeek/linecount）逐项验证并截图：预览 readme 文本（`p4t-05-readme-preview.png`）、新建文件夹/重命名（`p4t-06/08`）、粘贴本地 `hello.txt`（`p4t-11`）、剪切 1.0MB `big.txt` 到 WASM 且本地源消失（`p4t-13`）、WASM→本地复制/剪切（`p4t-14/15/17`）、删除文件与含内容文件夹（`p4t-18…23`）、复制 `docs` 目录为 `docs (2)` 且内容完整（`p4t-20/21`）、F3 readme 下载成功但环境内 WLX viewer 失败回落到内建预览（`p4t-25-f3-readme.png`；未观察到 WLX/WASM 窗口）、WFX 根回归（`p4t-24`）。**限制**：SampleFS 是每宿主实例内存态，invalidate/重启后复位；取消在文件/项之间生效，单次 `get_file`/`put_file` 中途无法取消（宿主 progress 恒 true）；`upload_back` 仅单测（samplefs 的 Open 返回 Done 不产生 OpenLocally，预览面板对插件文件不可保存）；隐藏源标签剪切后不自动刷新（既有行为）；`set_attrs`/`set_times` 未接 UI；无新 i18n 键。

### 2.4 打包与安装

```text
noh plugin pack plugins/linecount --out dist-lfp
# → dist-lfp/linecount-0.1.0.lfp（plugin.toml、component.wasm、可选 README/LICENSE/icon/i18n）
noh plugin install dist-lfp/linecount-0.1.0.lfp
# 解包到 <config>/plugins/wasm/<id>/（plugin.toml + dist/<id>.wasm），登记 [[wasm]]（绝对路径、enabled=true）
```

- 安全：拒绝绝对路径、`..`、盘符、反斜杠或空段条目；先解到临时目录再替换，失败不破坏旧版本；要求 `plugin.toml` + `component.wasm`。
- 安装后重启 LumaFiles 生效（无热重载）；content/viewer 可在应用内使用，fs 用 `noh plugin test-fs --dir <install>/<id>` 验证。
- 设置页“原生 WASM 插件”卡片也提供 `.lfp` 安装（见 §3）。

## 3. 注册与配置

- `plugins.toml` 新增：

  ```toml
  [[wasm]]
  id = "linecount"                       # [a-z0-9_]{1,32}，四类插件间唯一
  path = 'D:\BoBO\prime-files\plugins\linecount'   # 目录、plugin.toml 或 .wasm；相对路径按 plugins.toml 所在目录解析
  enabled = true
  ```

- 组件解析：目录/`plugin.toml` → `dist/<id>.wasm`，否则 `target/wasm32-wasip2/release/<id>.wasm`；`.wasm` 文件取同目录或上级的 `plugin.toml`。
- 宿主数据：`<config>/plugins/wasm/<id>/{data,cache}` 预挂载为 WASI `/data`、`/cache`；`host::kv-*` 落在 `<data_dir>/kv/<hex>`；`secret-*` 返回安全默认（无凭据库）、`ask` → none、`notify` → tracing info。
- 设置 → 插件 → **原生 WASM 插件**：列出 `[[wasm]]` 条目（路径 + 字段状态/摘要）；content 条目显示字段 chips（写 `[ui] plugin_columns`）；启用/停用、查看字段、移除；`Adicionar plugin WASM…` 文件选择器选 `.wasm` 或 `plugin.toml`（校验后登记）；`Instalar pacote (.lfp)…` 选择 `noh plugin pack` 生成的 `.lfp`，后台安全解包到 `<config>/plugins/wasm/<id>/` 并登记（详见设计文档 §10 P4-l）。
- 修改/保存后 `wasm_content::invalidate()` 清空内容宿主缓存；`[[wasm]]` 在每次 F3/列抓取时重新读取。

## 4. 代码地图

| 位置 | 内容 |
|---|---|
| `crates/nohrs-plugin-host/wit/lumafiles-plugin.wit` + `wit/deps/io.wit` | 权威 WIT：`lumafiles:plugin@0.2.0`；接口 types/host/lifecycle/content/viewer/fs-provider；worlds content-plugin / viewer-plugin / fs-plugin；`deps/io.wit` 是 wasmtime-wasi 52.0.0 的 wasi:io WIT（版本改 0.2.0），供 `wasi:io/streams@0.2.0` 解析；示例各自带相同副本 |
| `crates/nohrs-plugin-host/src/{bindings,bindings_viewer,bindings_fs}.rs` | 三个 world 的 wasmtime bindgen（`with` 映射 blob/writable-blob/progress） |
| `.../src/host.rs` | `HostState` + `impl_host_imports!` 宏（按 bindings 展开 host/types 导入）；kv/secret/ask/log/notify/language/dark-mode |
| `.../src/{content,viewer,fs}.rs` | `ContentPlugin` / `WasmViewer` / `WasmFsPlugin` 运行时与类型转换 |
| `.../src/{manifest,blob,types,error}.rs` | `PluginManifest`（含 `[content]/[viewer]/[fs]` 覆盖）、只读/可写 blob、字段值类型、`HostError` |
| `.../tests/{content_plugin,viewer_plugin,fs_plugin}.rs` + `tests/fixtures/*.wasm` + `tests/guest` | 真实组件集成测试；fixture 二进制入库（无 wasm target 也能跑测试）；`tests/README.md` 记录重建方法 |
| `plugins/{linecount,textpeek,pixpeek,pagepeek,samplefs}` | 示例：content 列 / 文本 viewer / 图像 viewer（`.pix`：u16 LE 宽高 + RGBA） / **分页 viewer（`.pages`：3 页 320×200，render_page 生成三套配色图，`samples/demo.pages` 829B）** / fs（内存读写）；各自独立 `[workspace]`，`dist/`、`target/` 忽略 |
| `crates/nohrs-cli/templates/{,viewer/,fs/}` | `noh plugin new` 的 Rust 模板（content/viewer/fs），WIT 经 `include_str!` 来自 host crate |
| `crates/nohrs-cli/src/plugin{,/scaffold,/component}.rs` | `noh plugin new/build/test/test-view/test-fs/dev/pack/install` |
| `crates/nohrs-pages/src/explorer/{wasm_content,wasm_viewer,plugin_column}.rs` | 内容列缓存/取值；F3 WASM 选择 + 文档窗口；列解析 WDX→WASM→WFX |
| `crates/nohrs-pages/src/settings/plugins.rs` | 原生 WASM 插件设置卡片 |
| `crates/nohrs-core/src/window_class.rs` | `WASM_VIEWER = "LumaFiles_WasmViewer_WinClass"` |

## 5. 验证命令与基线

```powershell
# 需要 MSVC 环境（vcvars64）与可写的 TEMP/TMP（如仓库 target\tmp）
$env:CARGO_PROFILE_DEV_DEBUG = "none"
cargo test -p nohrs-plugin-host                 # 15 unit + 12 content + 4 fs + 1 viewer + 1 viewer_paged（fixture pagepeek.wasm）+ 1 doctest
cargo test -p nohrs-cli --lib -- plugin         # 32 passed
cargo test -p nohrs-cli --test plugin_wasm      # 9 passed（new/build/test/test-view/test-fs 含 WASI 传输/dev/pack/install）
cargo test -p nohrs-pages --lib -- explorer::wfx        # 19 passed（5 TC + 14 WASM 读写）
cargo test -p nohrs-pages --lib -- explorer::wasm_viewer::tests   # 7 passed（含分页头部/翻页/像素校验）
cargo clippy -p nohrs-plugin-host --all-targets -- -D warnings
cargo clippy -p nohrs-cli --lib -- -D warnings
cargo test -p nohrs-pages --lib -- settings::plugins explorer::wasm_content
cargo clippy -p nohrs-pages --lib -- -D warnings
cargo test -p nohrs-core --lib -- i18n         # 9 passed（1220 keys × 9 语言）
```

真机证据（`target/verify/` 被 git 忽略，本机保留）：`p4b-release-columns.png`（真实 release `Lines` 列）、`p4b-debug-settings-wasm.png`、`p4g-release-wasm-viewer.png`、`p4h-release-wasm-viewer.png`、`p4n-release-*`（WASM fs 根/导航）、`p4o-debug-wasm-image.png` / `p4o-release-wasm-image.png`（WASM 图像 viewer，debug/release）、`p4p-release-grid-thumb.png`（WASM viewer 缩略图）、`p4s-release-samplefs.png`（P4-s release 的 SampleFS 网格）、`p4s-testfs-transfer.out`（CLI 上传/下载）、`p4t-*`（P4-t WASM fs 主界面读写/传输 debug 全套；release 的 `p4t-release-samplefs/newfolder/created-folder/readme-preview.png`）、`p4u-*`（P4-u 分页 viewer release 真机：page1/2/3、page3-clamped、after-f2、next-text）、`p4-*-cli.out`、`p4i-testfs-root.out`、`p4-new-fs-*.out`；设计文档 §10 的 P4-a … P4-l 段逐条记录了每次变更、实测与限制。

依赖注意：`wasmtime` 52 必须 `default-features = false`（不要 `cache`），否则拉 zstd 0.14→zstd-sys 2.2 破坏 tantivy 的 `zstd/experimental`；`Cargo.lock` 已把 zstd-sys 钉回 2.0.16+zstd.1.5.7。`wasmtime-wasi` 用 `p2` 且 `allow_blocking_current_thread(true)`；每次 `open` 新建 Engine/编译组件（无共享 Engine 缓存）。

## 6. 已知缺口（最小闭环之外）

> P4 的**端到端最小闭环已交付并验收**（见 §8）。以下均为增量能力/硬化项，不属于本轮目标的阻塞项。

1. **fs 增量**：sockets/http 与网络权限（`wasi:sockets/tcp`、`wasi:http/outgoing-handler`、`[permissions]`）；单次 `get-file`/`put-file` 中途取消与进度 UI（宿主 `Progress::report` 恒返回 `true`，整体内存缓冲 ≤64 MiB）；`set_attrs`/`set_times` 的 UI 入口；`execute(Properties)`；WASM fs 内容列（`content_value` 恒 `None`）；隐藏源标签剪切后的自动刷新；单次传输无流式分块。
2. **viewer 增量**：`quick_view` 面板分派（`use_in` 已解析，当前仅 F3 与缩略图）；内建预览面板接 WASM viewer；F3 查找（`search`）、`1`/`4` 切换、窗口位置记忆；paged 的 `search`/缩放/超过 32 页/中途取消；每帧重复转换当前页 RGBA（大页性能）；table 仍无真实 guest 用例（仅宿主 API/bindgen 测试覆盖）。
3. **content 增量**：`set`/writable-blob（`edit_fields`）、真实凭据存储/提问 UI/通知；`fulltext` 搜索接入；`detect` 过滤（列当前对所有文件取值）；字段单位/choices 的 UI 展示；`content` 内容列在 WASM fs 上不可用。
4. **生命周期/安全**：无 fuel/epoch 看门狗（guest 死循环会阻塞调用线程）；guest trap 后需丢弃重开（调用方已按此处理）；未做签名/SHA-256 校验、网络与文件系统权限的运行时授权；`.lfp` 仅格式校验与安全解包；设置页 `.lfp` 安装仅单测/编译验证（未做真机安装截图）。
5. **开发体验**：无文件监听（`noh plugin dev` 后 content 列/F3 在下次使用拾取重建；WASM fs 根需设置保存或重启）；`pack` 未做确定性构建/版本校验；模板只有 Rust；设置页对 viewer/fs 只显示 `已加载 0 个字段`（没有专门的 detect/root 详情）。
6. **布局遗留**：窄窗口下基础列占满宽度，插件列被挤出视口（既有列宽布局行为，非 WASM 特有）。

## 7. 后续可选顺序（非最小闭环）

1. fs 增量：sockets/http 权限与网络插件；中途取消/进度条；`set_attrs`/`set_times`/`execute(Properties)` UI；隐藏源标签刷新。
2. viewer 增量：`quick_view`/内建预览面板接 WASM、F3 `search`、paged 缩放与搜索、table 真实 guest 用例；fs/viewer 设置条目详情。
3. content 增量：`set`/edit_fields、fulltext、detect 过滤；watchdog/权限/签名；`.lfp` 真机安装回归。
4. 发布工程：确定性打包、Windows 签名、清理 `target/verify` 临时产物（已在 `.gitignore` 之外本地保留作证据，不入库）。

## 8. P4 端到端最小闭环验收对照（2026-12-22）

**结论：目标达成。** 三个 WIT world 均有真实组件、宿主、CLI、模板/示例，并接入主界面或 CLI；真机（debug + release）验证、文档、提交推送齐全。以下是逐项证据（提交均已在 `origin/feature/plugin-bridge-p0`，本轮最终提交见 §8 末尾）。

| 目标要求 | 交付 | 验证证据 |
|---|---|---|
| `nohrs-plugin-host` + WIT worlds | `lumafiles:plugin@0.2.0`：`content-plugin` / `viewer-plugin` / `fs-plugin`；权威 WIT + `wit/deps/io.wit`；`ContentPlugin` / `WasmViewer` / `WasmFsPlugin`；`host`（log/kv/secret/ask/notify/progress/language/dark-mode）、`blob`/`writable-blob`；manifest 校验与 `use_in`/detect 覆盖 | `cargo test -p nohrs-plugin-host`：unit 15 + content 12 + fs 4 + viewer 1 + viewer_paged 1 + doctest 1；`cargo clippy -p nohrs-plugin-host --all-targets -- -D warnings` 干净 |
| `noh plugin new/build/dev`（+ test、test-view、test-fs、pack、install） | `new --kind content/viewer/fs`（Rust 模板，拒绝覆盖）；`build` → `dist/<id>.wasm`；`dev` 登记 `[[wasm]]`（content 列/F3 重建免重启）；`test`/`test-view`/`test-fs`（含 `--put/--get/--offset/--overwrite/--out`）；`pack`/`install` `.lfp` | `cargo test -p nohrs-cli --lib -- plugin` 32 passed；`--test plugin_wasm` 9 passed；`noh plugin test-view --dir plugins/pagepeek --file …/demo.pages` → `document paged 3 pages, 320x200`；`noh plugin test-fs … --put/--get` 上传/下载 11B 逐字节一致（`p4s-testfs-transfer.out`）；`noh plugin new demo --kind fs` → wasm 构建成功 |
| Rust 模板与示例插件 | 模板 `crates/nohrs-cli/templates/{,viewer/,fs/}`（fs 模板为完整 SampleFS）；示例 `plugins/linecount`（content 列）、`textpeek`（文本）、`pixpeek`（图像 `.pix`）、`pagepeek`（分页 `.pages`）、`samplefs`（内存读写 fs），各自独立 workspace + `wit/`（含 `deps/io.wit`） | 各示例 `cargo build --release --target wasm32-wasip2` 成功；fixture：`linecount.wasm`、`textpeek.wasm`、`samplefs.wasm` 146,159B、`pagepeek.wasm` 104,020B（`pixpeek` 用 `test-view`+真实 app F3/缩略图验证）；模板生成的工程构建/测试通过（见上） |
| 注册/加载与设置 | `plugins.toml` `[[wasm]]`（id/path/enabled）；设置页“原生 WASM 插件”卡片：添加/启停/字段 chips/移除/`.lfp` 安装；`plugins.toml` 变更失效重载；content 宿主按 wasm 指纹重开 | `settings::plugins` 单测 13 passed（`.lfp` 安装仅单测/编译，未做真机安装截图）；debug 设置页 `p4b-debug-settings-wasm.png`；真实 `plugins.toml` 现含 linecount/textpeek/pixpeek/pagepeek/samplefs |
| 主界面 · content | `[[wasm]]` 列（WDX→WASM→WFX 解析顺序）、列选择/值/Slow 重试；`Lines` 列 | release 真机 `p4b-release-columns.png`；`p4n-*`；`p4t-release-readme` 之前真机（同一列逻辑）；debug 设置页字段 chips |
| 主界面 · viewer | F3 优先 WASM viewer（`LumaFiles_WasmViewer_WinClass`）：text/table/image/paged；Esc、N/Space/Right、P/Backspace/Left、F2、标题栏跟随；头部 `WASM viewer · <id> · <i>/<n>[ · page p/N]`；缩略图（慢缩略图管线，WLX 之后、图标之前）；`use_in` F3/thumbnail 分派 | debug：`p4g-*`、`p4h-*`、`p4o-debug-wasm-image.png`、`p4p-debug-grid-thumb.png`；release：`p4g-release-wasm-viewer.png`、`p4h-release-wasm-viewer.png`、`p4o-release-wasm-image.png`、`p4p-release-grid-thumb.png`、`p4u-release-{page1,page2,page3,page3-clamped,after-f2,next-text}.png`（三页/夹页/F2 重置/N 到 textpeek） |
| 主界面 · fs | `\\<root>` 侧栏/列表/分页 listing/导航/图标/预览/缩略图；**读写**：预览/F3 下载、upload_back、新建/重命名/删除/复制/移动/剪切（同根 transfer_within、目录递归、跨根 get+put）、`materialize`；WFX TC 根不变 | debug：`p4n-*`、`p4t-01…28`（预览、新建、重命名、粘贴、剪切 1MB、WASM↔本地、删除文件/目录、复制目录、F3、WFX 回归）；release：`p4n-release-*`、`p4s-release-samplefs.png`、`p4t-release-{samplefs,newfolder,created-folder,readme-preview}.png`（Sample FS 浏览/新建文件夹） |
| 真机验证与 release | 真实 release 部署 `D:\SoftDir\Luma`（备份 `.bak-p4a…p4t`；最新 sha256 `c1e61d0eb794…`；真实 `plugins.toml` 含全部五个 WASM 插件）；真实 app pid **30496** 运行 | 上述 release 截图均为真实 app；`Esc`/关闭后主窗口正常；debug 实例均已停止 |
| 文档 | [设计文档 §10](LumaPlugin-设计与边界约定.md) P4-a…P4-v；[SDK 开发指南](LumaPlugin-SDK开发指南.md) §3.4/§8；[cli.md](cli.md) §8.3–8.10；[wasm-plugins.md](wasm-plugins.md)；各示例 README | 文档与实现/WIT/测试输出逐项对照已更新；`docs/plugin-api.md` 等旧文档保留指向新设计的说明 |
| 提交推送 | `feature/plugin-bridge-p0`：`23bcd13`(P3.5) → `a828a26`…`fffb8af`(P4-t/P4-u) → 本轮 P4-v 验收提交（`git log -1`）；本地 HEAD == origin | 本地 `HEAD` == `origin/feature/plugin-bridge-p0`；tracked 工作树干净；未跟踪垃圾/`target` 不入库 |

**验收结论**：最小闭环 = **3 worlds ×（宿主 + CLI + 模板/示例）+ 注册/设置 + 主界面（content 列 / viewer F3 文本·图像·分页 / fs 浏览·读写·传输）+ 真机（debug/release）+ 文档/提交**，全部可复现。未做的增量见 §6，不作为本轮目标完成条件。

