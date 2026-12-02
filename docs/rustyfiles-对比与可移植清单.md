# RustyFiles 对比与可移植清单

对象：`D:\BoBO\prime-files\cankao\rustyfiles-main.zip`（workspace 版本 1.0.4，MIT）。为便于跟进，已解包到
`.test-localapp\rusty-ref\rustyfiles-main\`（工作区临时目录，未入库）。

结论先说：RustyFiles 是一套 GPUI 写的「资源管理器替代 + 小型 Windows shell」，规模约为我们的两倍
（Rust 约 28 万行 vs 我们约 14 万行；测试约 4700 个 vs 我们约 1260 个）。真正值得搬的是**文件操作引擎、
撤销/重做、归档内核、索引持久化、属性列、规则整理器、发布与本地化管线**这些「纯逻辑/Windows 内核」
部分；界面层不要整套搬——他们用的是发布版 `gpui-pre-windows` + `gpui-kit`，我们用的是 vendored
`gpui 0.2.2` + `gpui-component`，UI 代码无法直接移植。

## 1. 规模与结构

| | RustyFiles | 我们（LumaFiles/nohrs） |
|---|---|---|
| 语言/UI | Rust 2024 + GPUI（`gpui-pre-windows` fork，GPU/CPU 混合渲染）+ `gpui-kit` 0.9 | Rust + GPUI 0.2.2（vendored）+ `gpui-component` |
| Rust 规模 | 约 28 万行（rf-win 11.5 万、rf-app 11.9 万、rf-core 1.7 万、rustdecoder 2.9 万等） | 约 14.3 万行（nohrs-pages 9.0 万、core 2.2 万、services 1.1 万、indexer 0.6 万等） |
| 测试 | 约 4700 个 `#[test]`/`#[gpui::test]` | 约 1260 个 |
| 平台 | Windows 主、macOS beta（AppKit 原生）、Linux 计划中 | Windows |
| 语言 | 49 种（JSON 文件 + 脚本管线，土耳其语/英语为源） | 8 种（Rust 表 + 编译期校验） |
| 许可 | MIT | MIT |

crates 对照：

| 他们的 crate | 行数 | 作用 | 我们的对应 |
|---|--:|---|---|
| `rf-core` | 1.7 万 | 跨平台纯模型：location、history、entry、排序、批量改名、shelf、属性列、整理规则、回收站模型 | `nohrs-core`（配置/i18n/快捷键）+ `nohrs-models` |
| `rf-win` | 11.5 万 | Windows 集成与文件操作：copy/move、nameindex、USN、回收站、git、缩略图、shell 菜单、对话框、跳转列表、托盘、Dock | `nohrs-services` + `nohrs-indexer` + `nohrs-pages` 的 windows 部分 |
| `rf-app` | 11.9 万 | GPUI 界面、DirectLook、命令面板、设置、Speed test、Dock/桌面 | `nohrs-pages` + `nohrs-ui` |
| `rf-archive` | 0.5 万 | 归档浏览/解压/创建/编辑 | `pages/explorer/archive.rs` + `archive_ops.rs` |
| `rf-nearby` | 0.25 万 | Ferry（QUIC 局域网传输） | 无 |
| `rf-dialog` | 0.15 万 | 替换系统 Open/Save 对话框的 DLL | `file_dialog` + 跳转条（我们走辅助，不替换） |
| `rf-shellguard` | 1.0 万 | Dock 崩溃时恢复 Explorer 任务栏的看门狗 | 无（不需要，除非做 Dock） |
| `rf-player` / `rustdecoder` | 1.7 千 / 2.9 万 | DirectLook 播放器 / 自研视频解码（D3D11 Video） | 系统解码 + GPUI 预览 |

## 2. 对方明显更强、且值得搬的部分

> 每条都给出他们的实现位置、我们的现状与建议落点。"人日"是带 AI 协作的粗估。

### 2.1 文件操作引擎（最高优先）

- **他们**（`crates/rf-win/src/fastcopy.rs`，约 1.7k 行 + `rf-core/src/transfer.rs`）：
  - `CopyFile2` 并行复制，小文件按「分散到不同目标目录」调度（避免同目录锁竞争，官方数据 3400/s → 6500/s）；
  - 单卷移动直接 rename，跨卷先复制、**逐个校验通过后才删源**；
  - 覆盖时先写临时名、最后原子交换，取消/失败不会毁掉原文件；
  - 冲突一次性汇总成一张列表让用户选（替换/跳过/保留两者），目录自动合并；
  - 暂停、限速、字节级进度（`CopyFile2` 进度回调）；
  - **崩溃安全日志**：复制计划先落盘（sync），逐文件记录完成；下次启动 `interrupted()`/`resume()` 续做，跳过的文件还要重新校验；
  - 链接/权限/被占用等场景回退给 shell 引擎（可提权）。
