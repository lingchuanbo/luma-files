# WASM 原生插件（P4）使用与验收说明

> 对应设计文档 §10；接口以 [LumaPlugin-SDK开发指南.md](./LumaPlugin-SDK开发指南.md) §1–§3 为准。
> 最后更新：2026-12-22（P4-a … P4-v；P4.5-a/b 看门狗与 `.lfp` 签名/校验见 §9；P4.5-c 进度/取消、P4.5-d sockets 权限、P5-a-1 安装登记/CLI 管理、P5-a-2 HTTPS/仓库/`update --check` 见 §2.3/§2.5/§2.6/§10）。本文是 P4 交付面的总览：哪些能力已可用、怎么跑、怎么验、还差什么。

## 1. 一句话状态

| world | WIT | `nohrs-plugin-host` 宿主 | CLI | Rust 模板 | 示例 | 主界面 | 状态 |
|---|---|---|---|---|---|---|---|
| **content**（列） | 完整（`content` + blob/kv/host 安全默认；`set`/writable-blob 未实现） | `ContentPlugin`：detect、fields、get（10 种 kind / 5 种结果 / Slow→allow_slow）、fulltext、dir_changed、shutdown；blob 只读 ≤4MiB；guest trap 后不可重入 | `new/build/test/dev`（dev 构建并登记 `plugins.toml`） | ✅ `--kind content` | `plugins/linecount`（Lines:int64） | ✅ `[[wasm]]` + `plugin_columns` 列（WDX→WASM→WFX 顺序）；设置页 WASM 卡片：添加/启停/字段 chips/移除；release 真机验证 | **端到端可用**（首次落地，P4-a/b/c/g） |
| **viewer**（F3） | 完整（`viewer`：text/image/table/paged、session content/rows-at/render-page/search/set-options、thumbnail） | `WasmViewer`：detect、open_file→`WasmDocument`、content/rows_at/render_page/search/set_options/thumbnail/close_session/shutdown | `new/build/test-view/dev` + `pack/install` | ✅ `--kind viewer` | `plugins/textpeek`（等宽行号文本，≤500 行/4MiB） | ✅ F3：本地文件先试 WASM viewer；文本/表格/**图像**/**分页**文档在 `LumaFiles_WasmViewer_WinClass` 窗口显示；Esc 关闭、N/P（Space/Backspace/左右）换文件、F2 重载、标题栏跟随；paged 用 PageDown/Down、PageUp/Up 翻页（不循环），头部 `… · page p/N`；release 真机验证 | **文本/表格/图像/分页端到端可用**（paged 在 F3 worker 内预先 `render_page`，≤32 页/16Mpx/页/128MiB，超出页丢弃并 warn）；WASM `thumbnail` 已接入慢缩略图（WLX 之后、类型图标之前，PixPeek 实测）；`use_in` 已分派 F3/thumbnail（quick_view 无面板）；内建预览、paged 的 `search`/缩放未接（P4-e/f/g/h/m/o/p/r/u） |
| **fs**（虚拟文件系统） | **完整结构 + I/O 切片 + sockets 允许列表**：`fs-provider` 的 root-name/capabilities/listing.next/list/get-file/put-file/transfer-within/delete/make-dir/remove-dir/set-attrs/set-times/execute/disconnect/preview/icon；WASI 导入 `wasi:io/{error,poll,streams}@0.2.0`、`wasi:clocks/monotonic-clock@0.2.0`、`wasi:sockets/{network,instance-network,tcp,tcp-create-socket,ip-name-lookup}@0.2.0`（`wit/deps/{io,clocks,sockets}.wit`）；出站 TCP 受 `[permissions] sockets` 允许列表门控（无规则全拒；HTTP 未链接、UDP 未导入，见 §2.3）；flags 类型为 `fs-capabilities`、`%from`/`%move` 转义 | `WasmFsPlugin`：open/root_name/capabilities/list/get_file/put_file/transfer_within/delete/make_dir/remove_dir/set_attrs/set_times/execute/disconnect/preview/icon/shutdown；WASI `MemoryOutputPipe`/`MemoryInputPipe` 桥接 streams；转调整体缓冲 ≤64 MiB；progress 可取消/暂停（P4.5-c：with_progress/取消/暂停 hold）；open 时解析并快照 `[permissions] sockets` 主机名，经 wasmtime `socket_addr_check` 仅放行允许的出站 TCP connect；SampleFS 16 KiB 上报 | `new --kind fs`、`build`、`test-fs`（`--put/--input/--overwrite/--get/--out/--offset`，新增 `sockets` 输出行）、`pack/install`（`dev` 仍只登记 content/viewer） | ✅ `--kind fs` | `plugins/samplefs`（内存虚拟树；完整 get/put/transfer/delete/mkdir/rmdir/attrs/times；上传与变更只在实例生命周期内；preview 2×2、icon 1×1；无 `[permissions] sockets` → `sockets   (none)`） | ✅ **读写**：`\\\<root>` 侧栏/列表、分页 listing、双击 open（Done/Navigate）、icon/preview、网格缩略图；**列表预览**（`get_file`→缓存）、**F3** 下载本地副本、`upload_back`（`put_file` 覆盖写）、**新建文件夹**（`make_dir`）、**重命名**（文件 `transfer_within move`；目录递归）、**删除**（文件/目录树自底向上；先整体预校验）、**复制/移动/剪切**（同根 `transfer_within`；目录递归模拟；本地↔WASM、WASM↔WASM 经下载+上传；剪切成功后删源，WASM→本地 cut 删源；拒绝把目录移入自身子孙）；`set_attrs`/`set_times` 未接 UI | **宿主 + CLI + 模板 + 示例可传输/变更；主界面 WASM fs 读写/传输端到端可用**（debug 全流程验证；release 见证据）（P4-i/j/n/s/t）；**sockets 出站 TCP 允许列表在宿主/CLI 可验证**（P4.5-d；应用内尚无网络插件/授权 UI） |

打包：`noh plugin pack` / `noh plugin install` 对 content / viewer / fs 均可用（`.lfp` zip，安全解包，登记 `[[wasm]]`）；**P4.5-b 起恒写 SHA-256 校验、可选 Ed25519 签名，verify/install/Settings 校验并按信任库提示**。**P4.5-a 起所有 guest 调用有 10 s epoch 看门狗**（死循环→`plugin timed out…`，应用驱逐缓存/CLI 退出 1）。**P4.5-d 起 fs 可按 `[permissions] sockets` 使用出站 TCP（默认全拒；HTTP/UDP/入站监听未接）**；**P5-a-1 起 `.lfp` 安装/更新/回滚登记到 `<install root>/installed.toml`，CLI 可 `list/uninstall/update/rollback`（Settings 安装也登记；见 §2.5）**；**P5-a-2 起 `install`/`update` 支持 `https://` URL（系统 `curl`，仅 HTTPS、128 MiB/120 s），新增 `update --check`、`repo add/list/remove/refresh` 与 `search`（`repositories.toml`/`index.toml`，见 §2.6）**。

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

