# WASM 原生插件（P4）使用与验收说明

> 对应设计文档 §10；接口以 [LumaPlugin-SDK开发指南.md](./LumaPlugin-SDK开发指南.md) §1–§3 为准。
> 最后更新：2026-12-22（P4-a … P4-v；P4.5-a/b 看门狗与 `.lfp` 签名/校验见 §9）。本文是 P4 交付面的总览：哪些能力已可用、怎么跑、怎么验、还差什么。

## 1. 一句话状态

| world | WIT | `nohrs-plugin-host` 宿主 | CLI | Rust 模板 | 示例 | 主界面 | 状态 |
|---|---|---|---|---|---|---|---|
| **content**（列） | 完整（`content` + blob/kv/host 安全默认；`set`/writable-blob 未实现） | `ContentPlugin`：detect、fields、get（10 种 kind / 5 种结果 / Slow→allow_slow）、fulltext、dir_changed、shutdown；blob 只读 ≤4MiB；guest trap 后不可重入 | `new/build/test/dev`（dev 构建并登记 `plugins.toml`） | ✅ `--kind content` | `plugins/linecount`（Lines:int64） | ✅ `[[wasm]]` + `plugin_columns` 列（WDX→WASM→WFX 顺序）；设置页 WASM 卡片：添加/启停/字段 chips/移除；release 真机验证 | **端到端可用**（首次落地，P4-a/b/c/g） |
| **viewer**（F3） | 完整（`viewer`：text/image/table/paged、session content/rows-at/render-page/search/set-options、thumbnail） | `WasmViewer`：detect、open_file→`WasmDocument`、content/rows_at/render_page/search/set_options/thumbnail/close_session/shutdown | `new/build/test-view/dev` + `pack/install` | ✅ `--kind viewer` | `plugins/textpeek`（等宽行号文本，≤500 行/4MiB） | ✅ F3：本地文件先试 WASM viewer；文本/表格/**图像**/**分页**文档在 `LumaFiles_WasmViewer_WinClass` 窗口显示；Esc 关闭、N/P（Space/Backspace/左右）换文件、F2 重载、标题栏跟随；paged 用 PageDown/Down、PageUp/Up 翻页（不循环），头部 `… · page p/N`；release 真机验证 | **文本/表格/图像/分页端到端可用**（paged 在 F3 worker 内预先 `render_page`，≤32 页/16Mpx/页/128MiB，超出页丢弃并 warn）；WASM `thumbnail` 已接入慢缩略图（WLX 之后、类型图标之前，PixPeek 实测）；`use_in` 已分派 F3/thumbnail（quick_view 无面板）；内建预览、paged 的 `search`/缩放未接（P4-e/f/g/h/m/o/p/r/u） |
| **fs**（虚拟文件系统） | **完整结构 + I/O 切片**：`fs-provider` 的 root-name/capabilities/listing.next/list/get-file/put-file/transfer-within/delete/make-dir/remove-dir/set-attrs/set-times/execute/disconnect/preview/icon；`use wasi:io/streams@0.2.0`（`wit/deps/io.wit`）；未链接 sockets/http/网络权限；flags 类型为 `fs-capabilities`、`%from`/`%move` 转义 | `WasmFsPlugin`：open/root_name/capabilities/list/get_file/put_file/transfer_within/delete/make_dir/remove_dir/set_attrs/set_times/execute/disconnect/preview/icon/shutdown；WASI `MemoryOutputPipe`/`MemoryInputPipe` 桥接 streams；转调整体缓冲 ≤64 MiB；progress.report 可取消（P4.5-c：with_progress/取消/暂停 hold）；SampleFS 16 KiB 上报 | `new --kind fs`、`build`、`test-fs`（`--put/--input/--overwrite/--get/--out/--offset`）、`pack/install`（`dev` 仍只登记 content/viewer） | ✅ `--kind fs` | `plugins/samplefs`（内存虚拟树；完整 get/put/transfer/delete/mkdir/rmdir/attrs/times；上传与变更只在实例生命周期内；preview 2×2、icon 1×1） | ✅ **读写**：`\\\<root>` 侧栏/列表、分页 listing、双击 open（Done/Navigate）、icon/preview、网格缩略图；**列表预览**（`get_file`→缓存）、**F3** 下载本地副本、`upload_back`（`put_file` 覆盖写）、**新建文件夹**（`make_dir`）、**重命名**（文件 `transfer_within move`；目录递归）、**删除**（文件/目录树自底向上；先整体预校验）、**复制/移动/剪切**（同根 `transfer_within`；目录递归模拟；本地↔WASM、WASM↔WASM 经下载+上传；剪切成功后删源，WASM→本地 cut 删源；拒绝把目录移入自身子孙）；`set_attrs`/`set_times` 未接 UI | **宿主 + CLI + 模板 + 示例可传输/变更；主界面 WASM fs 读写/传输端到端可用**（debug 全流程验证；release 见证据）（P4-i/j/n/s/t） |