- **我们**：`nohrs-services/src/fs/ops.rs`（13 万行）用 `CopyFileExW` 逐文件同步复制；`fs/transfer.rs` 只有取消和进度，无暂停/限速/校验/续做。
- **建议**：先加「批量任务层」而不动现有原子写语义：并行调度 + 冲突列表 + 暂停/限速；第二步再做 journal/恢复。约 5–10 人日。收益：千/万级小文件复制明显变快，大任务可暂停。

### 2.2 撤销/重做

- **他们**（`crates/rf-app/src/undo.rs`，186 行 + 各操作点记录）：记录 `Renamed / Created / Transferred(Copy|Move) / Recycled / Flattened / Organized`，最多 50 层；Ctrl+Z/Ctrl+Y；右键菜单显示「撤销：删除」这种带动作名的文案；反操作在后台通过 Status Center 执行。
- **我们**：回收站有列表/还原（`fs/trash.rs` + `TrashLedger`）、粘贴/替换有原子回滚，但**没有用户级 Ctrl+Z**（`shortcuts.rs` 里没有 Undo/Redo）。
- **建议**：新增 `nohrs-services/src/fs/undo.rs`（纯记录 + 反向执行），UI 绑定 Ctrl+Z/Y 并在右键菜单露出；与现有 trash ledger、`copy_move` 的返回路径接上即可。3–5 人日。注意别学他们的全局 `static` 栈——按窗口/应用状态持有。

### 2.3 归档：全格式纯 Rust 读取 + 可写

- **他们**（`rf-archive`，基于已发布 crate）：
  - RAR/ZIP/7z 读取用自研 `rarchive`（**crates.io 0.1.1，MIT，约 9500 行，RAR 比 UnRAR 快 4–16 倍**），7z 用 `sevenz-rust2`，ISO 用 `hadris-iso`/`hadris-udf`，另有 `zip`、`tar`、`flate2`、`zstd`、`lzma-rust2`；
  - 归档像文件夹一样浏览，**可在 ZIP/7z/tar 内增删改名**；支持带密码的 zip/7z/rar；
  - 创建 ZIP/7z/tar.zst 多线程。
- **我们**：`pages/explorer/archive.rs` 已把归档当地址浏览（`arc:` 前缀），但 zip 之外走外部 7-Zip/`tar.exe`（`preview_listing.rs`），**只读**；写入只有「压缩所选/解压」外部工具。
- **建议**：第一步把外部依赖换成纯 Rust：`rarchive` + `sevenz-rust2` + `hadris-iso/udf`（3–5 人日，去掉本机 7-Zip 依赖，RAR/ISO 更快）；第二步再评估归档内写操作（+5–10 人日）。

### 2.4 名称索引：持久化 + 内存布局

- **他们**（`rf-win/src/nameindex.rs` 73 KB + `usn.rs`）：SoA 布局 **9 字节/条**（父 id/名字 id/属性），名字表去重（480 万条里 49 万个不同名字）；并行构建；保存/加载索引文件；**USN 游标一并持久化**，重启只重扫 journal 说变过的目录（C 盘 0.2 s，而全走一遍 30 s）；对已删/隐藏父目录做命中过滤。
- **我们**（`crates/nohrs-indexer`，5.6k 行，MFT + USN、独立 Windows 服务、快照共享、32 B/条 + 两份名字）：已有等价的增量能力，**但重启要重读全量基线**（文档记载 189 万条约 3.25 s，首查要等快照）。
- **建议**：不要重写服务；只搬两点：(a) 把 USN 游标 + MFT 基线持久化，重启追赶而不是全量；(b) 名字表去重 + SoA 压缩内存（2–3 倍收益）。3–6 人日，覆盖我们 `docs/windows-filename-index.md` 里已列出的限制。

### 2.5 详情视图的任意属性列