- `test-fs` 打印 `plugin`、`manifest`、`wasm`、`sockets`（无规则时 `(none)`，否则为规范化后的 `host:port` 列表）、`root`、`caps`（flags 中为真的能力）、`entries`（`D/R/H/S/A/L/X` 属性和 modified 秒），并对首个文件执行 `execute(Open)`、若 `preview`/`icon` 返回图像则打印尺寸与字节数。
- 样例 `plugins/samplefs` 输出：`root Sample FS`、`caps execute, preview, icons`、3 项、`open \readme.txt -> Done`、`preview \readme.txt -> 2x2 (16 rgba bytes)`、`icon \docs -> 1x1 (4 rgba bytes)`。
- **主界面（只读切片，P4-n）**：`[[wasm]]` 中 `kinds` 含 `fs` 的启用插件会以 `\\\<root_name>` 出现在侧栏“插件”和 `\\\` 列表（排在 `[[fs]]` WFX 之后）：root `\` 列 `docs`/`logo.bin`/`readme.txt`，双击 `docs` 经 `execute(Open)`→`Navigate` 进入 `\\\Sample FS\docs` 列 `guide.txt`/`notes.md`；列表行显示 guest `icon`，网格视图/缩略图用 guest `preview`（RGBA 预乘+转 BGRA 给 GPUI）；标题栏/面包屑/返回键沿用现有路径逻辑。
- **只读（主界面，仅 P4-n 初版；P4-t 起已改为读写，见下）**：当时新建文件夹、重命名、删除、复制/移动、粘贴、下载、F3、列表预览（走 `materialize`）都会返回 `WASM filesystem plugins are read-only in this build`（footer 错误可能被紧随的列表刷新清掉，属既有 `file_ops`/`navigation` 行为）；`execute(Properties)` 未接；尚无 WASM fs 的内容列。release 真机已验证（`p4n-release-{before,wasm-root,wasm-docs}.png`）。
- **宿主/CLI 已支持传输与变更（P4-s）**：`WasmFsPlugin::{get_file,put_file,transfer_within,delete,make_dir,remove_dir,set_attrs,set_times}`；SampleFS 声明全部 13 项能力并在实例内存中实现；`noh plugin test-fs --put <PATH> --input <FILE> [--overwrite] --get <PATH> [--out <FILE>] [--offset N]` 可实测下载/上传/续传/覆盖；`noh plugin new --kind fs` 模板含完整实现与 `wit/deps/io.wit`。一次 `test-fs` 是一个新 guest 实例，`--put` 在列表之前、`--get` 在列表之后；主界面接入（wfx 调用这些 API、可写/传输/下载/F3）是下一步。
- **传输字节进度 + 中途取消/暂停（P4.5-c）**：宿主 `WasmFsPlugin::{get_file_with_progress,put_file_with_progress}`（reporter `FnMut(u64,Option<u64>)->bool + Send + 'static`；`false`→guest `Aborted` 或忽略仍 Ok → `HostError::Cancelled`，不 poison；原 `get_file`/`put_file` 行为不变）；`Progress::report` 执行 reporter 期间 hold 看门狗 ticker（暂停不扣 10 s 预算）；SampleFS 每 16 KiB 上报、下载 4 KiB 写、上传先在内存缓冲、EOF+size 校验后提交（取消的覆盖保留旧内容/新文件不产生）；wfx `wasm_progress_callback` 把 guest 字节映射到 `TransferProgress`（`add_bytes`/total 累加/`wait()` 暂停或取消），`Cancelled` 映射裸 `"cancelled"` 且保留缓存宿主；下载收齐后才写本地；同根 `transfer-within` 与限速 `throttle()` 仍无/未接；CLI `test-fs` 打印 `progress  put/get <path>: N reports, done/total bytes`。**测试**：host **52**（8 fs，新增进度/取消/暂停超时 hold 4 项）、wfx **23**（新增 4，含 24 MiB 上传跨线程暂停/取消）、CLI 118+9+5；2 MiB CLI 往返 129 reports/方向、SHA-256 一致。**限制**：粒度由 guest 上报决定；取消延迟≈一个上报块；上传原子性由 guest 负责；文件夹下载可能留部分已完成文件；跨根 move 计两段字节。
- **主界面读写（P4-t）**：`wfx.rs` 去掉 `WASM_READ_ONLY`/`ensure_tc_root`，改为调用 P4-s 宿主 API：`materialize` = `get_file(path,0)` → 与 WFX 相同的缓存布局（`open_cache_dir()/root.id/cache_key/download_name`，失败清理旧副本），列表预览面板与 F3 因而可用；`upload_back` = 读本地文件 → `put_file(path, bytes, overwrite=true, 0)`（预检 ≤64 MiB）；`create_folder` = `make_dir`；`rename`：文件 `transfer_within(old,new,move=true,false)`，目录 = 递归 `make_dir` + 逐文件 `transfer_within(move)` + `remove_dir`；`delete_paths`：文件 `delete`，目录递归自底向上 `delete`+`remove_dir`，**先整体解析校验再删**（坏路径整批拒绝）；`transfer`/`copy_or_move_within`/`upload_to`/`download_from`：同根文件 `transfer_within`（保留旧命名/覆盖/剪切源不变语义），同根目录递归复制/移动；本地↔WASM、WASM↔WASM 跨根用既有临时下载+上传流程（`get_file`/`put_file`）；move 成功后删源（本地→WASM cut 删本地源；WASM→本地 cut 删 WASM 源）；拒绝把 WASM 目录复制/移动到自身子孙。`plugin_for` 仍拒绝 WASM 根（不交给 TC bridge）；`content_value` 仍返回 None（WASM fs 无内容列）；`kill_transfer_bridges` 跳过；换 DOM 根/设置保存后 `invalidate_roots()` 开新实例（SampleFS 内存状态复位，插件设计如此）。**测试**：`cargo test -p nohrs-pages --lib -- explorer::wfx` → **19 passed**（5 原 TC + 14 WASM：materialize/OpenLocally/upload_back、新建/重命名文件+目录、删除文件/目录/树/混合/预校验、同根复制/移动/覆盖/取消/自身子孙、本地↔WASM 复制/剪切文件+目录、WASM↔WASM、本地路径隔离）；`#[cfg(test)] TEST_PLUGINS_FILE` 覆写同时重定向 `open_cache_dir` 到 scratch profile；`cargo clippy -p nohrs-pages --lib -- -D warnings` 干净；debug 真机（重建 `target\debug\LumaFiles.exe`，profile 已含 samplefs/pixpeek/linecount）逐项验证并截图：预览 readme 文本（`p4t-05-readme-preview.png`）、新建文件夹/重命名（`p4t-06/08`）、粘贴本地 `hello.txt`（`p4t-11`）、剪切 1.0MB `big.txt` 到 WASM 且本地源消失（`p4t-13`）、WASM→本地复制/剪切（`p4t-14/15/17`）、删除文件与含内容文件夹（`p4t-18…23`）、复制 `docs` 目录为 `docs (2)` 且内容完整（`p4t-20/21`）、F3 readme 下载成功但环境内 WLX viewer 失败回落到内建预览（`p4t-25-f3-readme.png`；未观察到 WLX/WASM 窗口）、WFX 根回归（`p4t-24`）。**限制**：SampleFS 是每宿主实例内存态，invalidate/重启后复位；取消在文件/项之间生效，单次 `get_file`/`put_file` 中途无法取消（宿主 progress 恒 true）；`upload_back` 仅单测（samplefs 的 Open 返回 Done 不产生 OpenLocally，预览面板对插件文件不可保存）；隐藏源标签剪切后不自动刷新（既有行为）；`set_attrs`/`set_times` 未接 UI；无新 i18n 键。
- **sockets 权限（P4.5-d）**：`plugin.toml` 可写 `[permissions] sockets = ["127.0.0.1:2222", "sftp.example.com:22", "[::1]:22", "127.0.0.1:*", "*:22", "*:*"]`。host = IPv4 字面量 / 方括号 IPv6 / 具体 DNS 名 / `*`；port = `1..=65535` 或 `*`；**域名通配（如 `*.example.com:22`）在 manifest 加载时即拒绝**（host 只见到解析后的 IP），端口 0/超界/非数字、未加括号 IPv6、空条目、scheme 等也报 `HostError::Manifest`；省略或空列表 = 无 sockets 权限（TCP/UDP/名字解析全拒）；未知 `[permissions]` 键被忽略。`WasmFsPlugin::open` 用 `ToSocketAddrs` 把具体主机名**解析一次**成 IP 快照（DNS 变化需重开；解析失败 → open 报 Manifest 错误，不静默全拒）。有任一规则 → 允许 TCP + WASI 名字解析（UDP 仍关）；无规则 → 全关。连接时按解析后的 IP:port 匹配：仅 `TcpConnect` 到允许地址/端口通过（IPv4-mapped IPv6 等同 IPv4；host/port 各自可 `*`）；未绑定 socket 的隐式绑定（未指定地址 port 0）放行，显式 bind/listen/accept 与所有 UDP 全拒；名字解析本身不做主机过滤。HTTP 未链接、UDP 接口未导入。`test-fs` 输出 `sockets   (none)` 或规范化规则列表（如 `sockets   127.0.0.1:2222, [::1]:*`）；坏规则 `refused` exit 1，open 时解析失败打印 `error` exit 1。**测试**：`socket_perms` 11 项（真实本地 `TcpListener` + `socket_guest.wasm` 夹具）+ host 合计 76 passed；详见 §10.1。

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