打包：`noh plugin pack` / `noh plugin install` 对 content / viewer / fs 均可用（`.lfp` zip，安全解包，登记 `[[wasm]]`）；**P4.5-b 起恒写 SHA-256 校验、可选 Ed25519 签名，verify/install/Settings 校验并按信任库提示**。**P4.5-a 起所有 guest 调用有 10 s epoch 看门狗**（死循环→`plugin timed out…`，应用驱逐缓存/CLI 退出 1）。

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
- **传输字节进度 + 中途取消/暂停（P4.5-c）**：宿主 `WasmFsPlugin::{get_file_with_progress,put_file_with_progress}`（reporter `FnMut(u64,Option<u64>)->bool + Send + 'static`；`false`→guest `Aborted` 或忽略仍 Ok → `HostError::Cancelled`，不 poison；原 `get_file`/`put_file` 行为不变）；`Progress::report` 执行 reporter 期间 hold 看门狗 ticker（暂停不扣 10 s 预算）；SampleFS 每 16 KiB 上报、下载 4 KiB 写、上传先在内存缓冲、EOF+size 校验后提交（取消的覆盖保留旧内容/新文件不产生）；wfx `wasm_progress_callback` 把 guest 字节映射到 `TransferProgress`（`add_bytes`/total 累加/`wait()` 暂停或取消），`Cancelled` 映射裸 `"cancelled"` 且保留缓存宿主；下载收齐后才写本地；同根 `transfer-within` 与限速 `throttle()` 仍无/未接；CLI `test-fs` 打印 `progress  put/get <path>: N reports, done/total bytes`。**测试**：host **52**（8 fs，新增进度/取消/暂停超时 hold 4 项）、wfx **23**（新增 4，含 24 MiB 上传跨线程暂停/取消）、CLI 118+9+5；2 MiB CLI 往返 129 reports/方向、SHA-256 一致。**限制**：粒度由 guest 上报决定；取消延迟≈一个上报块；上传原子性由 guest 负责；文件夹下载可能留部分已完成文件；跨根 move 计两段字节。
- **主界面读写（P4-t）**：`wfx.rs` 去掉 `WASM_READ_ONLY`/`ensure_tc_root`，改为调用 P4-s 宿主 API：`materialize` = `get_file(path,0)` → 与 WFX 相同的缓存布局（`open_cache_dir()/root.id/cache_key/download_name`，失败清理旧副本），列表预览面板与 F3 因而可用；`upload_back` = 读本地文件 → `put_file(path, bytes, overwrite=true, 0)`（预检 ≤64 MiB）；`create_folder` = `make_dir`；`rename`：文件 `transfer_within(old,new,move=true,false)`，目录 = 递归 `make_dir` + 逐文件 `transfer_within(move)` + `remove_dir`；`delete_paths`：文件 `delete`，目录递归自底向上 `delete`+`remove_dir`，**先整体解析校验再删**（坏路径整批拒绝）；`transfer`/`copy_or_move_within`/`upload_to`/`download_from`：同根文件 `transfer_within`（保留旧命名/覆盖/剪切源不变语义），同根目录递归复制/移动；本地↔WASM、WASM↔WASM 跨根用既有临时下载+上传流程（`get_file`/`put_file`）；move 成功后删源（本地→WASM cut 删本地源；WASM→本地 cut 删 WASM 源）；拒绝把 WASM 目录复制/移动到自身子孙。`plugin_for` 仍拒绝 WASM 根（不交给 TC bridge）；`content_value` 仍返回 None（WASM fs 无内容列）；`kill_transfer_bridges` 跳过；换 DOM 根/设置保存后 `invalidate_roots()` 开新实例（SampleFS 内存状态复位，插件设计如此）。**测试**：`cargo test -p nohrs-pages --lib -- explorer::wfx` → **19 passed**（5 原 TC + 14 WASM：materialize/OpenLocally/upload_back、新建/重命名文件+目录、删除文件/目录/树/混合/预校验、同根复制/移动/覆盖/取消/自身子孙、本地↔WASM 复制/剪切文件+目录、WASM↔WASM、本地路径隔离）；`#[cfg(test)] TEST_PLUGINS_FILE` 覆写同时重定向 `open_cache_dir` 到 scratch profile；`cargo clippy -p nohrs-pages --lib -- -D warnings` 干净；debug 真机（重建 `target\debug\LumaFiles.exe`，profile 已含 samplefs/pixpeek/linecount）逐项验证并截图：预览 readme 文本（`p4t-05-readme-preview.png`）、新建文件夹/重命名（`p4t-06/08`）、粘贴本地 `hello.txt`（`p4t-11`）、剪切 1.0MB `big.txt` 到 WASM 且本地源消失（`p4t-13`）、WASM→本地复制/剪切（`p4t-14/15/17`）、删除文件与含内容文件夹（`p4t-18…23`）、复制 `docs` 目录为 `docs (2)` 且内容完整（`p4t-20/21`）、F3 readme 下载成功但环境内 WLX viewer 失败回落到内建预览（`p4t-25-f3-readme.png`；未观察到 WLX/WASM 窗口）、WFX 根回归（`p4t-24`）。**限制**：SampleFS 是每宿主实例内存态，invalidate/重启后复位；取消在文件/项之间生效，单次 `get_file`/`put_file` 中途无法取消（宿主 progress 恒 true）；`upload_back` 仅单测（samplefs 的 Open 返回 Done 不产生 OpenLocally，预览面板对插件文件不可保存）；隐藏源标签剪切后不自动刷新（既有行为）；`set_attrs`/`set_times` 未接 UI；无新 i18n 键。