- **他们**（`rf-core/src/propcols.rs` + `rf-win/src/propcols.rs`）：任意 Windows Shell 属性列（时长、EXIF、尺寸、作者……），类型化值用于排序/分组，按「文件大小+修改时间」缓存，只预取可视区，带列选择器与筛选。
- **我们**：详情视图固定 4 列（名称/类型/大小/修改时间，`explorer/view/listing/list.rs` + 列宽配置）。
- **建议**：独立特性，5–8 人日；对影音/图片用户价值大，也能顺带接上我们的 `git status` 列。

### 2.6 文件夹规则 / 整理器

- **他们**：`rf-core/organize/*`（规则/计划/安全/存储/摘要，约 100 KB 纯逻辑）+ `rf-win/organize.rs`（62 KB 执行）+ `rf-app/organizer`。规则 = 条件（名字/扩展名/类型/大小/年龄）+ 动作（移动/按模板移入子目录/改名/回收站）；手动运行先整页预览、Apply 才动；一次运行整体可撤销；自动运行默认关；安全约束写死在执行层（绝不永久删除、绝不覆盖、跳过正在写的文件、只回收站）。
- **我们**：无。
- **建议**：P2，10–15 人日，**依赖 2.2 撤销**；先做手动运行+预览，自动运行后置。这是 Power 用户粘性功能，不是日常刚需。

### 2.7 单实例交接的竞态

- **他们**（`rf-win/src/handover.rs`，53 KB）：记录一个真实 bug——第二次启动把路径塞给正在退出的第一个实例，导致「第一次双击只闪一下」或完全无反应；解法是双向管道（`q/ok/leaving/failed`）+ 与退出判定共享的 Gate + 第二实例等到前者退出后自己接管。
- **我们**（`pages/src/ipc.rs`）：TCP + token、请求/应答；转发后第二实例直接退出。是否踩同一个退出窗口的坑需要核对。
- **建议**：对照审一遍，1–2 人日，属于「先修 bug 再谈新功能」的性价比项。

### 2.8 DirectLook：预览进程隔离

- **他们**：`directlook.exe` 独立进程（`rf-app/src/bin/directlook.rs` + `look/*`），GPUI 单实例 + IPC 交接；重视频/崩溃不影响主程序；开启后可服务 Explorer/桌面（安装型功能）。
- **我们**：快速预览/视频解码与主进程同进程。
- **建议**：分两步：先把视频/大文件预览移入独立进程（5–10 人日，含 IPC 与生命周期）；再考虑「在其他程序里也能用」。风险中等，收益是可感知的稳定性。

### 2.9 值得搬的低成本 UI/Windows 小功能

| 功能 | 他们的实现 | 我们的现状 | 估计 |
|---|---|---|--:|
| 命令面板 Ctrl+Shift+P | `rf-app/src/command_palette.rs` 524 行 + `actions.rs` 271 行（每条命令有 id/图标/快捷键，统一分派） | 无；但 `shortcuts::ACTIONS` 已有全部命令元数据 | 1–2 人日 |
| 内置 Speed test | `rf-app/src/bench{, _view}.rs`（618/1067 行）+ `rf-win/bench.rs`，和 Explorer/Files 对比、可分享 | 只有 `docs/PERFORMANCE.md`（57 KB）与诊断存储 | 1–3 人日 |
| 帧耗时日志 | `RUSTYFILES_FRAME_LOG`、`RUSTYFILES_RENDERER` 等环境开关 | telemetry 有，但没有用户可见的帧统计 | 1 人日 |
| 主题文件 | `docs/themes/*.toml`（Solarized 示例）+ 主题加载 | 只有 accent/明暗 | 1–3 人日 |
| Shelf 暂存架 | `rf-core/src/shelf.rs`（2.3 KB）+ 侧栏面板 | `nohrs-services/src/fs/shelf.rs` + 窗口内独立位置（`\\暂存架`）：拖拽加入、右键菜单、打开全部/全部移除 | 2–3 人日 |
| 内置回收站视图 | `rf-core/recycle_bin.rs`（约 700 行）+ `rf-win/recycle.rs` | 窗口内独立位置（`\\回收站`）：列头排序、右键菜单、恢复/永久删除/清空 | 3–5 人日 |
| 任务栏进度条 | `rf-win/taskbar_progress.rs` | 无 | 0.5 人日 |
| 文件哈希（右键复制 MD5/SHA） | `rf-win/hash.rs` | 无 | 1–2 人日 |
| 分享面板 | `rf-win/share.rs`（Windows share sheet） | 无 | 1–2 人日 |
| 跳转列表 Jump Lists | `rf-win/jumplist.rs` + `docs/jumplists.md` | 无 | 2–3 人日 |
| 地址栏命令（cmd/powershell/code .） | `rf-core/addrcmd.rs` 19 KB（先当路径、再当程序、Run 式查找、无补全启动） | 地址栏只导航 | 2–3 人日 |
| 列视图（Miller columns） | `rf-app/folder_view` 内的 column 视图 | 只有 网格/列表/树/详情 | 5–8 人日 |
| 命名会话（保存标签+分屏） | 设置与欢迎页中的 sessions | 只有 `restore_tabs` 的启动恢复 | 2–4 人日 |
| 标签拖出成新窗口 | 整套多窗口/会话迁移 | 无窗口 tear-out | 5–8 人日 |
| FTP 客户端 | `rf-win/ftp.rs` + 侧栏 | 无（有 SMB 网络位置） | 5–10 人日 |
| 属性页（自有「属性」） | `rf-app/properties_view.rs` 100 KB | 用 Shell 属性对话框（已实现） | 2–4 人日（暂不急） |