### 2.5 已安装登记与更新/回滚（P5-a-1）

- **登记表**：`<install root>/installed.toml`（默认 `<config>/plugins/wasm/installed.toml`；`--install-dir DIR` 时为 `DIR/installed.toml`；Settings 固定写 `<active config>/plugins/wasm/installed.toml`）。缺省 = 空表；存在但损坏、版本非 1、字段非法或 id 重复一律 **fail closed**（`list/install/uninstall/update/rollback` 均 `refused …` exit 1，损坏的登记表绝不当作空表）。只存元数据，payload 目录与 `plugins.toml` 分开；原子写（临时文件 + rename）。
- **格式 v1**：`version = 1` + 每包一个 `[[plugin]]`：`id`、`version`、`source`（CLI 为绝对 `.lfp` 路径或 `https://` URL；Settings 为 `settings:<绝对 .lfp 路径>`）、`sha256`（所装 `.lfp` 文件本身的 SHA-256，不是解包目录哈希）、`signature`（`trusted` | `untrusted` | `checksums-only` | `unsigned`，安装/更新/回滚时的信任快照）、可选 `fingerprint`（完整 64 hex）与 `signer`（受信任的发布者名）、`installed_at`（Unix 秒）、`install_dir`（通常 `<root>/<id>`）、可选 `previous = { version, sha256, source, backup_dir = "<id>.prev", signature?, fingerprint?, signer? }`（仅成功 `update` 后存在；`previous.source` 保留被替换版本的旧来源）。
- **`install` / Settings**：`noh plugin install` 先校验登记表再解包，成功后记录元数据，输出在 `registered` 后新增 `recorded  <id> in <registry path>`；重装是全新安装（清掉旧 `previous` 并删除其对应的 `<id>.prev`）；登记表写失败打印 `refused   the plugin was unpacked and registered, but its metadata could not be recorded: …` exit 1。Settings 的 `.lfp` 安装走 `install_managed_package`（先读登记表再解包，`source = settings:<绝对路径>`，写入登记表后才返回成功；写失败报安装错误）。Settings 的“移除”仍只删 `plugins.toml` 的 `[[wasm]]` 条目：托管目录与登记记录保留，`list` 显示 `unregistered managed`，用 CLI `uninstall` 才能清理。
- **`noh plugin list`**：打印 `root`/`registry`/`file`/`count`，按 `plugins.toml` 的 `[[wasm]]` 顺序逐条显示 `plugin    <id> <version>  enabled|disabled  managed`、`path`、`source`、`sha256`、`signature`（`trusted "<signer>" (<16 hex>)` / `untrusted (<16 hex>)` / `checksums-only (publisher not verified)` / `unsigned (no checksums)`），有回滚点时 `previous  <ver> (backup <id>.prev)`；仅登记表有、`plugins.toml` 无条目的排在其后显示 `plugin    <id> <version>  unregistered  managed`；未登记的 dev/手工条目显示 `plugin    <id>  -  enabled|disabled  managed: no (dev/unmanaged)`、`source -`/`sha256 -`/`signature none (not recorded)`；空表打印 `plugins   (none)` 且 exit 0。`list` 展示的是**记录的**信任状态，之后 `trust/untrust` 不会回写旧记录。
- **`noh plugin uninstall <ID> [--purge]`**：只接受登记表中的托管条目（dev/未托管、目录/备份指向异常、`[[wasm]]` 指向别处、符号链接/junction 越出安装根均拒绝）。移走并删除 `<id>` 与 `<id>.prev`，从 `plugins.toml` 只移除该 id 的 `[[wasm]]` 条目并移除登记记录；任一写入失败恢复目录、`plugins.toml` 与登记表。默认保留 `data/<id>`（含 host KV）与 `cache/<id>` 并打印 `kept data …`/`kept cache …`；`--purge` 递归删除并打印 `purged data …`/`purged cache …`。输出另含 `removed   <dir> (<id> <ver>)`、必要时 `removed   <root>/<id>.prev (rollback backup)`、`unregistered <id> from <plugins.toml>` 与 `note      restart LumaFiles or save the Settings page so it drops the cached plugin root/host for <id>`；清理残留失败给 `warning` 并 exit 1。
- **`noh plugin update [<ID>] [--from FILE_OR_URL] [--check] [--require-signature] [--trusted-key PUB]...`**：只接受托管条目（`--check` 可省略 ID 查全部；细节见 §2.6 与 cli §8.13）。包来源 = `--from`（本地 `.lfp` 或 `https://` URL），否则用登记的 `source`（去掉 `settings:` 前缀；本地 `.lfp` 或 `https://` URL，P5-a-2 起远端会下载并先打印 `download  <url> (N bytes)`）。按 `install` 同规校验完整性和签名/信任；要求同 id、版本为**点分隔纯数字**且严格更新（`0.2.0 > 0.1.0`、`1.0 == 1.0.0`；相等打印 `up to date <id> <ver> (nothing changed)` exit 0；更旧、预发布/非数字版本、错 id、篡改、不满足 `--require-signature` 均 `refused` exit 1 且不写盘）。校验后在安装根内隐藏 staging 解包，再把当前 `<id>` 换成 `<id>.prev`（只保留一个回滚点，旧备份被替换）、新包换入 `<id>`，登记表写新元数据与 `previous`；`plugins.toml` 不重写（`[[wasm]]` 若在必须仍指向托管目录）。失败回滚目录与旧备份。成功输出 `updated   <id> <old> -> <new>`、``backup    <root>/<id>.prev (rollback with `noh plugin rollback <id>`)`` 与 `note …`。`--from <https URL>` 更新后新 `source` 为该 URL；本地 `--from` 记录绝对路径。
- **`noh plugin rollback <ID>`**：只接受托管且记录有 `previous` 的条目；要求 `<root>/<id>.prev` 存在、是安装根内真实目录、其 `plugin.toml` 的 id/version 与记录一致且含 `dist/<id>.wasm`，否则 `refused` exit 1 不动当前版本。把当前 `<id>` 移开后让备份回到 `<id>`，登记表恢复为 previous 的版本/sha256/source/签名（`previous` 清空；手写 previous 无签名状态按 `checksums-only` 恢复，绝不当作 trusted），随后删除较新目录；登记表写失败则两边移回。输出 `rolled back <id> <from> -> <to>`、`signature <…>`、``backup    none (rolled-back version removed; use `noh plugin update <id> --from <FILE>` to roll forward)`` 与 `note …`。回滚单向、消耗回滚点；再次 rollback 报 `has no previous version to roll back to`，前滚用 `update --from` 重装较新包。CLI 不感知运行中的 app：卸载/更新/回滚后重启或保存设置以清缓存宿主/根。详见 §10.2；完整限制见 §6。

### 2.6 HTTPS 安装/更新、`update --check` 与仓库/搜索（P5-a-2）