### 2.4 打包、签名与安装（P4.5-b）

```text
# 1) 生成发布者密钥（可选；一次即可）：<out> 与 <out>.pub
noh plugin keygen --out keys/publisher.key
# 2) 打包（恒写 META-INF/checksums.sha256）；--sign 追加 Ed25519 签名
noh plugin pack plugins/linecount --out dist-lfp --sign keys/publisher.key
# → dist-lfp/linecount-0.1.0.lfp
#    entries: plugin.toml, component.wasm, [README.md/LICENSE/icon.png/i18n/*.toml],
#             META-INF/checksums.sha256 [, META-INF/signature.ed25519, META-INF/signer.pub]
# 3) 校验 / 查看信任状态（默认不信任任何密钥；--trusted-key 临时信任）
noh plugin verify dist-lfp/linecount-0.1.0.lfp --trusted-key keys/publisher.pub
# 4) 把公钥加入信任库（<config>/trusted-keys.toml；CLI 与设置页共用）
noh plugin trust keys/publisher.pub --name "BoBO"
noh plugin keys
# 5) 安装（默认允许未签名/不受信任但打印 warning；--require-signature 要求受信任有效签名）
noh plugin install dist-lfp/linecount-0.1.0.lfp [--require-signature] [--config-dir DIR]
# → 解包到 <config>/plugins/wasm/<id>/（plugin.toml + dist/<id>.wasm；META-INF 不安装），登记 [[wasm]]
```