### 2.10 工程/发布/质量

- **发布**（`\.github/workflows/release.yml`）：Velopack 打包 Setup.exe / portable zip / delta 更新包 / ARM64 独立通道 / beta 预发布单次切换；另有 `virustotal.yml`（每个 release 自动扫描）、`packaging/winget` 清单、Scoop bucket、`scripts/install.ps1`。
  **我们**：Inno Setup + GitHub Release（`.github/workflows/release.yml`）。
  **建议**：先加 portable zip、ARM64 构建、beta（`-beta` tag 标 prerelease）、VirusTotal 扫描 4 项（3–5 人日）；Velopack 迁移另评估（1–2 周，收益是增量更新/静默安装）。
- **测试制度**：他们每个模块头写清「纯逻辑 / 阻塞（call from worker thread）/ 时间注入」；`SpeedMeter` 用假时间单测；索引器有内存布局断言；UI 用 `gpui::test` 做交互断言。我们已有类似断言（`nohrs-indexer` 的 32B/16B 断言），可把「时间注入 + 内存布局断言 + 模块阻塞契约」写成规范，并在 listing/copy 上补。持续投入，不单独排期。
- **i18n 管线**（`scripts/i18n_*.py` 5 个脚本 + `crates/rf-app/locales/*.json`）：
  - `_source.json` 每条 `{id, key, tr, en}`，id 是 FNV-1a 32；
  - `i18n_source.py` 从 Rust 代码/表同步源文本（只追加，不改历史 id），`i18n_check.py` 校验缺失/多余/空值/**占位符一致**，`i18n_merge.py` 合并，`i18n_todo.py` 列未翻译，`i18n_audit.py` 审校；
  - 49 种语言 + RTL 文本渲染。
  **我们**：Rust 表（pt/en/es + fr/de/it/ru/ja/zh），测试已强制唯一性/占位符/代码键覆盖。
  **建议**：先搬 `i18n_check` 的占位符/覆盖检查思路不难，真正扩语言需要把运行时改成 JSON 存储（5–10 人日）；随后可按他们的流程做机翻 + 人工审校。我们术语表更稳，不要直接引入他们未审校的机翻。
- **设计文档**：`docs/design/` 20 篇（`shell-gaps.md` 是一份「Explorer 有哪些、缺哪些」的差距清单，另有 folder-tree、preview-pane、property-columns、recycle-bin、icon-themes…）。
  **建议**：把 `shell-gaps.md` 的方法（按 Explorer 能力清单做差距表）搬进我们的 ROADMAP，1–2 人日；其余文档按需参考。

## 3. 我们比对方强 / 对方没有的（别全盘照抄）

- **拼音搜索**：他们完全没有；我们的 launcher/索引支持全拼+首字母（`nohrs-launcher/src/ranking.rs`、`nohrs-services/src/search/indexer.rs` 的 pinyin）。
- **索引器作为独立 Windows 服务**：多用户、权限、常驻稳定；他们是进程内索引（配置简单，但要求 app 常驻/后台运行）。
- **双栏垂直标签 + 可配置右键菜单**：刚按我们的交互定稿，比他们的菜单更符合我们的用户约定。
- **QuickLaunch M1–M4 + launcher 文档**：我们的启动器有验收报告、排名与拼音；他们 quick_search 胜在 Windows 设置页/浏览器书签/网页搜索入口，可选择性补。
- **Space map / 容量视图**、**PERFORMANCE.md 与内存优化文档**：体系化程度高于对方 README 里的一段基准。
- **插件 SDK 文档体系**（LumaPlugin 设计与边界、权限、分发）：他们只有 `addons.json` + 外链安装（HyperDownload）。
- **CLI（nohrs-cli）与 external-api**：他们没有命令行入口。
- **默认文件管理器 + Open/Save 对话框跳转条**：我们走「辅助」路线更安全；他们直接换 DLL，激进但风险高（卸载残留/被杀软删文件的说明都写了）。
- **代码组织**：他们的单文件巨大（`folder_view.rs` 392 KB、`workspace.rs` 339 KB）；我们的模块划分反而更稳；只学他们「一个 Windows 关注点一个模块」的粒度（他们 rf-win 根目录约 110 个聚焦模块），别学巨型文件。

## 4. 不建议搬

- **Dock / 桌面 / 任务栏替换 / HyperGlass / 通知中心 / 控制中心 / DDC 亮度**：这是「小型 Windows shell」，十几万行、极高风险，和我们的产品定位不符。
- **rustdecoder 自研视频解码**：2.9 万行 + D3D11 Video + 硬件兼容矩阵；我们的用户场景用系统/FFmpeg 更务实。
- **自研 RAR 解码器**：直接依赖 `rarchive`（crates.io，MIT）即可。
- **macOS AppKit 端、HyperDownload 下载器**：独立产品线。
- **`gpui-pre-windows` 混合 GPU/CPU 渲染 fork**：除非我们在低端 GPU 上遇到硬伤；替换 GPUI 发行版的成本远大于收益。
- **49 语言未经审校的机翻**：宁可少而准。
- **全局 `static` 撤销栈、巨型单文件**：不要学。

## 5. 建议落地顺序

**第一批（2 周内，性价比最高）**
1. 撤销/重做（2.2）——直接复用现有 trash/原子操作，用户每天能用。
2. 命令面板（2.9）——`shortcuts::ACTIONS` 元数据现成。
3. 内置回收站视图（2.9）——trash 服务已有 list/restore。
4. 并行复制 + 暂停/限速（2.1 的第一步）。
5. 小件：任务栏进度、文件哈希、i18n 占位符检查脚本、ipc 交接审计（2.7）。

**第二批（1–2 个月）**
6. 归档纯 Rust 读取替换外部 7-Zip（2.3 第一步）+ 属性列（2.5）。
7. 索引持久化（2.4）。
8. Speed test 页（2.9）+ 发布加 portable/ARM64/beta/VirusTotal（2.10）。
9. 主题文件、Shelf、跳转列表、地址栏命令。

**第三批（战略级，按需求启动）**
10. 归档内编辑、规则整理器、DirectLook 独立进程、Velopack、i18n JSON 迁移、列视图、标签拖出窗口。

## 6. 证据索引

- 他们的关键实现：`crates/rf-win/src/{fastcopy,nameindex,usn,handover,organize,recycle,propcols,jumplist,hash,taskbar_progress,share,ftp,runcmd,fileops}.rs`、`crates/rf-core/src/{addrcmd,shelf,propcols,recycle_bin,transfer}.rs` + `crates/rf-core/src/organize/*`、`crates/rf-app/src/{undo,command_palette,bench,bench_view,status_center}.rs`、`crates/rf-archive/*`、`scripts/i18n_*.py`、`.github/workflows/{ci,release,virustotal}.yml`、`docs/design/*.md`。
- 我们的对应：`crates/nohrs-services/src/fs/{ops,transfer,trash}.rs`、`crates/nohrs-indexer/**`、`crates/nohrs-pages/src/explorer/{archive,archive_ops,file_ops,commands}.rs`、`crates/nohrs-core/src/{shortcuts,i18n/*}.rs`、`crates/nohrs-pages/src/ipc.rs`、`docs/PERFORMANCE.md`、`docs/windows-filename-index.md`。
- 可直接依赖的 crate：`rarchive 0.1.1`（MIT，RAR/ZIP/7z）、`sevenz-rust2`、`hadris-iso`/`hadris-udf`、`zip`、`tar`、`flate2`、`zstd`、`lzma-rust2`。
- 移植许可：双方均 MIT；搬代码时在文件头注明来源，并保留版权声明即可。