- **HTTPS `.lfp`**：`noh plugin install https://…/linecount-0.2.0.lfp`、`noh plugin update <ID> --from https://…` 或更新由 HTTPS URL 安装的插件（无 `--from` 时重新下载记录的 `source`）均可用。仅 `https://`（`http`/`ftp`/`file`/相对 URL 在运行 curl 前拒绝）；下载走系统 `curl`（固定 `--proto =https --proto-redir =https --tlsv1.2 --fail --location --silent --show-error --globoff` 等参数；`NOHRS_CURL` 可换程序），默认 **128 MiB / 120 s** 上限，临时目录 `noh-plugin-download-*` 用完即删；TLS 证书/CA/重定向由 curl 负责，无代理/认证/自定义 CA/重试配置。成功时先打印 `download  <url> (N bytes)`，再走与本地包相同的校验/签名/信任流程；登记 `source` 记录**请求的 URL**（非最终重定向地址），`sha256` 仍是实际 `.lfp` 的哈希。
- **仓库与搜索**：`<config>/plugins/repositories.toml`（`[[repo]] name/source`）登记本地 `index.toml` 或 `https://…/index.toml`；索引 v1 含 `[[plugin]] id/name/version/description/sha256/url`。`noh plugin install <id> --repo <name>` 从索引解析包位置（本地相对路径或 HTTPS URL），有 `sha256` 时先做一致性检查（不匹配即拒绝；无则 warning），之后仍做包自身 checksums/签名验证；`noh plugin repo add/list/remove/refresh` 管理/验证索引，`noh plugin search [QUERY] [--repo NAME]` 按 id/name/description 全词大小写不敏感搜索。索引不缓存、不签名（`sha256` 只是完整性对照，非信任）；无 GitHub 发现、semver 范围、后台自动更新、降级或多仓库回退。命令/输出/退出码详见 [cli.md](./cli.md) §8.8/§8.13/§8.14 与设计文档 §10 P5-a-2。
- **`update --check`**：`noh plugin update [<ID>] --check [--from FILE_OR_URL] [--require-signature] [--trusted-key PUB]...` 只检查不更新（不写登记表/配置/安装目录，不留临时下载）。逐个候选验证 checksums/签名/信任与 id/版本：更新可用打印 `check <id> <installed> -> <available>  update available`，相等或更旧 `up to date`，失败 `cannot check: <reason>`；末尾 `checked   N managed plugins: U updates available, X up to date, Y failed`。全部检查成功 exit 0（有更新也 0），任一失败 exit 1；未知 id、`--from` 无 id、损坏登记表/信任库 `refused` exit 1；不显示签名状态、不使用索引 `sha256`。**本轮未重建 release**：真实 app 仍为 pid 25412 / sha256 `2cc69453efd9…`，新功能仅在 CLI + `nohrs-plugin-package` 验证。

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
- 设置 → 插件 → **原生 WASM 插件**：列出 `[[wasm]]` 条目（路径 + 字段状态/摘要）；content 条目显示字段 chips（写 `[ui] plugin_columns`）；启用/停用、查看字段、移除；`Adicionar plugin WASM…` 文件选择器选 `.wasm` 或 `plugin.toml`（校验后登记）；`Instalar pacote (.lfp)…` 选择 `noh plugin pack` 生成的 `.lfp`，后台安全解包到 `<config>/plugins/wasm/<id>/` 并登记（详见设计文档 §10 P4-l）；P5-a-1 起同时在 `<config>/plugins/wasm/installed.toml` 记录元数据（`source = settings:<绝对路径>`），Settings 的“移除”只删 `[[wasm]]`，托管目录/登记保留，用 CLI `noh plugin uninstall` 清理（见 §2.5）。
- 修改/保存后 `wasm_content::invalidate()` 清空内容宿主缓存；`[[wasm]]` 在每次 F3/列抓取时重新读取。

## 4. 代码地图

| 位置 | 内容 |
|---|---|
| `crates/nohrs-plugin-host/wit/lumafiles-plugin.wit` + `wit/deps/{io,clocks,sockets}.wit` | 权威 WIT：`lumafiles:plugin@0.2.0`；接口 types/host/lifecycle/content/viewer/fs-provider；worlds content-plugin / viewer-plugin / fs-plugin；`deps/{io,clocks,sockets}.wit` 是 wasmtime-wasi 52.0.0 的 wasi:io/clocks/sockets WIT（包版本 0.2.12→0.2.0），供 fs world 的 9 个 `@0.2.0` WASI 导入解析；示例与模板各自带相同副本 |
| `crates/nohrs-plugin-host/src/{bindings,bindings_viewer,bindings_fs}.rs` | 三个 world 的 wasmtime bindgen（`with` 映射 blob/writable-blob/progress） |
| `.../src/host.rs` | `HostState` + `impl_host_imports!` 宏（按 bindings 展开 host/types 导入）；kv/secret/ask/log/notify/language/dark-mode |
| `.../src/{content,viewer,fs}.rs` | `ContentPlugin` / `WasmViewer` / `WasmFsPlugin` 运行时与类型转换 |
| `.../src/{manifest,sockets,blob,types,error}.rs` | `PluginManifest`（含 `[content]/[viewer]/[fs]` 覆盖与 `[permissions] sockets` → `Permissions`/`SocketRule`/`SocketHost`/`SocketPort`）；`sockets.rs` 规则解析/主机名解析快照/`SocketAllowlist::allows`（仅放行允许地址端口的 `TcpConnect` 与隐式未指定地址 port 0 bind）；只读/可写 blob、字段值类型、`HostError` |
| `.../tests/{content_plugin,viewer_plugin,fs_plugin,socket_perms}.rs` + `tests/fixtures/*.wasm` + `tests/guest`、`tests/guest_socket` | 真实组件集成测试；fixture 二进制入库（无 wasm target 也能跑测试）；`tests/guest_socket`（`socket_guest.wasm` 103,540B）配对真实本机 `TcpListener` 验证 sockets 允许列表；`tests/README.md` 记录重建方法 |
| `plugins/{linecount,textpeek,pixpeek,pagepeek,samplefs}` | 示例：content 列 / 文本 viewer / 图像 viewer（`.pix`：u16 LE 宽高 + RGBA） / **分页 viewer（`.pages`：3 页 320×200，render_page 生成三套配色图，`samples/demo.pages` 829B）** / fs（内存读写）；各自独立 `[workspace]`，`dist/`、`target/` 忽略 |
| `crates/nohrs-cli/templates/{,viewer/,fs/}` | `noh plugin new` 的 Rust 模板（content/viewer/fs），WIT 经 `include_str!` 来自 host crate；scaffold 为三个模板都生成 `wit/deps/{io,clocks,sockets}.wit`，fs 模板 `with:` 映射全部 9 个 WASI 接口 |
| `crates/nohrs-cli/src/plugin{,/scaffold,/component,/package}.rs` | `noh plugin new/build/test/test-view/test-fs/dev/pack/install/recorded/list/uninstall/update/update --check/rollback/repo add/list/remove/refresh/search/keygen/verify/trust/untrust/keys` |
| `crates/nohrs-pages/src/explorer/{wasm_content,wasm_viewer,plugin_column}.rs` | 内容列缓存/取值；F3 WASM 选择 + 文档窗口；列解析 WDX→WASM→WFX |
| `crates/nohrs-pages/src/settings/plugins.rs` | 原生 WASM 插件设置卡片 |
| `crates/nohrs-core/src/window_class.rs` | `WASM_VIEWER = "LumaFiles_WasmViewer_WinClass"` |
| `crates/nohrs-plugin-host/src/watchdog.rs` + `tests/watchdog.rs`、`tests/guest_hang*/`、`tests/fixtures/hang*.wasm` | epoch 看门狗（ticker/arm/poison/超时映射）与三宿主循环 guest 夹具 |
| `crates/nohrs-plugin-package/`（`src/{installed,fetch,repository}.rs`）+ `crates/nohrs-cli/tests/{plugin_package,plugin_dist,plugin_remote}.rs` | `.lfp` 校验/签名/信任库/原子解包、已安装登记表（`installed.toml` v1）、HTTPS 下载（`fetch.rs`：URL 校验/系统 curl/`FetchLimits`/`TempDownload`）、仓库列表与索引（`repository.rs`：`repositories.toml`、`index.toml` v1、`RepositoryIndex`/`RepositoryEntry`/`ResolvedLocation`/`LoadedRepository`）共享 crate 与其测试；`plugin_dist` 14 项 + `plugin_remote` 14 项真实 `noh` 子进程端到端测试（后者用本地 HTTPS 替身 + `NOHRS_CURL` shim） |

## 5. 验证命令与基线