- **完整性**：`META-INF/checksums.sha256` 规范格式为按归档名排序的 `<64 hex>  <name>\n`（两空格+换行），覆盖全部 payload；缺失/多余/未列/哈希不符/非规范排序一律拒绝。旧的无 `META-INF` 包仍可安装，但标 `Unsigned` 并警告。
- **签名**：`META-INF/signature.ed25519` = Ed25519 over `b"lumafiles-lfp-v1\0" || checksums.sha256 原始字节`；`META-INF/signer.pub` 为 64 hex 公钥（仅验证用）。信任只来自 `<active config dir>/trusted-keys.toml`（`[[key]] name/public_key/fingerprint`；`fingerprint = SHA-256(公钥)`，短形式前 16 hex）。损坏的信任库 fail closed。剥离签名包的 checksums → 拒绝；把 checksums-only 包的 META-INF 全删会退化为 legacy Unsigned（仍警告，`--require-signature` 拒绝）。
- **CLI 输出/退出码**：`verify` 打印 `checksums … ok`、`signature valid: trusted "name" (full fp)` / `untrusted (fp)` / `none (checksums only…)` / `none (unsigned…)` 与 warning；篡改/坏签名 `refused checksum mismatch …` 等 exit 1；`trust/untrust/keys` 管理信任库（`untrust` 接受指纹、≥8 hex 前缀或名称）；`pack` 打印 `signed <full fp> (Ed25519; v1)` 或 `unsigned …`；`install` 保持 `installed/registered` 输出。`--trusted-key` 可重复、仅本次有效、不写库；`--config-dir` 同时决定默认安装根/`plugins.toml`/信任库/`--plugins-file` 相对基准。
- **设置页**：“原生 WASM 插件”卡片的 `.lfp` 安装使用同一 `nohrs_plugin_package::unpack_package`；校验失败用原有错误 toast、旧插件/配置保持完好；成功后状态消息：受信任→正常色 `Pacote instalado: {id}. Assinatura válida: {name} ({short fp}).`；已签名但未受信任→警告色；未签名/仅校验→警告色；信任库来自 `<active config dir>/trusted-keys.toml`（不做密钥管理 UI，用 CLI `trust/untrust/keys`）。
- 安装/热加载：content 列与 F3 在下次使用拾取新装插件；WASM fs 根与已打开的设置页需保存设置或重启。fs 用 `noh plugin test-fs --dir <install>/<id>` 验证。
- 密钥文件：私钥为 32 字节种子的 64 hex 文本（Unix 0600；Windows 依赖用户目录 ACL）；`keygen` 拒绝覆盖除非 `--force`。限制：无吊销/过期/轮换/密钥服务器、无 Windows Authenticode、无 zip-bomb 额外配额。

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
| `crates/nohrs-cli/src/plugin{,/scaffold,/component,/package}.rs` | `noh plugin new/build/test/test-view/test-fs/dev/pack/install/keygen/verify/trust/untrust/keys` |
| `crates/nohrs-pages/src/explorer/{wasm_content,wasm_viewer,plugin_column}.rs` | 内容列缓存/取值；F3 WASM 选择 + 文档窗口；列解析 WDX→WASM→WFX |
| `crates/nohrs-pages/src/settings/plugins.rs` | 原生 WASM 插件设置卡片 |
| `crates/nohrs-core/src/window_class.rs` | `WASM_VIEWER = "LumaFiles_WasmViewer_WinClass"` |
| `crates/nohrs-plugin-host/src/watchdog.rs` + `tests/watchdog.rs`、`tests/guest_hang*/`、`tests/fixtures/hang*.wasm` | epoch 看门狗（ticker/arm/poison/超时映射）与三宿主循环 guest 夹具 |
| `crates/nohrs-plugin-package/` + `crates/nohrs-cli/tests/plugin_package.rs` | `.lfp` 校验/签名/信任库/原子解包共享 crate 与其测试 |

## 5. 验证命令与基线

