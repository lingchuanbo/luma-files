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

> 尚未做（后续 P2-b / P2-c）：把窗口接到 LumaFiles 的 F3 / 菜单、`N` / `P` 切换、Esc 关闭、`lcp_darkmode` / `lcp_darkmodenative` 实测、按 detect 选插件、`ListLoadNextW` / `ListSearchTextW` / `ListSendCommand` 的对外接口（协议与窗口端尚未暴露）、`ListGetPreviewBitmapW` 缩略图、查看器卡死隔离实测（与内容插件同一套桥接进程、超时与杀进程机制，但还没用挂起的 WLX 验证）。

## 文件系统插件（WFX，P3）

| 插件 | 版本 | SHA-256 | 列目录 | 下载 | 上传 | 插件内复制 / 移动 | 删除 / 新建 | 打开（三种结果） | 凭据 | 后台传输 | 结果 | LumaFiles 提交 | 备注 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| tc-plugins 64 位（<https://github.com/naderi/tc-plugins>） | | | | | | | | | | | — | | 本地类 |
| SFTP 类插件（待选） | | | | | | | | | | | — | | 网络类 |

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

- **P2-a 只做到“桥接进程自己的顶层查看器窗口 + CLI `noh plugin view`”**：F3 / 菜单接入、`N` / `P`、Esc、搜索、复制 / 全选、深色标志、缩略图、按 detect 选插件、以及查看器卡死隔离的实测都还没做（见上方 P2-a 表后的“尚未做”）。
- **Spike S1 实测失败（2026-12-20）**：跨进程 `WS_CHILD` 子窗口被 gpui 的 DirectX 内容覆盖、拿不到键盘焦点，且子窗口线程卡死会冻结主窗口；结论见上方 S1 表，P2 的预览面板按失败分支只做静态缩略图 + “在查看器中打开（F3）”。待办：后续若要嵌窗口，评估“顶层无边框覆盖窗口”方案；补 WebView2/Chromium 真实插件测试（e）。
- **`COMMANDER_PATH` / `COMMANDER_INI` 是否足够**：已按设计设置这两个环境变量，但尚未用真实插件独立核实。
- **`CONTENT_PASSTHROUGH`（`size-through-plugin`）**：尚未实现（P1）。
- **发布流程**：`.github/workflows/release.yml` 尚未打包 `luma-tcbridge.exe` 与 `noh`。
- **桥接协议版本/令牌不匹配的错误**：目前是 `PluginError::Other` 文案；设置页若要区分，需后续加错误类型。