```powershell
# 需要 MSVC 环境（vcvars64）与可写的 TEMP/TMP（如仓库 target\tmp）
$env:CARGO_PROFILE_DEV_DEBUG = "none"
cargo test -p nohrs-plugin-package              # 49 unit + 11 integration = 60 passed, 1 ignored（P5-a-2：fetch.rs 12+1 ignored、repository.rs 10）
cargo test -p nohrs-plugin-package real_https_download_smoke -- --ignored   # 手动真实 HTTPS 冒烟：1 passed（p5a2-real-https.out）
cargo test -p nohrs-plugin-host                 # 29 unit + 12 content + 8 fs + 11 socket_perms + 1 viewer_paged + 1 viewer_plugin + 13 watchdog + 1 doctest = 76 passed（含 P4.5-a/c/d）
cargo test -p nohrs-cli --lib --test plugin_wasm --test plugin_package --test plugin_dist --test plugin_remote   # 120 lib + 9 plugin_wasm + 5 plugin_package + 14 plugin_dist + 14 plugin_remote passed
cargo test -p nohrs-pages --lib -- settings::plugins    # 16 passed（15 原 + Settings 安装写 installed.toml / 坏登记表拒绝）
cargo test -p nohrs-pages --lib -- explorer::wfx        # 23 passed（5 TC + 18 WASM 读写/进度/取消）
cargo test -p nohrs-pages --lib -- explorer::wasm_viewer::tests   # 7 passed（含分页头部/翻页/像素校验）
cargo test -p nohrs-pages --lib -- explorer::wasm_content        # 3 passed
cargo test -p nohrs-core --lib -- i18n         # 9 passed（1243 keys × 9 语言）
cargo clippy -p nohrs-plugin-package --all-targets -- -D warnings
cargo clippy -p nohrs-plugin-host --all-targets -- -D warnings
cargo clippy -p nohrs-cli --lib --tests -- -D warnings
cargo clippy -p nohrs-pages --lib -- -D warnings
```

真机证据（`target/verify/` 被 git 忽略，本机保留）：`p4b-release-columns.png`（真实 release `Lines` 列）、`p4b-debug-settings-wasm.png`、`p4g-release-wasm-viewer.png`、`p4h-release-wasm-viewer.png`、`p4n-release-*`（WASM fs 根/导航）、`p4o-debug-wasm-image.png` / `p4o-release-wasm-image.png`（WASM 图像 viewer，debug/release）、`p4p-release-grid-thumb.png`（WASM viewer 缩略图）、`p4s-release-samplefs.png`（P4-s release 的 SampleFS 网格）、`p4s-testfs-transfer.out`（CLI 上传/下载）、`p4t-*`（P4-t WASM fs 主界面读写/传输 debug 全套；release 的 `p4t-release-samplefs/newfolder/created-folder/readme-preview.png`）、`p4u-*`（P4-u 分页 viewer release 真机：page1/2/3、page3-clamped、after-f2、next-text）、`p4-*-cli.out`、`p4i-testfs-root.out`、`p4-new-fs-*.out`；设计文档 §10 的 P4-a … P4-l 段逐条记录了每次变更、实测与限制。P4.5-d 测试日志：`p4-net-all-tests.log`（host 76 passed 汇总）、`p4-net-sockettest.log`（socket_perms 11 passed）、`p4-net-cli-check.log`/`p4-net-clippy.log`、`p4-net-scaffold-check.log`、`p4-net-guest-build.log`（socket guest 构建）等；P5-a-1 的 `plugin_dist` 端到端临时目录 `p5-dist-*` 与 `p5a1-e2e/`；P5-a-2：`p5a2-package-test.out`、`p5a2-cli-test.out`、`p5a2-real-https.out`（手动真实 HTTPS 冒烟）、`p5a2-cli.out`（本地仓库端到端 transcript）、`p5a2-clippy-{package,cli}.out`、`p5a2-fmt.out`、`p5a2-e2e/` 与 `p5a2-*` 临时目录。**P4.5-d / P5-a-1 的 release 部署与真机验收见 §10；P5-a-2 未重建 release（见 §10.3）。**

依赖注意：`wasmtime` 52 必须 `default-features = false`（不要 `cache`），否则拉 zstd 0.14→zstd-sys 2.2 破坏 tantivy 的 `zstd/experimental`；`Cargo.lock` 已把 zstd-sys 钉回 2.0.16+zstd.1.5.7。`wasmtime-wasi` 用 `p2` 且 `allow_blocking_current_thread(true)`；每次 `open` 新建 Engine/编译组件（无共享 Engine 缓存）。

## 6. 已知缺口（最小闭环之外）

> P4 的**端到端最小闭环已交付并验收**（见 §8）。以下均为增量能力/硬化项，不属于本轮目标的阻塞项。

1. **fs 增量**：P4.5-d 已落地出站 TCP 允许列表（`[permissions] sockets`，仅 fs；无规则时 TCP/UDP/名字解析全拒；具体主机名在 `open` 时解析一次并快照 IP，DNS 变化需重开；坏规则/不支持的 `*.example.com` 在 manifest 加载时拒绝）。仍缺：`wasi:http`/HTTP 客户端（未链接）、UDP（接口未导入）、入站 bind/listen；应用层权限授权/撤销 UI；`set_attrs`/`set_times` 的 UI 入口；`execute(Properties)`；WASM fs 内容列（`content_value` 恒 `None`）；隐藏源标签剪切后的自动刷新；宿主整包内存缓冲 ≤64 MiB（P4.5-c 已有字节进度/取消/暂停 API 与 CLI/wfx 接线，但真实 UI 进度对话框/中途取消未取得截图，单次传输仍非流式分块）。
2. **viewer 增量**：`quick_view` 面板分派（`use_in` 已解析，当前仅 F3 与缩略图）；内建预览面板接 WASM viewer；F3 查找（`search`）、`1`/`4` 切换、窗口位置记忆；paged 的 `search`/缩放/超过 32 页/中途取消；每帧重复转换当前页 RGBA（大页性能）；table 仍无真实 guest 用例（仅宿主 API/bindgen 测试覆盖）。
3. **content 增量**：`set`/writable-blob（`edit_fields`）、真实凭据存储/提问 UI/通知；`fulltext` 搜索接入；`detect` 过滤（列当前对所有文件取值）；字段单位/choices 的 UI 展示；`content` 内容列在 WASM fs 上不可用。
4. **生命周期/安全（P4.5 后剩余）**：epoch 看门狗已做（默认 10 s；阻塞在宿主回调/WASI 中的调用不可中断；无 fuel/取消令牌）；`.lfp` SHA-256 + Ed25519 签名/信任库已做（无吊销/过期/轮换、无 Authenticode、无密钥管理 UI；旧 unsigned 包仍兼容）；fs 出站 TCP 已按 manifest `[permissions] sockets` 强制（P4.5-d；无运行时授权提示/撤销）；HTTP/UDP、`network`、`edit_fields` 与文件系统 `read_paths`/`write_paths` 权限仍未实现/未强制；**设置页 `.lfp` 安装真机（文件选择器/toast）尚未手动验证**（单测 16 + CLI 端到端通过）。
5. **开发体验**：无文件监听（`noh plugin dev` 后 content 列/F3 在下次使用拾取重建；WASM fs 根需设置保存或重启）；`pack` 未做确定性构建/版本校验；模板只有 Rust；设置页对 viewer/fs 只显示 `已加载 0 个字段`（没有专门的 detect/root 详情）。
6. **布局遗留**：窄窗口下基础列占满宽度，插件列被挤出视口（既有列宽布局行为，非 WASM 特有）。
7. **分发/已安装管理（P5-a-2 后剩余）**：P5-a-2 已支持本地/HTTPS `.lfp` 安装与更新（系统 `curl`，仅 HTTPS，128 MiB/120 s；无代理/认证/自定义 CA/重试/可调上限；记录 `source` = 请求 URL 而非最终跳转）、手动 `update --check`（不写盘、只报版本）、`repositories.toml`/`index.toml` 仓库与 `repo add/list/remove/refresh`/`search`/`install --repo`。仍缺：索引缓存、索引签名/信任（`sha256` 仅一致性检查）、GitHub release/仓库发现、semver 范围/预发布、降级、多仓库回退、后台自动更新/通知、版本固定/渠道；`--check` 不显示签名状态且不使用索引 `sha256`；Settings 无仓库/检查/更新管理 UI；更新不做权限差异比较/重新同意；只保留一个回滚点（`<id>.prev`），`rollback` 单向并消耗回滚点、不能多级回滚，前滚需重新 `update --from`；`list` 显示安装/更新/回滚时记录的信任状态，之后 `trust/untrust` 不更新旧记录；CLI 不感知运行中的 app，卸载/更新/回滚后需重启或保存设置清缓存宿主/根；Settings 没有 `list/update/rollback/uninstall` 管理 UI（只写登记表；其“移除”仅删 `[[wasm]]`，目录/登记留存为 `unregistered managed`，需 CLI uninstall）；`plugins.toml`、登记表、目录不是单一事务：Settings 在目录+登记写成功而 `plugins.toml` 保存失败时会留下 `unregistered managed`（可 uninstall），CLI `install` 在 `[[wasm]]` 已写后登记表写失败会退出 1 并提示元数据未记录（可能需重试/清理）。本轮 P5-a-2 未重建 release（真实 app 仍为 pid 25412 / sha256 `2cc69453efd9…`）。