```powershell
# 需要 MSVC 环境（vcvars64）与可写的 TEMP/TMP（如仓库 target\tmp）
$env:CARGO_PROFILE_DEV_DEBUG = "none"
cargo test -p nohrs-plugin-package              # 19 unit + 11 integration = 30 passed（P4.5-b）
cargo test -p nohrs-plugin-host                 # 16 unit + 12 content + 8 fs + 1 viewer_paged + 1 viewer_plugin + 13 watchdog + 1 doctest = 52 passed（含 P4.5-a/c）
cargo test -p nohrs-cli --lib --test plugin_wasm --test plugin_package   # 118 lib + 9 plugin_wasm + 5 plugin_package passed
cargo test -p nohrs-pages --lib -- settings::plugins    # 15 passed（13 原 + 2 签名/篡改）
cargo test -p nohrs-pages --lib -- explorer::wfx        # 23 passed（5 TC + 18 WASM 读写/进度/取消）
cargo test -p nohrs-pages --lib -- explorer::wasm_viewer::tests   # 7 passed（含分页头部/翻页/像素校验）
cargo test -p nohrs-pages --lib -- explorer::wasm_content        # 3 passed
cargo test -p nohrs-core --lib -- i18n         # 9 passed（1223 keys × 9 语言）
cargo clippy -p nohrs-plugin-package --all-targets -- -D warnings
cargo clippy -p nohrs-plugin-host --all-targets -- -D warnings
cargo clippy -p nohrs-cli --lib --tests -- -D warnings
cargo clippy -p nohrs-pages --lib -- -D warnings
```

真机证据（`target/verify/` 被 git 忽略，本机保留）：`p4b-release-columns.png`（真实 release `Lines` 列）、`p4b-debug-settings-wasm.png`、`p4g-release-wasm-viewer.png`、`p4h-release-wasm-viewer.png`、`p4n-release-*`（WASM fs 根/导航）、`p4o-debug-wasm-image.png` / `p4o-release-wasm-image.png`（WASM 图像 viewer，debug/release）、`p4p-release-grid-thumb.png`（WASM viewer 缩略图）、`p4s-release-samplefs.png`（P4-s release 的 SampleFS 网格）、`p4s-testfs-transfer.out`（CLI 上传/下载）、`p4t-*`（P4-t WASM fs 主界面读写/传输 debug 全套；release 的 `p4t-release-samplefs/newfolder/created-folder/readme-preview.png`）、`p4u-*`（P4-u 分页 viewer release 真机：page1/2/3、page3-clamped、after-f2、next-text）、`p4-*-cli.out`、`p4i-testfs-root.out`、`p4-new-fs-*.out`；设计文档 §10 的 P4-a … P4-l 段逐条记录了每次变更、实测与限制。

依赖注意：`wasmtime` 52 必须 `default-features = false`（不要 `cache`），否则拉 zstd 0.14→zstd-sys 2.2 破坏 tantivy 的 `zstd/experimental`；`Cargo.lock` 已把 zstd-sys 钉回 2.0.16+zstd.1.5.7。`wasmtime-wasi` 用 `p2` 且 `allow_blocking_current_thread(true)`；每次 `open` 新建 Engine/编译组件（无共享 Engine 缓存）。

## 6. 已知缺口（最小闭环之外）

> P4 的**端到端最小闭环已交付并验收**（见 §8）。以下均为增量能力/硬化项，不属于本轮目标的阻塞项。

1. **fs 增量**：sockets/http 与网络权限（`wasi:sockets/tcp`、`wasi:http/outgoing-handler`、`[permissions]`）；单次 `get-file`/`put-file` 中途取消与进度 UI（宿主 `Progress::report` 恒返回 `true`，整体内存缓冲 ≤64 MiB）；`set_attrs`/`set_times` 的 UI 入口；`execute(Properties)`；WASM fs 内容列（`content_value` 恒 `None`）；隐藏源标签剪切后的自动刷新；单次传输无流式分块。
2. **viewer 增量**：`quick_view` 面板分派（`use_in` 已解析，当前仅 F3 与缩略图）；内建预览面板接 WASM viewer；F3 查找（`search`）、`1`/`4` 切换、窗口位置记忆；paged 的 `search`/缩放/超过 32 页/中途取消；每帧重复转换当前页 RGBA（大页性能）；table 仍无真实 guest 用例（仅宿主 API/bindgen 测试覆盖）。
3. **content 增量**：`set`/writable-blob（`edit_fields`）、真实凭据存储/提问 UI/通知；`fulltext` 搜索接入；`detect` 过滤（列当前对所有文件取值）；字段单位/choices 的 UI 展示；`content` 内容列在 WASM fs 上不可用。
4. **生命周期/安全（P4.5 第一刀后剩余）**：epoch 看门狗已做（默认 10 s；阻塞在宿主回调/WASI 中的调用不可中断；无 fuel/取消令牌）；`.lfp` SHA-256 + Ed25519 签名/信任库已做（无吊销/过期/轮换、无 Authenticode、无密钥管理 UI；旧 unsigned 包仍兼容）；sockets/http 与网络/文件系统权限运行时授权、`edit_fields` 权限仍未做；**设置页 `.lfp` 安装真机（文件选择器/toast）尚未手动验证**（单测 15 + CLI 端到端通过）。
5. **开发体验**：无文件监听（`noh plugin dev` 后 content 列/F3 在下次使用拾取重建；WASM fs 根需设置保存或重启）；`pack` 未做确定性构建/版本校验；模板只有 Rust；设置页对 viewer/fs 只显示 `已加载 0 个字段`（没有专门的 detect/root 详情）。
6. **布局遗留**：窄窗口下基础列占满宽度，插件列被挤出视口（既有列宽布局行为，非 WASM 特有）。

