# TC 插件兼容性记录

> 用途：记录每个真实 TC 插件在 LumaFiles 中的实测结果。设计文档 §15 要求每个阶段都对清单中对应类型的插件做测试，并把结果写在这里。
> 只记录 **64 位** 插件（ADR 0010，Q3）。
> 每次测试都要写明 LumaFiles 的提交哈希、桥接协议版本和插件版本。

## 填写说明

- **结果**：✅ 可用 / ⚠ 部分可用（写明缺什么） / ❌ 不可用（写明现象、日志片段） / — 未测
- **对照**：内容插件用 WDX Test 64 在 TC 环境下的输出对照；查看器和文件系统插件对照 TC 中的实际表现
- 需要特殊处理的插件，写进 `nohrs-tcbridge/src/quirks.rs`（按文件名和 SHA-256 匹配），并在“备注”里注明

## 内容插件（WDX，P1）

> 2026-12-19 实测（Windows，debug 构建，桥接协议版本 1，`noh plugin probe`，P0）。两个真实插件位于 `D:\WorkFlow\tools\TotalCMD\Plugins\WDX\`（DirSizeCalc 在 `DirSizeCalc\` 子目录，WinScriptsAdv 在 `WinScriptsAdv_wdx\` 子目录）。

| 插件 | 版本 | SHA-256（前 12 位） | 字段列表 | 快速 / 延迟 / 按需字段 | 列 | 批量重命名 | 搜索 | 修改值 | 结果 | LumaFiles 提交 | 备注 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| SVNdetails | | | | | | | | — | — | | |
| MSWord_WDX（<https://github.com/CoderX40/MSWord_WDX>） | | | | | | | | | — | | |
| MediaInfo WDX | | | | | | | | — | — | | |
| DirSizeCalc.wdx64 | 未读取/— | 未计算 | 8 个字段（大小/压缩大小/压缩率/目录数/文件数/空/含文件/含子目录） | 文件为即时；目录为 delayed→慢速重试 | — | — | — | — | ✅ 可加载、可取字段与值（P0 probe） | `62017d8` | 文件与目录取值、`--kill-bridge` 后重启（新 pid、字段数 8）均通过 |
| WinScriptsAdv.wdx64 | 未读取/— | 未计算 | 7 个字段（Created/Modified/Accessed/Encoding\Line Endings/Encoding/Line Endings/Signature） | 快速返回 delayed；慢速取值时桥接进程退出（0x0EEDFADE），三次后 disabled | — | — | — | — | ❌ 取值不可用（P0 未排查） | `62017d8` | 加载与字段枚举正常；每次慢速 ContentGetValue 均导致桥接进程退出（0x0EEDFADE，疑似插件未处理异常），3 次后自动禁用；未确认是否与测试文件或环境有关，留待 P1 排查 |

> P0 未接入列、批量重命名、搜索和修改值，这两行的对应列均为 `—`。

## 查看器插件（WLX，P2）

| 插件 | 版本 | SHA-256 | F3 窗口 | 预览面板 | 缩略图 | N / P 切换 | 搜索 | 复制 / 全选 | 深色模式 | 卡死隔离 | 结果 | LumaFiles 提交 | 备注 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| AKFont | | | | | | | | | | | — | | |
| wlx-edge-viewer 64 位（<https://github.com/rg-software/wlx-edge-viewer>） | | | | | | | | | | | — | | Chromium 内核 |
| wlx-multidoc-viewer（<https://github.com/rg-software/wlx-multidoc-viewer>） | | | | | | | | | | | — | | |
| TorrentLister_WLX（<https://github.com/mikinko/TorrentLister_WLX>） | | | | | | | | | | | — | | WebView2 |

### P2-a 实测（2026-12-20，`noh plugin view`，debug 构建）

本机 64 位 WLX 用 `noh plugin view <dll> --file <path> --seconds N` 逐个在桥接进程自己的顶层窗口（`LumaFiles — <文件名>`）里打开，再用桌面截屏核对；默认 show flags = `lcp_wraptext | lcp_fittowindow | lcp_fitlargeronly | lcp_center`（99）。输出与截图在 `target/verify/p2-*`（被 git 忽略的构建目录）。

| 插件 | 加载 | `ListLoadW` 窗口 | 关闭 | 备注 |
|---|---|---|---|---|
| `slister\slister.wlx64` | 32–35 ms | ✅ `vlister\doc\manual.pdf` 真实渲染：Sumatra 工具栏、页码 `1 (1 / 292)`、页面正文；截图 `p2-slister.png`，输出 `p2-slister.out` | ✅ `--seconds 1` 到期关闭；用户点 × 后 `IsWindow=false`、随后 `ViewerClose` 幂等成功、CLI 退出码 0、桥接进程消失 | detect 原样：`MULTIMEDIA& (EXT="PDF" \| EXT="DJVU" \| EXT="DJV"\| EXT="XPS" \| EXT="CBZ" \| EXT="CBR" )`。真实 F3 主路径成立 |
| `DirSizeCalc Charts\DirSizeCalcCharts.wlx64` | 33–39 ms | ✅ `D:\BoBO\InputFlow`（文件夹）：目录大小列表 + 条形图（`target 23,757,033,332` 红条等）；截图 `p2-dirsizecalc-charts.png`，输出 `p2-dirsizecalc-charts.out` | ✅ 同左 | 没有导出 detect（CLI 显示 `(none: every file)`）。**文件夹必须带尾 `\`**：传 `D:\BoBO\InputFlow` 时 `ListLoadW` 返回 NULL；`open_viewer_window` 现对目录自动补尾分隔符，之后不带的写法也能开 |
| `vlister\vlister.wlx64` | 42 ms | ⚠️ 未验证播放：对 `manual.pdf` 也返回了窗口（`noh plugin view` 直接调 `ListLoadW`，未先按 detect 过滤；TC 不会这样调）。本机没找到视频样本 | ✅ | detect 原样：`MULTIMEDIA & (EXT="AVI" \| EXT="MKV" \| EXT="MP4")`。真正视频播放与“按 detect 选插件”留给 P2-b |
| `TCFlashPlayer\FlashPlayer.wlx64` | 未测 | 未测（本机无 `.swf` 样本） | — | |
| `Imagine\Imagine.wlx`（32 位，负例） | 未起桥接 | 拒绝：`built for x86 (32-bit)`、`only 64-bit plugins can be loaded` | — | PE 检查在启动桥接前，退出码 1 |
| `DirSizeCalc\DirSizeCalc.wdx64`（内容插件，负例） | 桥接启动并加载后拒绝 | `the plugin is not a Total Commander viewer plugin: it does not export ListLoadW` | — | 按导出函数判定，退出码 1 |

> 当时尚未做（后续 P2-b / P2-c 已补，见下）：把窗口接到 LumaFiles 的 F3 / 菜单、`N` / `P` 切换、Esc 关闭、`lcp_darkmode` / `lcp_darkmodenative` 实测、按 detect 选插件、`ListLoadNextW` / `ListSearchTextW` / `ListSendCommand` 的对外接口（协议与窗口端当时尚未暴露）、`ListGetPreviewBitmapW` 缩略图、查看器卡死隔离实测。

### P2-b 实测（2026-12-20，F3，debug 构建，LumaFiles 主程序）

在 debug 版 LumaFiles 里用隔离的 `target\debug\userdata`（`plugins.toml` 预置 `[[viewer]]`：slister → vlister → dirsizecalccharts）和 `target\verify\f3`（`manual.pdf`、`sample.png`、`notes.txt`、子文件夹 `album`）实测。截图用 `PrintWindow`（`.test-localapp\shot.ps1`，窗口被遮挡时仍能读内容）与桌面区域截屏（`region-shot.ps1`）。

| 场景 | 结果 | 证据 |
|---|---|---|
| 不选中任何对象按 F3 | ✅ 不开任何窗口/桥接；窗口上方弹出通知 “请先选择要查看的文件或文件夹。” | `f3-noselect5.png` |
| 选中 `manual.pdf` 按 F3 | ✅ 按 detect 依次尝试：slister 的 `MULTIMEDIA& (EXT="PDF" \| …)` 匹配并 `ListLoadW` 成功 → 新桥接进程窗口 `LumaFiles — manual.pdf` 作为主窗口的 owner 居中显示，渲染 PDF 第 1/292 页；vlister / dirsizecalccharts 未被询问打开 | `f3-selected.png`（选中）、`f3-pdf-app.png`（查看器窗口） |
| 选中文件夹 `album` 按 F3 | ✅ slister/vlister 的 EXT 不匹配跳过；dirsizecalccharts 没有 detect（按“尝试所有文件”）→ `ListLoadW` 成功，窗口 `LumaFiles — album` 显示 `D:\…\f3\album` 与 `a.txt`(6 B)/`b.txt`(5 B) 的大小条形图；宿主自动补了目录尾 `\` | `f3-folder-app.png` |
| 选中 `sample.png` 按 F3 | ✅ slister/vlister 不匹配；dirsizecalccharts 按无 detect 被尝试，`ListLoadW` 返回 NULL → 回退内置预览：`LumaPreview.exe` 打开 `预览 - sample.png` 并显示图片；主窗口弹出警告通知说明查看器插件未能打开（与 TC 先试插件再回退内置查看器一致） | `f3-png-preview.png`（预览窗口）；通知在实测中出现（未单独截图） |
| 查看器窗口用 Alt+F4 关闭 | ✅ 窗口消失（`WM_CLOSE` → 线程调 `ListCloseWindow` → 销毁框架窗）；桥接保持会话待命；下一次 F3 关闭旧会话（旧桥接进程退出）并起新桥接；主程序退出时 Job Object 结束桥接（只剩用户 release 的内容插件桥接） | 进程/窗口检查（`region-shot` 报 `no app window for 32508`） |
| 设置 → 插件 | ✅ 出现 “查看器插件 (WLX)” 组：按 `plugins.toml` 顺序列出 slister / vlister / dirsizecalccharts，各有 停用/移除；下方有添加行（在折叠线下）。添加/停用/移除按钮的交互与配置文件写回沿用内容插件同款路径，配置编解码有单测；本次会话因用户正在使用桌面未继续用真实鼠标点击按钮验证 UI 交互 | `f3-settings.png` |
| **release 部署**（`D:\SoftDir\Luma\LumaFiles.exe` + `luma-tcbridge.exe`；旧 exe 与 `userdata\plugins.toml` 备份为 `.bak-p2b`；`plugins.toml` 写入 `[[content]] dirsizecalc` + `[[viewer]] slister / vlister / dirsizecalccharts`） | ✅ 以 `manual.pdf` 参数启动真实 release app，选中行即 `manual.pdf`（Size 等 WDX 列正常）；F3 → 新 `luma-tcbridge`（命令行含 `-slister-`）开出 `LumaFiles — manual.pdf`，页面 1/292 真实渲染，位置/大小与 debug 一致（1800×1181 @ 1020,491，owner=主窗口）。Alt+F4 关查看器后桥接保持待命；再次 F3：旧桥接退出、新桥接（pid 23272）重开窗口；再 Alt+F4 并 Ctrl+W 关掉测试标签页，app 回到用户原来的 `D:\BoBO\prime-files` 标签页并保持运行 | `p2b-release-pdf.png`、`p2b-release-main.png`、`p2b-release-restored.png` |

> detect 求值同时修正了一处理解：官方 `ListGetDetectString` 文档写明 `MULTIMEDIA` **恒为 TRUE**（只表示插件覆盖内置多媒体查看器），所以 `MULTIMEDIA & (EXT="PDF" | …)` 实际按 EXT 匹配；已同步设计文档 §4.1。`FORCE` 在自动选择 F3 插件时恒为假。
>
> 当时仍未做（P2 余项）：TC Lister 的框架菜单栏（文件/编辑/选项/插件/编码/帮助）、`1`–`7` 模式、`N`/`P`、Esc 关闭、空格/Backspace 切下一个文件、搜索/复制/全选/换行/适应窗口、`4` 回插件、手动 FORCE 切插件、`builtin_first` 设置、预览面板嵌入与缩略图、`detect` 对用户自定义字符串非法时设置页标红、`lcp_darkmode`/`lcp_darkmodenative` 的实测、查看器卡死隔离实测。P2-c 已补壳子/菜单/键盘/事件/卡死隔离（见下节）；`builtin_first`、缩略图/预览面板、非法 detect 标红、`lcp_darkmodenative` 仍是余项。

### P2-c 实测（2026-12-20，TC Lister 壳子 / 菜单 / 键盘 / 插件切换 / 窗口记忆 / 卡死隔离）

debug 版 LumaFiles（隔离 `target\debug\userdata`；`[[viewer]]` 顺序 slister → vlister → dirsizecalccharts；`target\verify\f3` 增加 `manual.pdf` 的副本 `manual2.pdf`）。窗口截图用 `region-shot.ps1`（桌面区域，含原生标题栏与菜单栏），CLI 的 `noh plugin view` 也用来先看壳子（英文默认菜单）。键用 `rawkey.ps1`（`keybd_event` 发 VK），菜单用 `click2.ps1` 真实鼠标点击；`SendKeys.SendWait` 模拟的键低级键盘钩子收不到，只用于给主窗口发 F3/^%1。

| 场景 | 结果 | 证据 |
|---|---|---|
| 壳子（CLI 默认英文 / 应用内中文） | ✅ 标题 `Lister - [D:\…\f3\manual.pdf]`；深色标题栏（`lcp_darkmode` 生效，DWM attr 20）；图标为 LumaFiles 图标；默认 900×620 逻辑 = 1350×930 物理，居中于主窗口（left=1245, top=615）；原生菜单栏 `文件 编辑 选项 插件 编码 帮助`（CLI：File/Edit/Options/Plugins/Encoding/Help）；隐藏创建→`ListLoadW` 成功后显示，无白闪 | `p2b-shell-region.png`、`p2b-shell-app.png`、`p2b-shell-print.png` |
| F3 打开文件夹 `album` | ✅ 壳子同款，标题 `Lister - [D:\…\f3\album\]`，DirSizeCalcCharts 内容正常 | `p2b-shell-folder.png` |
| `插件` 菜单（真实鼠标点开） | ✅ 弹出 `内部查看器（不使用插件）`、分隔线、`slister`、`vlister`（✓ 当前）、`dirsizecalccharts`；点 `slister` → 旧 vlister 桥接退出、新 slister 桥接起、PDF 重新显示 | `p2b-menu-plugins.png`、`p2b-menu-switched-slister.png`（`luma-tcbridge` 命令行 `-slister-`，新 pid） |
| `N` 下一个文件 | ✅ `manual.pdf` → `manual2.pdf`：桥接事件 `NextFile` → 宿主重开；新桥接进程、标题变为 `Lister - […\manual2.pdf]`，仍是 PDF 第 1/292 页 | `p2b-next-file.png`（新 pid 9352） |
| `P` 上一个文件 | ✅ `manual2.pdf` → `manual.pdf`：新桥接 28376，标题回到 manual.pdf | `rawkey VK_P` 与进程检查 |
| `4` 循环插件 | ✅ 当前 slister → 下一个启用插件 vlister：新桥接 31888（命令行 `-vlister-`）；vlister 被强制用于 PDF，只显示白/黑空窗（TC 的 `4` 也允许强制不合适的插件） | `p2b-cycle-vlister.png` |
| `Esc` 关闭 | ✅ 前台为本查看器时关闭窗口（`IsWindow=False`）；桥接进程保持待命；下一次 F3 关闭旧桥接并起新桥接 | `rawkey VK_ESCAPE`、进程检查 |
| 窗口位置/大小记忆（本次 app 会话） | ✅ 把查看器移到物理 `(1050,540)` 并缩为 `960×680` → `WM_CLOSE` 关窗 → 主窗口 F3 → 新桥接窗口正好 `left=1050 top=540 w=960 h=680`（`region-shot` 输出）；切换文件时延续同一 frame | `p2b-remembered-frame.png` |
| `1` 内置预览 | ✅ slister 查看器打开时按 `1` → slister 桥接退出，`LumaPreview.exe` 新进程（pid 5572）12:46:04 打开 `预览 - manual2.pdf` | 进程标题/启动时间；`UseBuiltin` 事件 |
| **卡死隔离**（挂起的 WLX） | ✅ 测试夹具 `tcbridge_fixture_wdx.dll` 新增 WLX 导出：`ListLoadW` 睡 120 秒（P2-d 起改为仅文件名含 `hang` 时睡；当次实测文件为 `manual2.pdf`）、`ListGetDetectString` 空串；临时 `plugins.toml` 只放它。12:44:20.3 F3 → 桥接 30176 卡在 `ListLoadW`；**12:44:22 主窗口 `Responding=True` 且 `PrintWindow` 截图成功**；8 秒超时（12:44:28）后看门狗只杀桥接（30176 消失）并回退：`LumaPreview.exe` pid 21300 打开 `预览 - manual2.pdf`；主窗口一直可用 | `p2b-hang-during2.png`（卡死期间主窗口）、`p2b-hang-after.png`（超时后主窗口仍响应）、进程起止时间 |
| **release 部署** | ✅ `target/release/LumaFiles.exe`（55,980,032 B）+ `luma-tcbridge.exe` 部署到 `D:\SoftDir\Luma`；旧 exe 与真实 `plugins.toml` / `config.toml` 备份为 `.bak-p2c`，真实 `userdata` 保留（`[[content]] dirsizecalc` + `[[viewer]] slister / vlister / dirsizecalccharts`）。以 `manual.pdf` 参数重启真实 app（pid 16512，`D:\SoftDir\Luma`，portable）：WDX `Size` 列正常；12:56:56 F3 → 新桥接 29540（命令行 `-slister-`）开出 1350×930 @ (1245,615) 的 `Lister - [D:\…\f3\manual.pdf]`：深色标题栏、图标、中文菜单栏、PDF 第 1/292 页渲染正常 | `p2c-release-before.png`（主窗口 + WDX 列）、`p2c-release-f3.png`（release 查看器壳子） |

**P2-c 未实测/未做**：`查找` 弹窗没有真实导出 `ListSearchTextW` 的 WLX 可测（本机 slister / vlister / DirSizeCalcCharts 都不导出它；菜单项按预期置灰，代码路径 `ListSearchTextW(lcs_findfirst)` 已接好）；`Ctrl+C` / `Ctrl+A` / `W` / `F` 只接了 `ListSendCommand` 与菜单勾选更新，未做剪贴板和换行/适应窗口的观感实测（slister 导出 `ListSendCommand`，vlister 导出 `ListLoadNextW` 但本实现 N/P 用重新 `ListLoadW` 打开，未接 `ListLoadNextW`）；`F2` 重新加载、`F1`/帮助关于框、浅色主题、窗口位置跨 app 重启持久化未实测；`builtin_first`、缩略图/预览面板嵌入、`lcp_darkmodenative`、编码菜单实际切换内置编码未做。

### P2-d 实测（2026-12-20，查看器缩略图 `ListGetPreviewBitmapW` + 预览面板“在查看器中打开 (F3)”按钮）

**协议 v4**：`Payload::Loaded` 增 `preview_bitmap: bool`（查看器是否导出 `ListGetPreviewBitmapW`；内容插件恒 `false`）；新增 `Request::ViewerThumbnail { file, width, height }` → `Payload::Thumbnail { width, height, bgra }`（顶向下 32 位 BGRA、标准 base64）；新增 `BridgeError::NoPreviewBitmap`（未导出）与 `NoThumbnail`（导出但此文件没图）。

**桥接**（`viewer.rs`）：`WlxPlugin` 探测 `ListGetPreviewBitmapW`；`ViewerReady { detect, preview_bitmap }` 随 `LoadViewer` 回传；查看器线程无需开窗即可处理 `ViewerThumbnail`（`contentbuf` = 文件前 8192 字节、`contentbuflen` 为实际长度；`HBITMAP` 经 `GetDIBits` 读成 32bpp 顶向下 BGRA、全 0 alpha 补 `0xFF`，随即 `DeleteObject`，base64 回传）。**宿主**：`TcViewerPlugin::preview_bitmap_supported()` / `thumbnail(file, width, height) -> Result<Option<TcThumbnail>>`；缩略图调用超时同样只 `kill_bridge`。

**页面**：新增 `explorer/viewer_thumb.rs`。`[[viewer]]` 启用插件按顺序：每个插件文件（按其 mtime 缓存）探测一次 `detect` 与是否导出缩略图函数；只有导出且 detect 匹配（`FORCE=false`，用户配置的 `detect` 优先）才开一个短命桥接取图（6 秒看门狗），成功的图经 `thumbnails::render_image` 进入既有缩略图管线。`thumbnails.rs` 的慢路径在 Shell `Mode::Generate` 无图后调用它（§9.3 顺序：自定义→Shell→查看器插件→类型图标）；因此预览面板、Quick Look（Space）与网格缩略图自动使用。预览面板的“(此文件无预览)”分支在选中文件时多一个 **`在查看器中打开 (F3)`** 按钮（新 i18n 键 9 语言，1187→1188），点击走 `view_in_viewer`（与 F3 同一路径）。测试夹具新增 `ListGetPreviewBitmapW`：按请求尺寸（≤96×64）生成蓝/橙棋盘 + 黄色边框 + 中心红块；`ListLoadW` 改为仅文件名含 `hang` 时睡 120 秒、否则返回 NULL。

| 场景 | 结果 | 证据 |
|---|---|---|
| 插件缩略图进入预览面板 | ✅ debug `plugins.toml` 追加 `zzthumb`（指向夹具）；新文件 `f3\plugin-thumb.xyz`（4 KB 二进制、无 Shell 缩略图）。启动选中它 → Space 快速查看：显示夹具 `ListGetPreviewBitmapW` 生成的蓝橙棋盘图（黄边、红心，约 140×93 显示）、文字“(此文件无预览)”与按钮 `在查看器中打开 (F3)`；桥接进程在取图后退出（无常驻进程） | `p2d-preview-quicklook.png` |
| 点按钮 `在查看器中打开 (F3)` | ✅ 真实鼠标点击（窗口坐标 470,736，按钮 hover 态）：F3 路径按序尝试查看器（slister/vlister detect 不匹配；charts/夹具不匹配或无窗口）→ 回退 `LumaPreview.exe` pid 24332，13:21:58 打开 `预览 - plugin-thumb.xyz`；Quick Look 保持打开 | `p2d-f3-button2.png`、进程标题/启动时间 |
| **release 部署** | ✅ `target/release/LumaFiles.exe`（56,022,528 B）+ `luma-tcbridge.exe`（1,090,048 B）部署到 `D:\SoftDir\Luma`；旧 exe/`plugins.toml`/`config.toml` 备份 `.bak-p2d`，真实 profile 保留原 3 个查看器（不含夹具）。以 `plugin-thumb.xyz` 参数重启真实 app（pid 29332）：Alt+Q 打开预览面板 → 显示类型图标、`(此文件无预览)` 与 `在查看器中打开 (F3)` 按钮（真实插件无缩略图导出，故为类型图标）；真实鼠标点击按钮 → `LumaPreview.exe` pid 21452，14:27:52 打开 `预览 - plugin-thumb.xyz`；主窗口 `Responding=True` | `p2d-release-preview.png`、`p2d-release-button.png`、进程标题/启动时间 |

**P2-d 未测/余项**：本机三个真实 WLX（slister / vlister / DirSizeCalcCharts）都不导出 `ListGetPreviewBitmapW`，缩略图只用夹具 WLX 实测；网格视图缩略图未单独截图（与预览共用同一 `thumbnails` 慢路径）；图标（`Kind::Icon`）不走插件缩略图；插件缩略图未做独立磁盘缓存/缓存键加插件 id+mtime（design §9.3 的磁盘缓存部分，目前沿用 `Thumbnails` 的内存槽与重试）；挂起在 `ListGetPreviewBitmapW` 的看门狗未单独注入实测（6 秒超时→`kill_bridge`，与已验证的 `ListLoadW` 同一路径）；真实 WebView2/Chromium WLX 仍未测。

## 文件系统插件（WFX，P3）

| 插件 | 版本 | SHA-256 | 列目录 | 下载 | 上传 | 插件内复制 / 移动 | 删除 / 新建 | 打开（三种结果） | 凭据 | 后台传输 | 结果 | LumaFiles 提交 | 备注 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| tc-plugins 64 位（<https://github.com/naderi/tc-plugins>） | | | | | | | | | | | — | | 本地类 |
| SFTP 类插件（待选） | | | | | | | | | | | — | | 网络类 |

### P3-a 实测（2026-12-20，WFX 桥接只读列目录 + CLI `noh plugin fs`）

**这一步的范围**：文件系统插件的桥接、宿主 API、配置表与命令行只读列目录（`FsInitW` → `FsSetDefaultParams` → `FsGetDefRootName` → `FsFindFirstW` / `FsFindNextW` / `FsFindClose`）。**还没有**接入主界面（侧边栏“插件”分组、`\\\根名\路径` 的 `cwd` 与浏览、图标、传输/删除/新建/`FsExecuteFile`/凭据、`FsContent*` 列）；这些是 P3-b 起的步骤。

**协议 v5**：`Request::LoadFs { dll, ini_name }` → `Payload::FsLoaded { root_name }`；`Request::FsList { path }` → `Payload::FsEntries(Vec<FsEntry>)`。`FsEntry { name, attributes, size, last_write: Option<u64> }`（`attributes` 为 `dwFileAttributes`，含 `FILE_ATTRIBUTE_DIRECTORY=0x10`；`size` 为高/低 32 位合成；`last_write` 为 Windows FILETIME 刻度）。错误新增 `NotAFileSystemPlugin`（缺 `FsInitW`/`FsFindFirstW`/`FsFindNextW`/`FsFindClose`）与 `FileSystemAnsiOnly`（只有 ANSI `FsInit`/`FsFindFirst`）。`path` 是插件自己的路径：根为 `\`，子目录 `\Sub`，**不含**根名（SDK 规定）。

**桥接**（`nohrs-tcbridge/src/fs_sdk.rs` 按官方 `fsplugin.h` 2.1 翻译，`fs.rs` 实现）：`FsDefaultParamStruct` 272 字节（接口 2.1 → high 2 / low 10）；`WIN32_FIND_DATAW` 592 字节（`cFileName` 偏移 44、`cAlternateFileName` 偏移 564，均有单测）。`FsPlugin::load` 用 `LoadLibraryExW` 加载 x64 DLL，导出探测：必须有 `FsInitW` + `FsFindFirstW` + `FsFindNextW` + `FsFindClose`；`FsInitW(0, progress, log, request)` 传入桥接回调（进度恒 0=继续、日志忽略、`tRequestProcW` 恒 FALSE=无界面可问，SQL/凭据类插件会因此失败而不是挂起）；随后 `FsSetDefaultParams`；`FsGetDefRootName` 读出根名（为空或未导出时用 DLL 主文件名，同 SDK）。`FsPlugin::list`：`FsFindFirstW` 返回 `INVALID_HANDLE_VALUE` 且 `GetLastError()==ERROR_NO_MORE_FILES` → 空目录（`Ok(vec![])`），否则报错；逐个 `FsFindNextW` 到返回 0；过滤 `.`/`..`/空名；上限 100000 条；无论正常、超限还是错误都 `FsFindClose`。`bridge.rs` 的 call 线程持有 `Option<FsPlugin>`，`Unload` 时先 `drop` 再应答。宿主 `TcFsPlugin::open(dll, TcOptions)` / `root_name()` / `list(path)`（`nohrs_plugins::tc`，`Kind::Fs`）；`FsList` 超时（`slow_value`，默认 30 秒）只 `kill_bridge`。配置 `plugins.toml` 新增 `[[fs]] { id, path, root_name = "", enabled = true }`（`FsPlugin`；`root_name` 为空用插件自己的 `FsGetDefRootName`；id 与 `[[content]]`/`[[viewer]]` 共用命名空间）。CLI 新增 `noh plugin fs <wfx64> [--dir <插件内路径>] [--bridge] [--ini-dir]`。

| 插件 / 场景 | 结果 | 证据 |
|---|---|---|
| `Uninstaller64\Uninstaller64.wfx64`（x64，本地类；本机唯一可用的 x64 本地 WFX） | ✅ `noh plugin fs` 加载 72 ms，根名 `Uninstaller64`，根目录列出 **170** 条卸载项（`ZCode 3.16.3.L0000` 837677056、`Pixcall 0.9.3+build4.L0001`、`火绒安全软件.L0015` 等；中文/Unicode 名称正确；插件给出的 `18446744073709551614` 这类哨兵大小原样透传）；命令退出码 0，桥接随后退出 | `target/verify/p3a-uninstaller.out` |
| `webdav\davplug.wfx64`（x64，网络类） | ✅ 加载 39 ms，根名 `WebDAV`，根目录列出 **2** 条：文件 `F7=new connection.txt`（107 B）与目录 `Quick connection`；退出码 0 | `target/verify/p3a-webdav.out` |
| `davplug.wfx64` 列 `\Quick connection` | ⚠ 插件在 `FsFindFirstW` 里等待用户输入（需要连接凭据界面；桥接目前没有 `tRequestProcW` 界面）：30 秒后 `FsFindFirstW did not answer within 30s`，看门狗只杀该桥接，CLI 输出 `refused`，无残留桥接进程 | 命令输出；进程检查 |
| `EnvVar\envvar.wfx`（32 位负例） | ✅ PE 检查在起桥接前拒绝：`built for x86 (32-bit)` / `only 64-bit plugins can be loaded` | `target/verify/p3a-negatives.out` |
| `DirSizeCalc.wdx64`（内容插件当 WFX 用，负例） | ✅ x64 桥接加载后按导出函数拒绝：`the plugin is not a Total Commander file system plugin: it does not export FsInitW, FsFindFirstW, FsFindNextW and FsFindClose` | `target/verify/p3a-negatives.out` |
| **release 部署** | ✅ `target/release/LumaFiles.exe`（56,085,752 B）+ `luma-tcbridge.exe`（1,138,688 B）部署到 `D:\SoftDir\Luma`（旧 exe/配置备份 `.bak-p3a`，真实 `userdata` 保留）。用 release 桥接跑 `noh plugin fs … --bridge D:\SoftDir\Luma\luma-tcbridge.exe`：Uninstaller64 加载 69 ms、根 170 条；重启真实 release app（pid 31756）以 `manual.pdf` 参数 → F3 起 slister 桥接 29044、`Lister - [D:\…\manual.pdf]` 1350×930 @ (1245,615)（协议 v5 握手正常），Esc 关窗后桥接待命、主窗口 `Responding=True` | `p3a-release-bridge.out`、`p3a-release-f3.png`、进程检查 |

**P3-a 未做/未测**：主界面接入（侧边栏、`\\\根名\路径`、图标、列、刷新）、文件操作（`FsGetFileW`/`FsPutFileW`/`FsRenMovFileW`/`FsDeleteFileW`/`FsMkDirW`/`FsRemoveDirW`）、`FsExecuteFileW` 打开/导航、`FsSetAttrW`/`FsSetTimeW`/`FsDisconnectW`/`FsStatusInfoW`、`FsSetCryptCallbackW` + Windows 凭据、`FsContent*` 列、`FsGetPreviewBitmapW`、`FsGetBackgroundFlags` 后台传输；本机 WFX 的 `EnvVar`/`Proc`/`Registry`/`Services`/`UnInstTC`/`Uninstaller64.wfx` 都是 32 位，x64 只有 `Uninstaller64.wfx64` 与 `davplug.wfx64`；未下载 `tc-plugins` 插件管理器，也没有可用 WebDAV 服务器做真实远程列目录（只验证到根目录的“新建连接”条目）；`FsGetDefRootName` 的 ANSI 名称用 UTF-8 有损解码（非 ASCII 根名可在 `[[fs]].root_name` 覆盖）；`tRequestProcW`/`tLogProcW` 目前是占位实现（无凭据/无进度文本）。

### P3-b 实测（2026-12-20，WFX 浏览接入主界面）

**范围**：只读浏览。侧边栏新增“插件”分组（位于“常用目录”之后、“此电脑”之前，无需滚动可见），列出已启用的 `[[fs]]` 根；根名取配置 `root_name`，为空用插件 `FsGetDefRootName`，同名自动加 ` (2)`。路径约定 `\\\` = 插件根列表，`\\\根名` = 插件根，`\\\根名\子目录` = 子目录；根名不传给插件（送给 `FsFindFirstW` 的是 `\` / `\子目录`）。面包屑为 `插件 > 根名 > 文件夹…`（可点任意级），标签页标题显示“插件”或根名/文件夹名；向上、后退/前进、侧边栏高亮、F5 重载、名称筛选/排序沿用现有列表；列出来自 `FsEntry`：`attributes & 0x10` 为文件夹，`size` 进大小列，`last_write`（FILETIME）换算为 Unix 秒进修改时间列（没有时间的条目为 0）。实现集中在 `nohrs-pages/src/explorer/wfx.rs`（路径解析、父级、根缓存、`read_location`）；`navigation.rs` 的 `read_folder_with_expand` 与 `parent_location` 分流；`view/sidebar.rs` 插件组；`view/header.rs` 面包屑；`places.rs`/`state.rs` 标签页名；`lister.rs`/`preview.rs`/`plugin_column.rs` 只读防护。

**加载与看门狗**：每个启用的插件在本次应用运行首次渲染侧边栏时被探测一次（短命桥接只读根名，结果按进程缓存）；每次进入或刷新插件目录在列表后台线程 `TcFsPlugin::open` → `list`，列表完成桥接即退出（无会话复用，Uninstaller64 每次约 60–80 ms）；`FsFindFirstW` 挂起由 20 秒看门狗只杀该桥接，错误进状态栏。

**只读防护**：插件文件上按 F3、Enter/双击、预览面板“在查看器中打开 (F3)”按钮 → 通知“插件中的文件暂不能打开；目前可以使用插件浏览和列表。”，**不**启动查看器、不调用本地打开；预览面板显示“插件中的文件暂不支持预览。”；WDX 插件列对插件路径留空（不拿假路径问内容插件）；VCS/云同步徽标、文件夹监视与“用其他程序打开”跳过或隐藏。写操作（新建、粘贴、删除、重命名等）尚未接 WFX；本阶段为只读浏览，未逐个对插件路径注入破坏性操作做验证，文档与实现都不把 `\\\…` 当本地盘路径。

**测试夹具**：`tcbridge_fixture_wdx.dll` 新增独立按 `fsplugin.h` 2.1 写的 WFX 导出（`FsInitW`/`FsSetDefaultParams`/`FsGetDefRootName`=`LumaFixture`/`FsFindFirstW`/`FsFindNextW`/`FsFindClose`）。虚拟树：根含 `.`、`..`、`子目录`、`Empty Folder`、`alpha.txt`（1234 B，有修改时间）、`beta.bin`（5,000,000 B）、`中文 文件.log`（42 B，无时间）、`Report.pdf`（2048 B）；`\子目录` 含 `inside.txt`（7 B）与 `Deeper`（`\子目录\Deeper\leaf.txt` 1 B）；`\Empty Folder` 返回 `INVALID_HANDLE_VALUE` + `ERROR_NO_MORE_FILES`；未知路径 `WIN32_ERROR(2)`。CLI 实测：根 6 条（`.`/`..` 被过滤）、`\子目录` 2 条、`\Empty Folder` 0 条且非错误、`\子目录\Deeper` 1 条、`\Nope` 被 refused（`target/verify/p3b-fixture-cli.out`）。

| 场景 | 结果 | 证据 |
|---|---|---|
| debug 侧边栏 | “插件”组列出 `测试文件系统`（配置 `root_name` 覆盖插件根名 `LumaFixture`）与 `Uninstaller64`（插件自己的根名，未配置 `root_name`） | `p3b-debug-main.png` |
| 点击 `测试文件系统` | 面包屑 `插件 > 测试文件系统`，标签页/标题为根名，列出 6 条（2 目录 + 4 文件），`.`/`..` 不显示，Unicode 名正常；底部“筛选 4 个文件” | `p3b-debug-fixture-root.png` |
| 选 `子目录` + Enter | 面包屑 `插件 > 测试文件系统 > 子目录`，列出 `Deeper`、`inside.txt`，侧边栏根高亮 | `p3b-debug-subdir.png` |
| 进入 `Empty Folder` | 空列表（0 文件、0 目录），无错误提示，面包屑/返回正常 | `p3b-debug-empty.png` |
| 点击 `Uninstaller64` | 真实插件根：面包屑 `插件 > Uninstaller64`，170 条，中文名、大尺寸、滚动条正常 | `p3b-debug-uninstaller.png` |
| 选中真实条目按 F3 | 通知“插件中的文件暂不能打开；目前可以使用插件浏览和列表。”；未起查看器桥接（只有真实 release app 的 dirsizecalc 内容桥） | `p3b-debug-f3-guard2.png` |
| Alt+Q 预览 `alpha.txt` | 预览面板显示 `alpha.txt` + “插件中的文件暂不支持预览。” + F3 按钮（debug 双栏下预览是另一 pane 的整面板，点该 pane 的按钮提示“请先选择…”属既有双栏行为；按钮防护在单栏 release 下验证，见下） | `p3b-debug-preview-guard.png` |
| 从根 Alt+Up | 回到 `\\\` 根列表（`Uninstaller64`、`测试文件系统`）；截图时 tab 标题还是旧样 `\\\`，随后已修为本地化“插件”并在 release 复验 | `p3b-debug-roots.png` |
| **release 真实 app** 侧边栏 + 点击 | 部署后真实 app（pid 31704，标题 `DeepSeek`，原 `sidebar_visible=false`，以 Ctrl+B 打开；真实 `config.toml` 其余未动）：左侧出现“插件”组（`Uninstaller64`）；点击 → 面包屑 `插件 > Uninstaller64`、右侧竖标签高亮 `Uninstaller64`、170 条、大小列与修改时间列有值（来自 `FsEntry`：如 `115浏览器.U00C3` 920.3 MB / 2026-07-19 09:10）、无残留 WFX 桥接 | `p3b-release-sidebar.png`、`p3b-release-uninstaller.png` |
| release F3 / 预览守卫 | 选中 `115浏览器.U00C3` 按 F3 → 通知防护、无查看器桥接；Alt+Q → 预览面板标题 `115浏览器.U00C3` + “插件中的文件暂不支持预览。” + 按钮；真实鼠标点按钮 → 同样通知防护；桥接进程只有 dirsizecalc | `p3b-release-f3-guard.png`、`p3b-release-preview-guard.png`、`p3b-release-preview-button.png` |

**release 部署**：`LumaFiles.exe` 56,209,920 B（17:25 build）部署到 `D:\SoftDir\Luma`；`luma-tcbridge.exe` 1,138,688 B 与 P3-a 同源未变；旧 exe/桥接/配置备份 `.bak-p3b`（`plugins.toml` 保留 `[[fs]] uninstaller64 enabled=true` 与 `[[fs]] webdav enabled=false`；WebDAV 因无凭据界面仍只用于根列表演示，要显示可把 `enabled` 改为 `true`）。真实 `config.toml` 仅 `sidebar_visible` 由 `false` 改为 `true`（其余真实配置未动；`plugin_columns` 原本已配置）。真实 app 当前停在 `Uninstaller64` 根、选中 `115浏览器.U00C3`、预览面板显示防护提示。

**P3-b 未做/未测**：打开插件文件（下载到临时目录再交查看器/预览）、`FsGetFileW`/`FsPutFileW`/`FsRenMovFileW`/`FsDeleteFileW`/`FsMkDirW`/`FsRemoveDirW` 及拖放/复制粘贴/新建/删除/重命名到插件、`FsExecuteFileW`、`FsSetCryptCallbackW` + 凭据/连接 UI（WebDAV `Quick connection` 仍会 20 秒超时并只杀桥接）、`FsContent*` 列、`FsGetPreviewBitmapW`、后台传输、`FsStatusInfoW`/`FsDisconnectW`；设置页管理 `[[fs]]`（目前只能编辑 `plugins.toml` 后重启；侧边栏根列表按应用运行缓存，不热刷新）；桥接会话复用（每次列目录重启桥接）；同一插件多实例；Everything/快速搜索/空间图/网格视图在插件路径上的表现（仅验证列表视图）；ANSI 根名仍 UTF-8 有损（用 `root_name` 覆盖）；真实远程 WebDAV 服务器目录与 `tc-plugins` 未测。

### P3-c 实测（2026-12-20，WFX 打开/预览/读写/列/缩略图/设置；凭据与 WebDAV 按用户要求暂不做）

**范围**：在 P3-b 只读浏览之上，补齐 WFX 的其余读写与呈现（凭据/WebDAV 连接除外）：打开与下载文件、内置预览/F3、`FsExecuteFileW`（Done / OpenLocally / Navigate）、`FsGetFileW`/`FsPutFileW`/`FsRenMovFileW`（移动与同插件复制）、`FsDeleteFileW`/`FsRemoveDirW`（递归删除）、`FsMkDirW`、`FsSetAttrW`/`FsSetTimeW`、`FsStatusInfoW`（桥接在每个批量操作外层发 Start/End）、`FsDisconnectW`、`FsGetBackgroundFlags`、`FsGetPreviewBitmapW` 缩略图、`FsContentGetSupportedField`/`FsContentGetValueW` 内容列、设置页 `[[fs]]` 管理（添加/停用/移除/“查看字段”/字段列 chips）、根列表热刷新、桥接会话复用。

**协议 v6**：新增请求 `FsGetFile{remote,local,flags}`、`FsPutFile{local,remote,flags}`、`FsRenMov{old,new,move_it,overwrite}`、`FsDeleteFile{path}`、`FsRemoveDir{path}`、`FsMkDir{path}`、`FsExecute{path,verb}`、`FsPreviewBitmap{path,width,height}`、`FsContentFields`、`FsContentValue{path,field,unit}`、`FsStatus{path,start,operation}`、`FsDisconnect{root}`、`FsSetAttr{path,attributes}`、`FsSetTime{path,creation,access,write}`；应答 `FsLoaded{root_name, background_flags}`（扩展字段）、`FsTransfer{code}`（插件 `FS_FILE_*` 0 OK/1 存在/2 未找到/3 读错/4 写错/5 中止/6 不支持/7 存在可续传）、`FsOk{ok}`、`FsExecute{result}`（`FsExecuteResult::{Done, OpenLocally, Navigate(String)}`）、`FsFields(Vec<FsField>)`、`FsValue(Option<FsContentValue>)`；类型 `FsField{index,name,kind,units,choices}`、`FsFieldKind`（Numeric32/Numeric64/Floating/Date/Time/Boolean/MultipleChoice/Text/FullText/DateTime/StringW）、`FsContentValue{text,numeric}`；错误新增 `FileSystemFunctionMissing(String)`（宿主映射为 `PluginError::NotSupported`）。`FsPreviewBitmap` 复用 `Payload::Thumbnail`（BGRA base64），无位图/未导出走 `NoThumbnail`/`FileSystemFunctionMissing`。

**桥接**（`fs.rs`/`fs_sdk.rs`）：导出全部为可选（`FsInitW`+`FsFindFirstW/NextW/Close` 仍必需）；缺少某写/查函数时该调用报 `FileSystemFunctionMissing` 而不是加载失败。`fs_call` 走同一 watchdog；`status()` 在 `FsGetFileW`/`FsPutFileW`/`FsRenMovFileW`/`FsMkDirW`/`FsDeleteFileW`/`FsRemoveDirW`/`FsExecuteFileW`/`FsSetAttrW` 外层发 `FS_STATUS_START`/`FS_STATUS_END` 与对应 `FS_STATUS_OP_*`（`FsStatusInfoW` 未导出则无操作）。`FsExecuteFileW` 给 `RemoteName` 1024 个 UTF-16 单元，`FS_EXEC_SYMLINK(-2)` 读回目标；`FS_EXEC_YOURSELF(-1)`→`OpenLocally`；`FS_EXEC_OK`→`Done`；其余报错。`FsGetPreviewBitmapW` 复用 `viewer::bitmap_pixels`（GDI→顶向下 BGRA，删 HBITMAP）。`FsContentGetSupportedField` 最多 256 个字段，`units`/choices 按 `|` 拆；`FsContentGetValueW` 2048 字节 8 字节对齐缓冲，支持 numeric32/64/floating、date/time、boolean（1/0）、datetime（UTC `YYYY-MM-DD HH:MM:SS`）、string/fulltext（ANSI 有损）、stringw（UTF-16）、multiplechoice（按首字节索引或字符串），空字段/未知/错误/ondemand/delayed → None。`FsPlugin::drop` 若导出 `FsContentPluginUnloading` 则在模块卸载前调用。

**夹具**改为**磁盘持久化**的 WFX（默认 `%TEMP%\luma-wfx-fixture`，`%TEMP%` 不可写时回退 `target/verify/wfx-fixture-root`；可由 `LUMA_WFX_FIXTURE_ROOT` 指定；首次列出自动播种 `alpha.txt` 1234B、`beta.bin` 5,000,000B、`中文 文件.log` 42B（无时间）、`Report.pdf` 2048B、`子目录/inside.txt`(7B)+`子目录/Deeper/leaf.txt`(1B)、`Empty Folder/`；根目录列表故意仍带 `.`/`..` 供过滤测试）。实现 `FsMkDirW`/`FsRemoveDirW`（仅空目录）/`FsDeleteFileW`/`FsGetFileW`（`FS_FILE_EXISTS`/`OVERWRITE`）/`FsPutFileW`/`FsRenMovFileW`（Move 文件或目录；Move=false 递归复制；OverWrite 语义）/`FsExecuteFileW`（`Report.pdf` → `FS_EXEC_SYMLINK` 指到 `\子目录`；其余文件 `FS_EXEC_YOURSELF`；`properties`/`quote`/`chmod` → `FS_EXEC_OK`）/`FsGetPreviewBitmapW`（目录橙色、文件绿橙棋盘、`beta.bin` 返回 NONE 测回退）/`FsContentGetSupportedField`（Kind、Size(bytes|KB)、Title(ft_stringw)、Hidden?(boolean)、Rating(choices Low|Medium|High)）/`FsContentGetValueW`（`alpha.txt` 的 Title 为空测字段空）/`FsGetBackgroundFlags`=3（下载+上传）/`FsStatusInfoW` 空操作/`FsDisconnectW`=1/`FsSetAttrW`/`FsSetTimeW`（存在即 true，不改真实时间）/`FsContentPluginUnloading`。

**主界面**：
- **打开/下载**：`wfx::materialize(path)` 用 `FsGetFileW`（overwrite）把插件文件下到 `<profile>/cache/wfx-open/<插件id>/<fnv64(内部路径)>/<原文件名>`；`open_file` 调 `FsExecuteFileW("open")`：`Done`→刷新+状态“O plugin abriu o arquivo.”；`OpenLocally`→下载后交 `open_entry`（默认程序/规则）；`Navigate`→把插件内路径 `\子目录` 换算回 `\\\根名\子目录`（或原样本地/UNC 路径）后 `change_dir`。Enter/双击走此路径。
- **预览**：`load_preview` 对插件文件先 `wfx::materialize`，随后沿用现有 `read_preview`（文本/图片/PDF/媒体等）；预览的 `preview_path` 仍是插件路径，图片/PDF/媒体用下载后的本地副本；`preview_saveable=false`（不提供保存回插件）。插件目录 `PreviewOutcome::Unsupported`（显示无预览提示 + 插件位图，若有）。Quick Look/预览跟随/预览面板 F3 按钮因此生效。
- **F3**：`view_in_viewer` 对插件文件先下载，再 `open_in_lister(&local, vec![local], 0, …)`；有匹配查看器则打开其窗口，否则内置 `LumaPreview.exe` 打开本地副本；下载失败发通知 `Não foi possível baixar o arquivo do plugin: …`，不会把 `\\\…` 路径交给查看器或 Shell。F3 的 N/P 列表此时只有当前文件（不做多文件预下载）。
- **写操作**：新建文件夹（F7/工具栏/右键）→ `create_folder_named` WFX 分支 `FsMkDirW`，成功 reveal+刷新且不写 undo/tag；重命名（F2/右键）→ `commit_rename` WFX 分支 `FsRenMovFileW(move)`，成功后重映射 selection/anchor/active，无 undo/tag；删除（Delete/Shift+Delete/右键）→ `request_wfx_delete` 始终弹出插件专用确认（标题 `Excluir “{name}” do plugin para sempre?` / `Excluir {count} itens do plugin para sempre?`，正文 `O diretório do plugin não tem Lixeira. Isso não pode ser desfeito.`），确认后 `delete_paths` 在后台递归列出并 `FsDeleteFileW`/`FsRemoveDirW`；无回收站、无 undo；`delete_empty_dirs`/`can_delete_empty_dirs` 在插件路径禁用；批量重命名弹提示（未接 WFX）；空间地图在插件路径禁用并提示；`FsSetAttrW`/`FsSetTimeW`/`FsDisconnectW`/`FsStatusInfoW` 经宿主 `TcFsPlugin` 暴露（CLI 暂无子命令；主界面尚未有改属性/断开按钮）。
- **复制/剪切/粘贴、F5/F6、拖放**：`start_wfx_transfer` 一个后台通道（`wfx::transfer`）处理本地↔插件、同插件/跨插件的复制或移动：本地→插件 `upload_tree`（文件 `FsPutFileW`，目录 `FsMkDirW` 后逐项）；插件→本地 `download_tree`（`FsGetFileW`/递归建目录）并在剪切成功后 `delete_paths`；同插件 `FsRenMovFileW`（move 或 `Move=false` 复制）；跨插件经 `<cache>/wfx-open/transfer` 临时副本再上传并（移动时）删源。剪贴板：WFX 路径不走 `CF_HDROP`（`file_clipboard::write` 仅本地），同时写应用剪贴板与文本镜像，保留 sequence 过期；剪切粘贴成功后清空应用剪贴板与文本。**冲突策略**：WFX 传输/粘贴遇同名自动编号 `name (2).ext`，不弹现有本地冲突对话框（安全、不覆盖）；剪切到同一目录是 no-op；本地↔本地仍走原 `PastePlan`/冲突对话框。拖出到 Windows 资源管理器对 WFX 行直接忽略（P5）；拖入本地/插件目录、F5/F6 与面板间拖动经 `drop_paths`/`transfer_selection_to_other_pane` 进入同一通道。同批传输等待全部完成才刷新；跨面板的目标面板不额外自动刷新（当前面板刷新）。
- **内容列**：`[ui] plugin_columns` 的 `"<fs 插件 id>:<字段名>"` 作为 WFX 列：`plugin_column::resolve` 先查 `[[content]]`，再查 `[[fs]]`（`TcFsPlugin::open`→`content_fields` 找字段名）；`fetch` 对 WFX 列用 `wfx::content_value(path, plugin_id, field.index, 0)`（仅同插件行有值），WDX 列在插件路径、WFX 列在本地路径均为空；数字值带 `number` 参与排序；`request_plugin_values` 不再整目录跳过。设置 → 插件 → 文件系统插件（WFX）：每行显示路径、根名/`Raiz: nome do plugin`、已加载字段数与名称，按钮 停用/查看字段/移除，`Mostrar como colunas:` 列出字段 chips（选中写回 `[ui] plugin_columns`，过滤 FullText/空名）；“添加 WFX 插件…”走 PE x64 校验、`next_id`、写 `plugins.toml`；添加/切换/移除成功后 `wfx::invalidate_roots(); cx.refresh_windows()`。
- **根列表刷新 & 会话复用**：`wfx::ROOTS_GENERATION` 在 `invalidate_roots()` 时递增；`ExplorerPane::ensure_fs_roots` 记录已加载 generation，sidebar 渲染时发现变化重新探测并刷新正在插件目录的 pane（根被移除/停用则退回 `\\\` 根列表）。`wfx::sessions()` 按插件 id 缓存 `Arc<TcFsPlugin>`，列目录、下载、上传、写、内容列、缩略图复用同一桥接进程（`invalidate_roots` 清空并随之关桥接）；`FxExecute`/删除/重命名/复制粘贴全部在后台 worker。

**debug 实测（fixture 位于 `C:\Users\BoBO\AppData\Local\Temp\luma-wfx-fixture`，debug profile `target/debug/userdata`）**：

| 场景 | 结果 | 证据 |
|---|---|---|
| WFX 内容列 | `[ui] plugin_columns = ["fixture_fs:Kind","fixture_fs:Size","fixture_fs:Title","fixture_fs:Rating"]`；全宽列表标题出现 `Kind`、`Size`、`Title`，值：Empty Folder→Folder/0/`标题：Empty Folder`；alpha.txt→File/1234/空（字段空）；beta.bin→File/5000000/`标题：beta.bin`；中文 文件.log→File/42 | `p3c-debug-cols-wide.png` |
| 预览文本 | 点击 `alpha.txt`，预览面板通过下载副本显示 1234 个 `a`（可滚动），无保存入口 | `p3c-debug-preview-text.png` |
| F3（内置回退） | 选中 alpha.txt 按 F3 → 下载到 `target/debug/userdata/cache/wfx-open/fixture_fs/<hash>/alpha.txt`（1234B），`LumaPreview.exe` 窗口 `预览 - alpha.txt` | 进程检查；`p3c-debug-f3-preview.png` |
| F3（WLX 查看器） | 选中 `Report.pdf` 按 F3 → 下载到 cache 后 slister 桥接窗口 `Lister - [D:\…\cache\wfx-open\fixture_fs\<hash>\Report.pdf]`，1350×930；Esc 关闭后主窗口 Responding=True、桥接待命 | `p3c-debug-f3-slister.png` |
| Enter（FS_EXEC_YOURSELF） | 选中 `alpha.txt` 按 Enter → 下载副本用默认程序打开：`Notepad3` 标题 `alpha.txt [D:\…\cache\wfx-open\fixture_fs\<hash>]` | 进程检查 |
| Enter（FS_EXEC_SYMLINK） | 选中 `Report.pdf` 按 Enter → fixture 返回目标 `\子目录`，应用跳到 `插件 > 测试文件系统 > 子目录`，标签页 `3 子目录`，列出 `Deeper`、`inside.txt` | `p3c-debug-execute-navigate.png` |
| 新建文件夹（F7） | 对话框中输入 `Created Folder` → 插件目录真实创建 `Created Folder/`，列表刷新并选中新行，Kind 列 Folder，预览面板显示插件橙色位图 | `p3c-debug-newfolder-dialog.png`、`p3c-debug-newfolder-done.png` |
| 重命名（F2） | `Created Folder` → `Renamed Folder`：磁盘改名，列表选中新名，状态“已重命名为 Renamed Folder”，预览位图跟随 | `p3c-debug-rename-done.png` |
| 删除（Delete，确认） | 选中 `Renamed Folder` 按 Delete → 对话框“要从插件中永久删除“Renamed Folder”吗？”+“插件目录没有回收站，此操作无法撤销。”+ 取消/删除（危险色）；点删除 → 磁盘与列表均移除，预览清空 | `p3c-debug-delete-confirm.png`、`p3c-debug-delete-done.png` |
| 同插件复制粘贴（Ctrl+C/V） | 选中 `alpha.txt` 复制粘贴 → 磁盘出现 `alpha (2).txt`（1234B），列表选中新行，状态“已传输 1 个项目”，预览自动显示下载后的文本 | `p3c-debug-copy-paste.png` |
| 本地→插件上传（粘贴） | 本地 `f3/notes.txt`（50,015B）Ctrl+C，切到插件标签 Ctrl+V → 插件目录出现 `notes.txt` 48.8 KB、修改时间 2026/12/19 18:07（保留），选中新行且预览显示其文本 | `p3c-debug-upload-done.png` |
| 插件→本地下载（粘贴） | clipboard 仍是插件 `alpha.txt` 时在本地 `f3` 标签粘贴 → 本地 `f3/alpha.txt` 1.2 KB 出现（随后清理该测试文件） | 截图/目录检查 |
| 目录复制（FsRenMov Move=false） | 选中 `子目录` Ctrl+C/V → 插件目录出现 `子目录 (2)/`，递归含 `inside.txt`、`Deeper/leaf.txt` | `p3c-debug-dircopy.png` |
| 递归删除（FsRemoveDirW） | 选中 `子目录 (2)` Delete → 确认 → 目录及子项全部删除，原子目录未受影响 | 目录检查、`p3c-debug-delete2-done.png` |
| 网格缩略图（FsGetPreviewBitmapW） | 切到网格：两个目录显示橙色位图；alpha/alpha(2)/notes/Report/中文 显示绿橙棋盘位图；`beta.bin` 返回 NONE → 回退内置文件图标 | `p3c-debug-grid.png` |
| 会话复用 | 点击根目录/多次读写/内容列/缩略图期间，只有一个 `tcbridge_fixture_wdx` 桥接进程（debug 会话为 fixture；另有真实 app 的 dirsizecalc 内容桥） | 进程检查 |
| 设置页 WFX 管理 | 设置 → 插件 → `Sistema de arquivos (WFX)`（中文本地化“文件系统插件（WFX）”）显示 `fixture_fs`（根目录: 测试文件系统 · 已加载 5 个字段: Kind, Size, Title, Hidden?, Rating）与 `uninstaller64`（真实插件：根目录: 插件自带的名称 · 已加载 3 个字段: Registry Key, Uninstall Command, Hotfix）；行按钮 停用/查看字段/移除、列 chips（Kind/Size/Title/Rating 选中）、`添加 WFX 插件…` | `p3c-debug-settings-wfx.png` |

**release 部署与真实 app 实测**：`cargo build --release` 生成新 `LumaFiles.exe`（56.56MB）与 `luma-tcbridge.exe`（1,353,728B，含协议 v6），部署到 `D:\SoftDir\Luma`；部署前备份 `LumaFiles.exe.bak-p3c`（旧 56.20MB）、`luma-tcbridge.exe.bak-p3c`、`userdata/plugins.toml.bak-p3c`、`userdata/config.toml.bak-p3c`。真实 `userdata/config.toml` 只把 `plugin_columns` 追加 `"uninstaller64:Registry Key"`、`"uninstaller64:Hotfix"`（原有 `dirsizecalc` 三项保留）；`plugins.toml` 未改（`uninstaller64 enabled=true`；`webdav enabled=false`，保持用户“凭据/WebDAV 先不做”）。首次重启（pid 23412，hwnd 525008，title `DeepSeek`，Responding=True）：标题栏、纵向标签页、侧边栏“插件”组正常；点击 `Uninstaller64` 后 `插件 > Uninstaller64` 列表 170 条（大小降序 17.18GB…、类型/大小/修改时间列正常），只启动一个缓存 `uninstaller64` 桥接（另有原有 `dirsizecalc` 内容桥 1 个）；进入设置 → 插件 → 文件系统插件（WFX）看到 `uninstaller64`：根目录“插件自带的名称”，`已加载 3 个字段: Registry Key, Uninstall Command, Hotfix`，列 chips 中 `Registry Key`、`Hotfix` 绿色选中（与追加配置一致）、`Uninstall Command` 未选（见 `p3c-release-settings-wfx.png`）；同屏 `webdav` 禁用行当时显示“无法读取插件: the plugin does not support this”。据此补一处 UX 修正：设置页 `load()` 只自动读取**已启用** `[[fs]]` 的字段（禁用的 WebDAV 行不再开桥接探测或报错，点“查看字段”仍可按需读取），`cargo test -p nohrs-pages --lib -- settings::plugins` 6 passed，重新构建部署并重启（pid 13956，hwnd 1770834，title `DeepSeek`，Responding=True）；重启后恢复 `Uninstaller64` 列表 170 条，新 `uninstaller64` 桥接 26496 + `dirsizecalc` 35548。未对真实 `Uninstaller64` 条目按 F3/Enter/Delete 或做写操作（避免下载 GB 级安装包或触发卸载器）；真实插件仅读取元数据与内容字段，打开/预览/下载/写操作均以 debug 夹具实测为准。

**P3-c 未做/未测（除按用户要求先不做的凭据/WebDAV 外）**：`FsSetCryptCallbackW`/凭据与 WebDAV 连接（`davplug` 的 `Quick connection` 仍会 20s 超时杀桥接）；`FsExtractCustomIconW` 自定义图标（根/条目仍用内置文件夹/文件图标；缩略图用 `FsGetPreviewBitmapW`）；`FsGetLocalNameW`/`FsLinksToLocalFiles`；`FsContentSetValueW`/可编辑列；`FsGetBackgroundFlags` 只读取并显示（`nohrs-plugins` 的 `background_flags()`），**未**接真正的后台传输队列（传输仍在调用线程同步等待，P3.5）；`FsStatusInfoW` 仅桥接自动发 Start/End（`TcFsPlugin::status` 暴露），未由主界面分批编排；打开文件后**未**监视本地副本并提示上传回插件（design §8.4 的上传回部分未做）；`FsExecuteFileW` 仅接 `open`（属性/`chmod`/`quote` 无 UI 入口）；WFX 冲突采用自动编号，未接现有冲突对话框/“应用到全部”/续传（`FS_COPYFLAGS_RESUME` 仅协议/host `download` 支持 overwrite bool，UI 不用）；`FsRenMovFileW` 跨插件经临时副本（测试只覆盖同插件）；删除目录逐个递归（每文件一次调用，未批处理/未后台进度）；`FsPutFileW` 上传目录逐项非原子；拖出到 Explorer 未做（P5）；批量重命名/属性/终端/Everything/快速搜索在插件目录未接或未测（空间地图、空目录清理已禁用/提示；测试了列表、网格、预览、F3、Enter/双击的打开路径）；`FsDisconnectW`/`FsSetAttrW`/`FsSetTimeW` 仅 host/桥接层测试与暴露，主界面无按钮，fixture 只返回存在性 true；未用真实插件测写入/下载（`Uninstaller64` 为卸载项，避免触发卸载器；真实插件只在设置页读取了 3 个内容字段）；跨面板 F5/F6 目标面板不自动刷新；固定 `/tmp` 以外的 `%TEMP%` 权限与 `LUMA_WFX_FIXTURE_ROOT` 仅本机验证。

### P3.5 实测（2026-12-21，WFX 自定义图标、传输进度/暂停/取消、打开后上传回写；凭据与 WebDAV 仍按用户要求暂不做）

**范围**：P3.5 第一批：`FsExtractCustomIconW` 自定义列表图标；插件传输接入现有进度对话框（`tProgressProcW` 进度转发、暂停、取消）；`FS_EXEC_YOURSELF` 下载打开后的本地副本修改监视与“上传回插件”确认（`FsPutFileW` 覆盖）。后台传输仍是**现有**缓存桥接会话上的后台线程 + 进度对话框，未实现 TC 的 `BG_ASK_USER` 独立后台连接。

**协议 v7**：新增 `Request::FsExtractIcon { path, small }` → 复用 `Payload::Thumbnail`（BGRA）/ `BridgeError::NoThumbnail`；新增 `Event::FsProgress { source, target, percent }`（桥接在插件 `tProgressProcW` 回调里发给宿主，`percent` 是当前单个文件的进度）。

**桥接**（`fs.rs`/`fs_sdk.rs`）：`FsExtractCustomIconW` 为可选导出；`small`（列表图标边长 ≤24）传 `FS_ICONFLAG_SMALL`；返回 `FS_ICON_EXTRACTED(1)` 时图标仍归插件、**不** `DestroyIcon`；`FS_ICON_EXTRACTED_DESTROY(2)` 读完像素后 `DestroyIcon`；`FS_ICON_DELAYED(3)` 时按 SDK 以 `FS_ICONFLAG_BACKGROUND` 再调一次（EXE 图标延迟提取）；`USEDEFAULT(0)`/其它/空句柄→`None`。`icon_pixels`：`GetIconInfo`→`bitmap_pixels(hbmColor)`（无彩色位图时 `hbmMask`）→删除两张位图。`tProgressProcW` 回调改为把 `Event::FsProgress` 经 `LoadFs` 时登记的 writer 发出，仍返回 0（取消通过结束桥接实现）。

**宿主**：`TcFsPlugin::custom_icon(path, small) -> Option<TcThumbnail>`、`subscribe_progress() -> Receiver<FsProgressEvent>`；`FsProgressEvent { source, target, percent }`；engine `fs_extract_icon`（`NotSupported`→`None`）与 `Event::FsProgress` 分发；非 Windows stand-in 补齐。

**主界面**：
- **自定义图标**：`wfx::custom_icon` + `bitmap_image`（桥接 BGRA→RGBA，修正预览位图/图标的红蓝通道）；`thumbnails` 对 WFX 条目的 `Kind::Icon` 优先 `FsExtractCustomIconW`，无图标/未导出时回退内置文件夹/文件字形。预览位图路径同用修正后的 BGRA→RGBA（夹具棋盘颜色现在按设计显示）。
- **传输进度**：`wfx::transfer(..., progress)` 在顶层条目与树内每个文件之间调用 `progress.wait()`（暂停/取消生效点），更新 detail（`上传/下载/移动/复制 <名>`、`准备 <名>`），完成计 `file_done/item_done`；`start_wfx_transfer` 调 `begin_transfer(if move_it {"移动"} else {"复制"}, count)` 打开现有进度对话框并 `end_transfer` 关闭；缓存会话的 `subscribe_progress` 常驻转发线程把插件进度写成 detail `源 → 目标 · N%`；`ActiveTransfer` 增 `cancel_hook`：取消时除置 cancelled 外，`wfx::kill_transfer_bridges` 在后台结束本次涉及插件的缓存桥接，使卡在单个大文件 `FsGetFileW/FsPutFileW` 内的插件立即返回；取消后状态 `已取消：移动/复制`、不产生目标文件；下一次调用自动重启桥接。取消/失败/成功都 `set_transfer_progress(None)`。
- **上传回写**：Enter/双击 `FS_EXEC_YOURSELF` 下载并成功 `open_entry` 后，`watch_opened_plugin_file` 以本地副本的 `(len, mtime)` 为基线，每 600ms 轮询（最多 30 分钟；原子保存时文件短暂不存在会继续等；面板关闭即停）；检测到变化后在窗口弹确认框（`Enviar o arquivo modificado de volta ao plugin?` / `“{name}” foi modificado na cópia local. Enviar de volta ao plugin e substituir o arquivo original?`，按钮 Cancel / Enviar）；确认后后台 `upload_back`→`FsPutFileW(overwrite)`，刷新列表，成功状态 `O arquivo foi enviado de volta ao plugin.`，失败 `Não foi possível enviar de volta ao plugin: {error}`。取消/关闭对话框则不再提示该副本。
- **i18n**：新增 5 键（3 个上传提示/按钮 + 2 个结果状态；源语言为葡萄牙语键，中文等 9 语言齐全），总数 1211 keys × 9 语言；`i18n_generate/check/index` 与 `nohrs-core i18n` 测试通过。

**夹具**：`FsExtractCustomIconW` 用系统图标验证所有权与回退——`alpha.txt`→`IDI_INFORMATION`（`FS_ICON_EXTRACTED`，共享不释放）；`Report.pdf`→先返回 `FS_ICON_DELAYED(3)`，带 `BACKGROUND` 再调时返回 `IDI_WARNING`；`子目录`→`IDI_SHIELD`；`Empty Folder`→`IDI_ERROR`；`中文 文件.log`→`CopyIcon(IDI_QUESTION)` 返回 `FS_ICON_EXTRACTED_DESTROY(2)`（宿主读完释放）；`beta.bin` 及其它→`USEDEFAULT(0)`。`FsInitW` 保存 `tProgressProcW`；`FsGetFileW`/`FsPutFileW` 调用进度回调：普通文件 0→100；`beta.bin` 0→33→66→100，每步停顿 2.5 秒（仅夹具，便于观察进度/取消；传输语义不变）。

**debug 实测（fixture）**：

| 场景 | 结果 | 证据 |
|---|---|---|
| 自定义图标 + 回退 | 插件根列表：Empty Folder=红圈白叉（IDI_ERROR）、子目录=蓝黄盾牌（IDI_SHIELD）、alpha.txt=蓝色信息图标（EXTRACTED 共享，不释放）、Report.pdf=黄色警告三角（DELAYED→BACKGROUND 重试）、中文 文件.log=问号（EXTRACTED_DESTROY，宿主 DestroyIcon 后无崩溃）、beta.bin=内置文件字形（USEDEFAULT 回退）；列 `Kind` 仍正常 | `p35-debug-icons.png` |
| 传输进度对话框 + 进度事件 | 复制插件 `beta.bin` 到本地 `f3`：出现标题“复制”的进度对话框，detail `beta.bin → beta.bin · 0%`（抓在首个 2.5s 阶段；来自 `Event::FsProgress`，覆盖了 worker 的“下载 beta.bin”），按钮 暂停/取消；最终本地 `target/verify/f3/beta.bin` 5,000,000B 完整落盘 | `p35-debug-transfer-33.png` |
| 取消传输 | 再次复制 `beta.bin`，在进度阶段点“取消”：对话框关闭，状态栏“已取消：复制”，本地未生成 `beta (2).bin`/半成品；fixture 桥接 35036 被结束，下一次操作自动重启为 5464（不计崩溃） | `p35-debug-transfer-cancel.png` |
| 打开后上传回写 | Enter `alpha.txt`→Notepad3 打开下载副本（1234B）；外部向副本追加 `P35 EDITED IN LOCAL COPY`（→1260B）；约 1s 后弹“上传修改后的文件回插件？”（正文含文件名、Cancel/上传）；点“上传”后状态栏“文件已上传回插件。”，插件 `alpha.txt` 实际 1260B 且含该文本，列表刷新，桥接复用 5464 | `p35-debug-uploadback-prompt.png`、`p35-debug-uploadback-done.png` |

**release 部署与真实 app 实测**：新 `LumaFiles.exe`（56,689,664B，21:12）与 `luma-tcbridge.exe`（1,369,600B，21:11，含协议 v7）部署到 `D:\\SoftDir\\Luma`；备份 `LumaFiles.exe.bak-p35`、`luma-tcbridge.exe.bak-p35`、`userdata/{plugins,config}.toml.bak-p35`；真实 `config.toml`/`plugins.toml` 未再改动（保留 P3-c 的 `uninstaller64` 列与 `webdav enabled=false`）。重启（pid 16540，hwnd 132464，title `DeepSeek`，Responding=True），点击侧边栏 `Uninstaller64`：170 条列表正常，**每行显示 Uninstaller64 通过 `FsExtractCustomIconW` 提取的真实程序图标**（火绒盾牌、MuMu、NVIDIA、Codex++、ASUS、Visual Studio、Maxon、Android Studio、Microsoft Office、Docker 等；包含 `DELAYED`→`BACKGROUND` 重试路径），单个缓存 `uninstaller64` 桥接（32724）+ 原有 `dirsizecalc`（32760）。未对真实条目做传输/取消/上传回写（避免操作 GB 级安装包或卸载器）；真实插件写/传输以 debug 夹具实测为准。

**测试**：proto 22 passed；bridge bin 22 passed；plugins lib 39 passed；core i18n 9 passed；pages 全量 **856 passed / 2 failed / 13 ignored**（仅已知环境项 `everything::search_tests::windows_own_folders_are_left_out_by_kind`、`status::tests::a_plain_folder_is_not_in_any_checkout`）；clippy `-D warnings` 对 pages / bridge / fixture / plugins 干净。

**P3.5 未做/未测**：`BG_ASK_USER` 与独立后台连接/后台队列未实现（传输仍走缓存插件桥接的调用线程；对支持后台的插件未切 `FS_STATUS_OP_*_MULTI_THREAD`）；**暂停**只在文件之间生效（已实现 `wait()` 检查；本次未单独截 UI 验证）；**取消**会结束插件桥接（连接/会话状态丢失，下一次调用重启并重连；网络插件可能需重新认证）；进度百分比只来自插件的 `tProgressProcW`（当前文件；整批进度条按条目/未知滚动，不显示总字节）；`FsExtractCustomIconW` 未按返回的图标名做宿主级缓存（按路径/尺寸由缩略图缓存缓存；未用 `FS_ICONFLAG_SMALL` 以外的尺寸协商；`EXTRACT_YOURSELF` 不适用）；自定义图标仅用于列表行，网格无缩略图时仍回退内置字形，侧边栏根/标题栏未接；上传回写只覆盖 Enter/双击的 `OpenLocally`（F3/查看器副本不监视），每次打开只提示一次（取消后不再问），600ms 轮询 + `(len, mtime)` 判定，30 分钟超时，确认后直接覆盖（不比较插件端是否被他人改动），未对真实插件测试；凭据与 WebDAV 连接仍未做。

## 技术验证 S1：把查看器嵌进预览面板（P2 开工前）

| 检查项 | 结果 | 说明 |
|---|---|---|
| a. 插件窗口绘制在 gpui 内容之上，不闪烁、不出现黑块 | ❌ 失败 | 独立进程创建 `WS_CHILD` 窗口并 `SetParent` 到 LumaFiles 的 gpui 窗口后，`IsWindowVisible` 为真、窗口矩形正确，但桌面截屏（`CopyFromScreen`）里完全被 gpui 的 DirectX 内容覆盖，看不到子窗口；子窗口自身的 `WM_PAINT` 反而约 60 次/秒持续触发（`EndPaint` 已生效、`ValidateRect` 后仍如此），说明 gpui 每帧绘制会盖过子窗口区域。证据：`target/verify/s1-02-embedded.png`、`s1-normal.log`。 |
| b. 调整预览面板大小、切换左右、最大化时插件窗口能跟上 | ⚠️ 仅结构跟随 | 父窗口物理坐标移动 (-149,-60) 后，子窗口屏幕矩形随之移动，相对父窗口客户区的偏移保持 (631,180)（`WS_CHILD` 的自动跟随）；但因子窗口不可见（a），视觉上的“跟上/不撕裂”无法验证；尺寸、最大化、切换左右未继续测。 |
| c. 焦点能在插件窗口和 LumaFiles 之间切换（Tab / Esc） | ❌ 失败 | 点击子窗口矩形中心：子窗口记录到 `WM_LBUTTONDOWN`（点击坐标 (279,180) 与子窗口内位置一致），但 LumaFiles 同时也收到了这次点击并选中了其下方同一位置的文件行；子窗口没有收到 `WM_SETFOCUS`；随后发送的 `abc` 没有进入子窗口（日志无 `WM_KEYDOWN`/`WM_CHAR`）。键盘焦点仍由 gpui 主窗口持有，不能把按键交给插件窗口。 |
| d. 插件卡死时主窗口仍可操作；杀掉桥接进程后能恢复 | ❌ 失败 | 让子窗口线程在 `WM_PAINT` 里进入死循环（对应插件在 `ListLoadW` 里卡死）：主进程 LumaFiles 变 `Responding=False`，对其 `SetForegroundWindow`/截图的调用挂起，主窗口无法操作；`Stop-Process`/结束该子窗口所在进程后，主窗口立即恢复 `Responding=True`。跨进程父子窗口共享输入队列的卡死风险实测存在。日志：`target/verify/s1-hang.log`（09:35:49.597 进入死循环）。 |
| e. WebView2 类、Chromium 类插件各测一次 | 未测 | 本机没有 WebView2 / Chromium 内核的 WLX（64 位只有 slister、vlister、DirSizeCalcCharts、FlashPlayer），未下载外部插件；a–d 已失败，按设计直接走失败分支，不再继续 e。 |

> 2026-12-19：S1 未在 P0 进行；本 P0 只交付桥接进程、协议与 CLI probe。S1 延后到 P2 开工前，届时结论填回本表。

> 2026-12-20：S1 用独立进程的普通 `WS_CHILD` 窗口（GDI 自绘、约 60 帧/秒的 `WM_PAINT`、可 `SetParent` 到 gpui 主窗口）对 debug 版 LumaFiles 做了 a–d 实测，脚本与日志在 `target/verify/spike-*.ps1`、`s1-*.log`、`s1-*.png`（被忽略的构建目录）。即使换成真实 WLX，插件窗口也只能是桥接进程里的一个子窗口，所以 a/c/d 的结论同样适用。

**结论**：**未通过**（a、c、d 失败，b 仅结构跟随，e 未测）→ 按设计走失败分支：**预览面板不嵌入插件窗口**，改为显示 `thumbnail()` 的静态图，加“在查看器中打开（F3）”按钮；**F3 查看器窗口**（§9.1，由桥接进程拥有的顶层窗口）不受影响，仍是 P2 的主路径。
>
> 后续可选探索（未验证，不在本次范围）：把插件窗口做成**顶层无边框窗口**覆盖在预览面板区域（不是 `WS_CHILD`，不共享输入队列；由主程序在布局变化时移动/改大小），可能绕开 a/c/d；需要单独的设计与验证。

## 未决问题（2026-12-19）

- **P2 目前做到“桥接进程自己的顶层 Lister 壳子 + CLI `noh plugin view` + F3 + TC 风格菜单栏/快捷键/插件切换/回退内置预览/窗口记忆/挂起看门狗 + 查看器缩略图（夹具验证）/预览面板‘在查看器中打开 (F3)’按钮 + 设置页查看器列表”**：P2-c 已实测菜单、`N`/`P`/`4`/`1`/`Esc`、深色标题栏、窗口记忆与 8 秒卡死隔离（见上方 P2-c 表）；P2-d 已实测插件缩略图与预览按钮（见 P2-d 表）；仍余 `builtin_first`、`ListLoadNextW`、真实 `ListSearchTextW` 插件验证、复制/全选/换行/适应窗口观感、真实导出缩略图的 WLX（本机无）、缩略图磁盘缓存键、跨重启窗口位置持久化、`lcp_darkmodenative`。
- **P3-a 做到“WFX 桥接只读列目录 + `noh plugin fs` + `[[fs]]` 配置 + `TcFsPlugin`”**：协议 v5（`LoadFs` → `FsLoaded{root_name}`，`FsList` → `FsEntries`）；桥接按 `fsplugin.h` 2.1 实现 `FsInitW`/`FsSetDefaultParams`/`FsGetDefRootName`/`FsFindFirstW`/`FsFindNextW`/`FsFindClose`，看门狗超时只杀桥接。实测 `Uninstaller64.wfx64`（根 170 条）与 `davplug.wfx64`（WebDAV 根 2 条），32 位与内容插件负例被拒，挂起场景只杀桥接（见 P3-a 表）。**P3 余项**：主界面侧边栏/路径/浏览/图标/列、文件操作与传输、`FsExecuteFileW`、凭据（`FsSetCryptCallbackW`）、`FsContent*`、`FsGetPreviewBitmapW`、后台传输、真实 WebDAV 服务器/`tc-plugins` 测试。
- **P3-b 做到“WFX 只读浏览接入主界面”**：侧边栏“插件”组（启用 `[[fs]]` 根，`root_name` 覆盖或 `FsGetDefRootName`，同名编号）、`\\\` / `\\\根名[\子目录]` 路径与父级、面包屑 `插件 > 根名 > …`、标签页名、点击/Enter/Alt+Up/刷新；列表取自 `FsEntry`（目录位、大小、FILETIME→本地修改时间）。F3/Enter/双击/预览按钮与预览面板对插件文件给出只读提示、不启动查看器；WDX 插件列/VCS/云徽标/监视跳过。夹具新增独立 WFX 导出（虚拟树、空目录、Unicode、`.`/`..`），CLI 与 debug 界面实测；release 真实 app 以 `Uninstaller64.wfx64` 列出 170 条并验证 F3/预览按钮防护（见 P3-b 表）。**P3-b 余项 / 下一步**：打开插件文件（下载/预览）、写操作（新建/删除/重命名/复制移动/拖放）、`FsExecuteFileW`、凭据与 WebDAV 连接、`FsContent*`、`FsGetPreviewBitmapW`、后台传输、设置页管理 `[[fs]]`、会话复用与缓存刷新、搜索/网格/空间图在插件路径上的验证。
- **Spike S1 实测失败（2026-12-20）**：跨进程 `WS_CHILD` 子窗口被 gpui 的 DirectX 内容覆盖、拿不到键盘焦点，且子窗口线程卡死会冻结主窗口；结论见上方 S1 表，P2 的预览面板按失败分支只做静态缩略图 + “在查看器中打开（F3）”。待办：后续若要嵌窗口，评估“顶层无边框覆盖窗口”方案；补 WebView2/Chromium 真实插件测试（e）。
- **预览面板优先用 WLX 查看器插件（2026-12-25，协议 v8；含分栏修复）**：新增 `Request::ViewerPopup`（桥接进程创建 `WS_POPUP | WS_EX_TOOLWINDOW`、无标题栏无菜单、owner = 主窗口的弹出窗口并把 `ListLoadW` 的子窗口填满客户区；`TcViewerPlugin::open_popup`）；`explorer/plugin_slot.rs` 的槽位线程把该窗口对齐到预览内容区每次绘制的 `canvas` bounds（`SetWindowPos(SWP_ASYNCWINDOWPOS)`），`explorer/plugin_preview.rs` 在 `load_preview` 的读取任务里先按 `[[viewer]]` 顺序做 detect（复用 `viewer_thumb::probe` 缓存）并打开命中插件的弹窗，没有匹配/打不开时照旧走内置预览。`Alt+Q` 隐藏、Quick Look 关闭停止会话；重新显示时若原为插件预览则重新加载；弹窗内 `Esc`（桥接只在该弹出模式下放行插件按键、只接管 Esc）关闭弹窗后宿主改用内置预览。**分栏修复**：`state.rs` 的 `set_multi_pane` 每帧都会以当前布局调用，原先在其中无条件 `hide_plugin_preview()`，导致分栏布局（含 `Space` Quick Look 在活动窗格内、`Alt+Q` 在另一窗格）刚显示插件就被立即停止；现在只在“从单栏进入分栏且该窗格正显示侧边预览”的瞬间隐藏，分栏中共享的预览与 Quick Look 不再被误停。**未做**：WASM viewer `quick_view`、`[viewer_policy]`/`builtin_first`、真实 WebView2/Chromium 插件在弹窗模式下的验证。手工端到端验证（隔离 portable 实例 + 真实 vlister.wlx64 + mpv）：`sample.mp4` 弹窗矩形对齐预览区、`note.txt` 不匹配时弹窗与桥接退出并回内置预览、`Alt+Q` 隐藏后再显示重新打开、`Space` Quick Look/`Esc` 下弹窗随预览区移动、在弹窗内按 `Esc` 后回到内置预览；真实用户配置（两栏分栏 + Desktop 下的 bandicam MP4）复测：选中文件后插件弹窗出现，`Space` Quick Look 卡片内 mpv 正常显示并播放，按 `Alt+Q` 关闭后桥接/mpv 正常退出；`cargo clippy -D warnings` 干净；`nohrs-tcbridge-proto` 22 项单测通过；`nohrs-tcbridge` 集成测试因本机测试夹具定位（`tcbridge_fixture_wdx.dll` 在 `target/debug` 而测试从 `build/nohrs-tcbridge/<hash>` 取）未能在本环境跑通，与本次改动无关。
- **预览面板加载提示与隐藏预览不发插件（2026-12-25）**：预览读取在途时面板/Quick Look 内绘制旋转的 `icons/loader.svg` 和「正在打开视频…」（视频类，按 `media::is_media && !is_audio` 判断）或「正在打开…」（其他文件），替代空占位；新翻译键 `Abrindo vídeo…` 已写入 `locales/translations.json` 并重新生成 `strings.rs`/`extra.rs`/`docs/i18n.md`。隐藏的预览（侧栏关闭、未开 Quick Look、分栏也未在另一窗格显示）不再启动查看器插件：`load_preview_with` 只在 `preview_is_shown()` 时让插件接手，隐藏时照旧读内置预览并置 `preview_plugin_stale`，下次 `Alt+Q`/`Space`/点标题栏预览按钮显示时重新按插件优先加载；`view.rs` 的 `preview_selection_pending` 也只在预览确实可见时触发。`hide_plugin_preview` 会取消在途读取并复位 `preview_opening`，避免关闭预览/Quick Look 后迟到的结果把弹窗盖在列表上。隔离实例实测：导航到隐藏预览的视频不再出现桥接/mpv；`Space` 打开 Quick Look 时先显示旋转加载图标与「正在打开视频…」，随后 mpv 在卡片内播放，`Esc` 后全部退出（截图 `iso_load_1a.png`、`iso_load_3_ready.png`）。
- **`COMMANDER_PATH` / `COMMANDER_INI` 是否足够**：已按设计设置这两个环境变量，但尚未用真实插件独立核实。
- **`CONTENT_PASSTHROUGH`（`size-through-plugin`）**：尚未实现（P1）。
- **发布流程**：`.github/workflows/release.yml` 尚未打包 `luma-tcbridge.exe` 与 `noh`。
- **桥接协议版本/令牌不匹配的错误**：目前是 `PluginError::Other` 文案；设置页若要区分，需后续加错误类型。