## 7. 后续可选顺序（非最小闭环）

1. fs/网络增量：`wasi:http` 与 UDP、入站监听、域名通配/DNS 重解析策略；真实 SFTP 等网络插件验收与权限授权 UI；`set_attrs`/`set_times`/`execute(Properties)` UI；隐藏源标签刷新；进度对话框/中途取消真机回归。
2. viewer 增量：`quick_view`/内建预览面板接 WASM、F3 `search`、paged 缩放与搜索、table 真实 guest 用例；fs/viewer 设置条目详情。
3. content 增量：`set`/edit_fields、fulltext、detect 过滤；权限模型（`edit_fields`/`read_paths`/`write_paths`）与同意/撤销流程；`.lfp` 设置页安装真机回归；签名密钥轮换/吊销策略。
4. 分发/已安装管理增量：索引缓存与签名/信任、增量/镜像/多仓库回退、GitHub release 发现、semver 范围与预发布、后台自动更新/通知、版本固定、`update --check` 的签名状态展示；更新权限差异提示；多回滚点/前滚/多版本并存；`list` 实时信任或重新校验；Settings 的仓库/URL/检查/purge UI（本地 `.lfp` 更新/回滚/卸载/元数据已在 P5-a-3 提供）；事务化安装与 `unregistered managed` 收敛；CLI/库生命周期逻辑 DRY。
5. 发布工程：确定性打包、Windows 签名、清理 `target/verify` 临时产物（已在 `.gitignore` 之外本地保留作证据，不入库）。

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

## 10. P4.5-d / P5-a-1 / P5-a-2 验收（2026-12-22）

### 10.1 P4.5-d WASI sockets + `[permissions] sockets`

- **交付**：fs world 增加 9 个 WASI 导入（io/error、io/poll、io/streams、clocks/monotonic-clock、sockets/network、sockets/instance-network、sockets/tcp、sockets/tcp-create-socket、sockets/ip-name-lookup，均 `@0.2.0`），新增并同步 `wit/deps/{clocks,sockets}.wit`；`PluginManifest.permissions`（`Permissions { sockets: Vec<SocketRule> }`）在加载时校验 `host:port` 规则；`WasmFsPlugin::open` 解析主机名快照并按规则设置 wasmtime-wasi 的 `socket_addr_check`/`allow_tcp`/`allow_udp`/`allow_ip_name_lookup`；仅放行到允许的已解析 IP:port 的 `TcpConnect` 与未绑定 socket 的隐式 port-0 bind，显式 bind/listen/accept/UDP 均拒；HTTP 未链接、UDP 接口未导入；`test-fs` 新增 `sockets` 行。规则语法、通配域名拒绝、解析/匹配与限制见设计文档 §10 P4.5-d 与 SDK 指南 §8。
- **测试证据**：`cargo test -p nohrs-plugin-host` **76 passed** = 29 unit（`sockets.rs` 11 + `manifest.rs` sockets 校验 2 + 既有 16）+ 12 content + 8 fs + **11 socket_perms** + 1 viewer_paged + 1 viewer_plugin + 13 watchdog + 1 doctest（`target/verify/p4-net-all-tests.log`；`socket_perms` 单跑 `target/verify/p4-net-sockettest.log`）。`socket_perms` 以 `socket_guest.wasm` 配对真实本机 `TcpListener`：精确地址放行并收到 `ping` 回复、`127.0.0.1:*` 任意端口放行、`*:<port>` 任意地址放行、具体主机名在 open 时解析后放行 loopback IP、主机名规则下 guest 自行 DNS 解析并连接、IP 规则下 guest 用名字连接、无规则/空列表拒绝且 listener 未被触达、错端口/错主机拒绝、即便允许连接时 bind/listen 仍拒。`cargo test -p nohrs-cli --lib --test plugin_wasm --test plugin_package --test plugin_dist` → **119 + 9 + 5 + 14**；`nohrs-plugin-package` 38；`nohrs-pages settings::plugins` 16；`clippy -p nohrs-plugin-host --all-targets -- -D warnings`、`clippy -p nohrs-cli --lib --tests -- -D warnings`、`fmt --check` 干净（`p4-net-cli-check.log`、`p4-net-clippy.log`、`p4-net-scaffold-check.log`）。
- **限制**：仅 fs 出站 TCP 白名单；无入站/监听、UDP、HTTP、Unix socket；不支持 `*.example.com` 域名通配（manifest 加载即拒）；主机名只在 `open` 解析一次（DNS 变化需重开）；WASI 名字解析不做主机过滤；无运行时改规则或授权/撤销 UI。应用内没有实测的网络 fs 插件。
- **release/真机验收**：同 P5-a-1 的 release（sha256 `2cc69453efd9…`，pid 25412；备份 `.bak-p45d`）：真实 app 打开 `Sample FS`（无 sockets 规则→默认拒绝网络）列表正常（`p45d-release-samplefs.png`），既有 fs 插件不受影响；真实 app 内网络 fs（SFTP 等）连接与拒绝 UI 未实测——由 `socket_perms.rs` 11 项本地 TcpListener 测试 + `socket_guest.wasm` 夹具覆盖。

### 10.2 P5-a-1 已安装登记 + `list/uninstall/update/rollback`