## 7. 后续可选顺序（非最小闭环）

1. fs 增量：sockets/http 权限与网络插件；中途取消/进度条；`set_attrs`/`set_times`/`execute(Properties)` UI；隐藏源标签刷新。
2. viewer 增量：`quick_view`/内建预览面板接 WASM、F3 `search`、paged 缩放与搜索、table 真实 guest 用例；fs/viewer 设置条目详情。
3. content 增量：`set`/edit_fields、fulltext、detect 过滤；权限授权（`sockets`/`edit_fields`）；`.lfp` 设置页安装真机回归；签名密钥轮换/吊销策略。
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

## 9. P4.5 加固第一刀（看门狗 + `.lfp` 完整性/签名）验收（2026-12-22）

> 目标来自 P4 总验收后的建议顺序：先做安全与发布门禁，再进 P5 分发。本轮交付 P4.5-a（guest 看门狗）与 P4.5-b（`.lfp` SHA-256 + Ed25519 签名/信任库/安装提示），并完成三宿主集成、CLI/设置页接入、真机与文档。

| 项 | 交付 | 验证证据 |
|---|---|---|
| guest 看门狗 | `HostOptions.call_timeout: Option<Duration>`（默认 `Some(DEFAULT_CALL_TIMEOUT=10s)`；`with_call_timeout`/`without_call_timeout`）；每插件 Engine + 20 ms ticker；`Config::epoch_interruption(true)`；`HostError::Timeout(String)` 仅映射 `Trap::Interrupt`；超时 poison + `is_poisoned()`；`shutdown`/session drop 250 ms 预算；三宿主全部 guest 调用 guard；`fs.list` 整次共享预算 | host `tests/watchdog.rs` 13 passed（content/viewer/fs 循环 guest 夹具 `hang*.wasm`：各方法 Timeout→poison→快速失败→有界 shutdown→重开正常；正常/慢调用成功；`without_call_timeout`）；`cargo test -p nohrs-plugin-host` 48 passed；clippy/docs/fmt 干净；CLI 真跑 `noh plugin test` 对 `hang` 插件 ~10 s 报 Timeout、后续立即失败、exit 1（`target/verify/p4-watchdog-cli.out`） |
| 应用隔离 | `wasm_content::value` / `wfx::with_wasm_plugin` 对 `Timeout` 与 `Wasm` 一样移除缓存宿主，下一次重开；viewer 每次新开、超时 warn 回落 | pages 编译/clippy 干净；`wasm_content` 3、`wfx` 19 passed（含 trap/重建语义）；真实 release 真机 F3/列/SampleFS 回归见下 |
| `.lfp` 完整性 | 新 crate `nohrs-plugin-package`：恒写 `META-INF/checksums.sha256`；verify/unpack 校验全部 payload、拒绝缺失/多余/未列/错误哈希/非规范格式/不安全路径 | crate 30 passed；CLI `plugin_package` 5 passed；篡改 `component.wasm` 后 verify/install 均 `refused checksum mismatch …`，旧安装与 `plugins.toml` 完好（`p4lfp-cli.out`） |
| `.lfp` 签名/信任 | Ed25519 over `lumafiles-lfp-v1\0 || checksums`；`signer.pub`；指纹=`SHA-256(pubkey)`；`trusted-keys.toml`（缺省空、损坏 fail closed）；`--trusted-key` 临时；legacy/checksums-only/trusted/untrusted 状态 | crate 30 passed；CLI `plugin_package` 5 passed（trusted/untrusted/tampered/require-signature/keygen/trust/untrust/keys）；CLI 实测：signed verify trusted `"BoBO"` / untrusted warning / ephemeral `--trusted-key` trusted / unsigned install 警告成功 / `--require-signature` 拒绝（`p4lfp-cli.out`） |
| CLI | `noh plugin keygen` / `pack --sign` / `verify` / `trust` / `untrust` / `keys` / `install --require-signature --trusted-key`；`--config-dir` | `cargo test -p nohrs-cli --lib --test plugin_wasm --test plugin_package`：118 + 9 + 5 passed；cli clippy 干净；实测 `p4lfp-cli.out` |
| 设置页 | `install_package(…, &TrustStore)` 用共享 `unpack_package`；`InstalledPackage.status`；3 个 i18n key（9 语言，1223 keys；`docs/i18n.md` 重生成）；受信任正常色、未受信任/未签名警告色；篡改走错误 toast 且旧版完好 | `settings::plugins` 15 passed；core `i18n` 9 passed；i18n 生成/检查脚本通过；真机安装见下 |
| 文档 | 设计 §10 P4.5-a/P4.5-b；本文 §2.4/§4/§5/§6/§7/§9；[cli.md](cli.md) 新命令与签名流程 | 与实现/输出/测试逐项核对 |