- **交付**：`nohrs-plugin-package::installed`（`installed.toml` v1、`InstalledRegistry`、`PreviousInstall`、`InstalledSignature`、原子保存、fail-closed 读取、`backup_dir`/`sha256_file`/`describe_recorded_signature`）；CLI `noh plugin list`、`uninstall [--purge]`、`update [--from] [--require-signature] [--trusted-key]...`、`rollback`；`install` 记录元数据并新增 `recorded  <id> in <registry>`；Settings `.lfp` 安装经 `install_managed_package` 写 `settings:<绝对路径>` 记录，并先校验登记表。命令输出、退出码、回滚/恢复与边界见 [cli.md](./cli.md) §8.12–§8.13 及设计文档 §10 P5-a-1。
- **测试证据（P5-a-1 当时）**：`cargo test -p nohrs-plugin-package` **38 passed**（27 unit 含 `installed.rs` 8 项 + 11 integration）；`cargo test -p nohrs-cli --lib --test plugin_wasm --test plugin_package --test plugin_dist` → **119 lib + 9 + 5 + 14 plugin_dist**；`plugin_dist` 14 项真实 `noh` 子进程端到端覆盖 list/install 元数据、签名 install→update→rollback 信任字段恢复、等/旧/错 id/篡改/坏版本/`--require-signature` 拒绝且零改动、记录来源更新与非 HTTPS URL 拒绝（HTTPS/仓库见 §10.3）、多次 update 仅保留紧邻上一版为唯一备份、uninstall 保留或 purge `data/<id>`(含 KV)/`cache/<id>` 与备份清理、`unregistered managed`、拒绝 dev/未托管、损坏登记表被五命令一致拒绝、rollback 校验 previous/备份、`--install-dir`/`--plugins-file`/`--config-dir`、help 开关（P5-a-2 已更新为 `--check`/`[ID]`）；`nohrs-pages --lib -- settings::plugins` **16 passed**（含 Settings 安装记录 `settings:` 来源、签名/指纹/signer、重复安装不重复登记、坏登记表在解包前拒绝且无 staging 残留）。`clippy -p nohrs-plugin-package --all-targets -- -D warnings`、`clippy -p nohrs-cli --lib --tests -- -D warnings`、`clippy -p nohrs-pages --lib -- -D warnings`、`fmt --check` 干净；`plugin_dist` 端到端产物在 `target/verify/p5-dist-*`/`p5a1-e2e/`。P5-a-2 后最新基线见 §5/§10.3（package 49+1 ignored+11；CLI 120+9+5+14+14）。
- **限制**：无后台自动更新/通知、无版本固定（P5-a-2 已补 URL/仓库下载与手动 `update --check`，见 §10.3）；更新不比较权限；仅一个回滚点且 rollback 单向（前滚需 `update --from`）；`list` 显示记录的信任快照而非实时信任库；CLI 不感知运行中的 app（缓存宿主/根需重启或保存设置）；Settings 管理 UI 见 P5-a-3（元数据/本地 `.lfp` 更新/回滚/卸载；无 URL/仓库/--check/purge UI）。
- **release/真机验收**：与 P4.5-d 同一次 release：`cargo build -p nohrs --bin LumaFiles --release` **1m13s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p45d`；sha256 `2cc69453efd9…` 一致；真实 `plugins.toml` 未变；pid **25412** 运行正常，`Sample FS` 列表正常：`p45d-release-samplefs.png`）。CLI 端到端（scratch，`target/verify/p5a1-cli.out`）：pack v1/v2 → install v1（`recorded … in …/installed.toml`）→ `list`（managed/0.1.0/source/sha `87b16cb3…`/checksums-only）→ `update --from v2`（`updated 0.1.0 -> 0.2.0`、`backup …linecount.prev`；list 0.2.0/sha `d7603366…`/`previous 0.1.0`）→ `rollback`（`rolled back 0.2.0 -> 0.1.0`，list 回 v1）→ `uninstall --purge`（`removed …`、`unregistered …`、`purged data/cache …`，list `count 0 / plugins (none)`）。**真机未做**：Settings 在真实 profile 安装（由 settings 16 单测含托管记录 + CLI e2e 覆盖）；真实 app 内更新/卸载后的重启行为（CLI 不感知运行中 app，文档注明）。

### 10.3 P5-a-2 HTTPS URL 安装/更新、`update --check`、仓库索引/搜索（2026-12-22）

- **交付**：`nohrs-plugin-package::fetch`（`validate_https_url` 仅绝对 HTTPS；`SystemCurl`/`CurlRunner` + 固定 curl 参数；默认 128 MiB / 120 s；`TempDownload` 临时目录用完即删；`NOHRS_CURL` 覆盖；无新依赖）与 `nohrs-plugin-package::repository`（`repositories.toml`、`index.toml` v1、`RepositoryIndex`/`RepositoryEntry`/`LoadedRepository`/`ResolvedLocation`、URL 解析、可选 `sha256` 一致性检查、无缓存）；CLI `install` 支持本地/HTTPS URL/`--repo`，`update` 支持记录 URL/`--from URL`/`--check`，新增 `repo add/list/remove/refresh` 与 `search`。规格/输出/退出码/限制见 [cli.md](./cli.md) §8.8/§8.13/§8.14 与设计文档 §10 P5-a-2。
- **测试证据**：
  - `cargo test -p nohrs-plugin-package` → **49 passed + 1 ignored**（`fetch.rs` 12 项 + 手动真实 HTTPS 1 项 ignored、`repository.rs` 10 项 + 既有 27），另有 11 integration passed（`p5a2-package-test.out`）；手动 `cargo test -p nohrs-plugin-package real_https_download_smoke -- --ignored` → **1 passed**（`p5a2-real-https.out`，经真实系统 curl/TLS 下载公开 HTTPS 文本）。
  - `cargo test -p nohrs-cli --lib --test plugin_wasm --test plugin_package --test plugin_dist --test plugin_remote` → **120 lib + 9 plugin_wasm + 5 plugin_package + 14 plugin_dist + 14 plugin_remote**（`p5a2-cli-test.out`）。`plugin_remote` 全部 14 项用本地 HTTPS 替身 + `NOHRS_CURL` 假 curl shim（不依赖公网）：非 HTTPS/畸形 URL 在 curl 前拒绝且零写入；HTTPS 安装下载/校验/记录 URL source；篡改/404/缺 curl 拒绝且无残留；远端签名与 `--require-signature`/`--trusted-key`；更新跟随记录 URL、`--from` URL/本地、`source`/`previous` 保留、等/旧版本；`--check` 全量/单个/本地/URL/`--from`/签名要求/失败/空登记表/不写盘/无临时残留；`repo add/list/remove` 名称/来源校验与原子写、坏列表拒绝；`refresh`/`search` 过滤、`--repo`、每仓错误与退出码；本地与 HTTPS 索引安装、索引 `sha256` 匹配/不匹配/缺失 warning、`--repo` 拒绝路径/URL；`repo refresh`/`search` 不写配置等。
  - `target/verify/p5a2-cli.out`：本地仓库端到端（scratch）transcript——`repo list`（空）→ `repo add`（重复拒否）→ `repo list` → `repo refresh`（2 entries）→ `search`（全部/`hex bytes`/无匹配）→ `install linecount --repo`（`repo`/`entry`/`sha256 … matches repository index` → 正常安装）与 `install hexdump --repo`（无 sha 的 warning）→ `list` → `update --check`（全量 up to date；放入 v0.3.0 后 `linecount 0.2.0 -> 0.3.0  update available`）→ `update linecount`（从记录 source 更新到 0.3.0）→ `update --check linecount` → `list` → `repo remove` → `repo list` → 无仓库 `search` 拒绝；末尾确认临时目录无残留。
  - `clippy -p nohrs-plugin-package --all-targets -- -D warnings`、`clippy -p nohrs-cli --lib --tests -- -D warnings` 干净；`cargo fmt --all -- --check` 干净（`p5a2-clippy-package.out`、`p5a2-clippy-cli.out`、`p5a2-fmt.out`）。其余既有基线（host 76、pages 相关测试）未受本轮 CLI/package 改动影响，§5 保留最新数字。
- **限制**：系统 `curl` 必需（无 curl 则拒绝并提示；`NOHRS_CURL` 仅替换程序）；TLS/CA/重定向由 curl 负责，重定向仅 HTTPS；无代理/认证/自定义 CA/重试/可调时长与大小（固定 128 MiB/120 s）；记录 `source` 是请求 URL，不是最终跳转地址；索引无缓存、每次重新抓取；索引不签名/不受信任（`sha256` 仅一致性检查，包的 checksums/签名仍校验）；无 GitHub release 发现、`user/repo`/git clone/zip 安装；无 semver 范围/预发布解析、无降级、无多仓库回退、无后台自动更新/通知；`update --check` 仅手动、只比较版本、不显示签名状态、不校验索引 `sha256`；Settings 无仓库/检查/更新 UI；**本轮未重建 release**——仅 CLI + `nohrs-plugin-package`，真实 app 仍为 pid **25412** / sha256 `2cc69453efd9…`（P4.5-d/P5-a-1 时的 release，无新真机验证）；公网 HTTPS 仅由 ignored 手动冒烟覆盖（已手动通过），套件内全部走本地 HTTPS 替身。

### 10.4 P5-a-3 Settings 管理 UI（已安装插件元数据 / 更新 / 回滚 / 卸载）

- **交付**：`nohrs-plugin-package::managed`（`compare_versions`/`same_location`/`check_inside_install_root`/`verify_rollback_backup`/`update_installed`/`rollback_installed`/`remove_managed_dirs` 等共享生命周期）；`settings/plugins.rs` 托管卡片：版本/来源/签名/上一版本元数据；`更新…`（本地 `.lfp` 选择器，验签+版本要求，staging/`.prev`/回滚写登记）、`回滚`（仅备份有效时）、`卸载`（两击确认，事务化，保留 data/cache）；未托管/未登记残留/损坏登记表展示；操作串行化、成功后 `wasm_content::invalidate()`/`wfx::invalidate_roots()`/`refresh_windows()`。+20 i18n key（1243 keys × 9 语言，`docs/i18n.md` 重生成）。
- **测试证据**：package 55 passed + 1 ignored + 11 integration；pages `settings::plugins` 22 passed（16 原 + 6 新）；CLI `120 + 14 + 5 + 14 + 9` 全部通过（CLI 未改）；core i18n 9；clippy package all-targets / CLI lib+tests / pages lib 干净；fmt 干净。
- **真机（便携 debug profile，隔离于真实 profile；app 已停止）**：`p5a3-04-plugins-wasm.png` 显示托管 `linecount 2.0.0` 的 `版本/来源/受信任的签名 BoBO（46e545dd00b1808e）/上一版本 1.0.0` 与 `更新…`/`回滚`/`卸载` 按钮；点击 `回滚` → `p5a3-05-after-rollback.png` 显示 `版本 1.0.0`、无 previous/无回滚按钮；CLI `list` 同步为 `1.0.0 enabled managed`、`.prev` 已移除。**未在真机完成**：`卸载` 两击确认/执行（`p5a3-06-confirm-uninstall.png` 显示点击未进入确认态，未继续）与 `更新…` 文件选择器（由 6 项 settings 新测试与 CLI 端到端覆盖）；真实 profile 的 `.lfp` 安装仍待验证。
- **限制**：Settings 无 URL/仓库/`--check`/purge UI；回滚就绪在页面加载/操作后计算（外部删除 `.prev` 需点击时报错）；CLI `package.rs` 与新 `managed.rs` 逻辑暂并存。**release/真机（P5-a-3 补充）**：`cargo build -p nohrs --bin LumaFiles --release` **1m12s** → 部署 `D:\SoftDir\Luma`（备份 `.bak-p5a3`；sha256 `ca870754e0d1…` 一致；真实 app pid **2580** 运行正常）；便携 release 克隆（`target/verify/p5a3-ui`，已停）→ 设置 → 插件显示 `linecount 1.0.0` 托管元数据（版本/来源/受信任签名 BoBO 46e545dd00b1808e）与 `更新…`/`卸载`、`安装插件包 (.lfp)…` 按钮（`p5a3-release-02-plugins.png`）；自动点击安装按钮未弹出文件选择器（未安装；真实 profile 未动），`卸载` 两击与 `更新…` 选择器未真机走通（由 22 settings 单测 + CLI e2e 覆盖）。

## 11. P5-b 评估：TS/Python 模板与临时面板（2026-12-22，仅评估）

- **环境探测**：Python 3.12.10、Node v24.14.0、npm 11.15.0 已装；`componentize-py`、`jco`、`componentize-js`、`cargo-component`、`wasm-tools` 均未安装。
- **可用包（查询结果）**：`componentize-py 0.26.0`（PyPI）；`@bytecodealliance/jco 1.44.0`（解包 ~0.86 MB）；`@bytecodealliance/componentize-js 0.25.1`（解包 ~**77.7 MB**）。
- **TS 模板（P5-b-1，建议先做）**：Node/npm 已具备；`noh plugin new --lang ts` 生成 `package.json`/`tsconfig`/`src`，`build` 调 `componentize-js`/`jco` 并把组件复制到 `dist/<id>.wasm`；WIT 共享与 Rust 模板一致；宿主/WIT 无需改动；中等工作量（脚手架 + 构建探测 + 夹具/CI）。需评估 78 MB 开发依赖与锁文件体积。
- **Python 模板（P5-b-2）**：`pip install componentize-py` 可用；`new --lang python` 生成 Python 源码与构建脚本；需逐项验证 Python guest 对 WIT 资源（`blob`/`writable-blob`/`progress`）、streams 与 `with:` 映射的绑定生成；中等偏上工作量；watchdog/权限边界同样适用。
- **临时面板类（P5-b-3，独立大切片）**：WIT 目前无 compare/search 运算符、`FsLinksToLocalFiles`/`FsGetLocalName`；`use_in = quick_view` 已解析但应用无 quick-view 面板/内嵌 WASM viewer 渲染（现有 F3 在独立窗口）；拖出资源管理器需临时下载+本地拖放协调。需先做 WIT 扩展与 UI/安全设计，预计多个迭代。**未在本次实现**。
- **建议顺序**：P5-b-1 TS 模板 → P5-b-2 Python 模板 → P5-b-3 临时面板/拖出；三者均不改变宿主/WIT 安全边界（不新增网络/权限）。本轮仅评估，未新增模板代码。

## 12. P4.5 + P5-a 总验收（2026-12-22）

**结论：P4.5（看门狗 / `.lfp` 完整性签名 / 传输进度取消 / sockets 权限）与 P5-a（本地+HTTPS 安装、仓库索引/搜索、check、update、rollback、uninstall、Settings 管理 UI）已交付并验收；TS/Python 模板与临时面板完成评估（§11），实现留待 P5-b。** 真实 release app 运行最新构建（pid 2580，sha256 `ca870754e0d1…`，备份 `.bak-p5a3`）。

| 交付 | 关键证据 |
|---|---|
| 看门狗（epoch，默认 10s，pause 不扣预算，poison 快速失败/重开） | host `tests/watchdog.rs` 13；三宿主循环夹具 `hang*.wasm`；host 76 tests；CLI `noh plugin test` 对 hang 10s 超时 exit 1（`p4-watchdog-cli.out`） |
| `.lfp` 校验 + Ed25519 签名 + 信任库 + 安装提示 | package 55+11；CLI plugin_package 5 / plugin_remote 14；CLI 实测篡改拒绝且旧版完好（`p4lfp-cli.out`）；Settings 22（签名/篡改/元数据/动作） |
| sockets + `[permissions] sockets` 白名单 | `socket_perms.rs` 11（真实 TcpListener 放行/拒绝/bind/listen）；`socket_guest.wasm`；host 76 |
| 传输字节进度 + 中途暂停/取消 | host fs 8（含 300ms 预算下暂停 900ms 恢复/取消）；wfx 23（24 MiB 上传跨线程暂停/取消）；CLI 2 MiB 往返 129 reports（`p45c` 日志） |
| 安装登记 + list/uninstall/update/rollback | package `installed.rs`（55 unit 含）；CLI `plugin_dist` 14；CLI e2e `p5a1-cli.out`/`p5a2-cli.out` |
| HTTPS URL / 仓库 / search / `--check` | package `fetch.rs`/`repository.rs`；CLI `plugin_remote` 14（fake curl shim 全流程）；手动 real-HTTPS smoke 通过（ignored）；`p5a2-cli.out` |
| Settings 管理 UI（元数据/更新…/回滚/卸载） | pages `settings::plugins` 22；便携 profile 真机：`p5a3-04-plugins-wasm.png`（元数据+按钮）、`p5a3-05-after-rollback.png`（回滚 2.0.0→1.0.0，CLI 同步）、release `p5a3-release-02-plugins.png`；i18n 1243 keys × 9 |
| 文档/提交 | 设计 §10 P4.5-a…d / P5-a-1…3 / P5-b 评估；本文 §1–§12；cli.md §8.5–§8.14；SDK/plugin-permissions/plugin-distribution 更新；提交链至 `5482b98`（最终验收提交见 `git log -1`） |

**明确未做（后续可选，不影响本轮验收）**：HTTP outgoing（`wasmtime-wasi-http`）与 UDP/监听；`set_attrs`/`set_times`/`execute(Properties)` 的 UI 入口；Settings `.lfp`/更新/卸载的**真实交互**真机验证（自动化中文件选择器未弹出、卸载两击未走通；由测试+CLI e2e 覆盖；安装/更新/卸载/回滚逻辑本身有测试）；真实 profile `.lfp` 安装回归；CLI `package.rs` 与 `managed.rs` DRY；P5-b TS/Python 模板与临时面板的**实现**（仅评估）；`.lfp` 设置安装 toast 截图。以上均已记入 §6/§11/设计 §10。