**真机与 release（P4.5）**：`cargo build -p nohrs --bin LumaFiles --release` **1m21s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p45`；sha256 `e526540dda88…` 与 target/release 一致；真实 `plugins.toml` 不变）。真实 app（pid **34908**，标题 DeepSeek，Responding）：F3 `demo.pages` 仍显示 `WASM viewer · pagepeek · 1/2 · page 1/3` 深蓝青斜纹第 1 页（看门狗默认 10 s 未影响正常调用；`target/verify/p45-release-paged.png`）；`Esc` 后点 `Sample FS` 正常列出 `docs`/`logo.bin`/`readme.txt`（`p45-release-samplefs.png`；内存虚拟树在重启后复位属设计）。**未做真机**：设置页 `.lfp` 安装文件选择器/toast（由 `settings::plugins` 15 passed 与 CLI 端到端覆盖）；看门狗在真实 app 中的挂起 UI 表现（由 host 48 tests / CLI 真跑覆盖，app 侧是对 `Timeout` 驱逐缓存 + 既有错误显示路径）。真实 app 保持运行。

### P4.5-c 传输进度/取消验收补充（2026-12-22）

- 宿主/CLI/wfx 测试见上（host 52、wfx 23、CLI 118+9+5，clippy/fmt 干净）；CLI 2 MiB 往返每方向 129 reports / 2097152 bytes、SHA-256 一致。
- release 构建 **56.73s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p45c`；sha256 `3a94e531b5a7…` 与 target/release 一致；真实 `plugins.toml` 不变）；真实 app（pid **17388**）：导航到 `target/verify/p4-big-files` 选中 `big64.bin`（64.0 MB）→ Ctrl+C → 侧栏 `Sample FS` → Ctrl+V；约 0.6 s 内完成并出现在列表：`big64.bin 64.0 MB`、被选中、底部 `已传输 1 个项目`（`p45c-release-paste-2.png`；`p45c-release-bigfiles*.png` 为本地源目录）。**未在真实 UI 中捕捉到进度对话框/中途取消**——64 MiB 在内存 SampleFS 上传输太快（<1 s）；字节进度与中途暂停/取消由 host 集成测试（含短超时下暂停 900 ms 恢复/取消）、wfx 跨线程 24 MiB 上传暂停/取消测试、CLI 2 MiB 129 reports 覆盖。真实 app 保持运行（SampleFS 实例内存含 `big64.bin`）。
