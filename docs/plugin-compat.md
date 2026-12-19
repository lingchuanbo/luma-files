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
| DirSizeCalc.wdx64 | 未读取/— | 未计算 | 8 个字段（大小/压缩大小/压缩率/目录数/文件数/空/含文件/含子目录） | 文件为即时；目录为 delayed→慢速重试 | — | — | — | — | ✅ 可加载、可取字段与值（P0 probe） | P0_COMMIT_PLACEHOLDER | 文件与目录取值、`--kill-bridge` 后重启（新 pid、字段数 8）均通过 |
| WinScriptsAdv.wdx64 | 未读取/— | 未计算 | 7 个字段（Created/Modified/Accessed/Encoding\Line Endings/Encoding/Line Endings/Signature） | 快速返回 delayed；慢速取值时桥接进程退出（0x0EEDFADE），三次后 disabled | — | — | — | — | ❌ 取值不可用（P0 未排查） | P0_COMMIT_PLACEHOLDER | 加载与字段枚举正常；每次慢速 ContentGetValue 均导致桥接进程退出（0x0EEDFADE，疑似插件未处理异常），3 次后自动禁用；未确认是否与测试文件或环境有关，留待 P1 排查 |

> P0 未接入列、批量重命名、搜索和修改值，这两行的对应列均为 `—`。

## 查看器插件（WLX，P2）

| 插件 | 版本 | SHA-256 | F3 窗口 | 预览面板 | 缩略图 | N / P 切换 | 搜索 | 复制 / 全选 | 深色模式 | 卡死隔离 | 结果 | LumaFiles 提交 | 备注 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| AKFont | | | | | | | | | | | — | | |
| wlx-edge-viewer 64 位（<https://github.com/rg-software/wlx-edge-viewer>） | | | | | | | | | | | — | | Chromium 内核 |
| wlx-multidoc-viewer（<https://github.com/rg-software/wlx-multidoc-viewer>） | | | | | | | | | | | — | | |
| TorrentLister_WLX（<https://github.com/mikinko/TorrentLister_WLX>） | | | | | | | | | | | — | | WebView2 |

## 文件系统插件（WFX，P3）

| 插件 | 版本 | SHA-256 | 列目录 | 下载 | 上传 | 插件内复制 / 移动 | 删除 / 新建 | 打开（三种结果） | 凭据 | 后台传输 | 结果 | LumaFiles 提交 | 备注 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| tc-plugins 64 位（<https://github.com/naderi/tc-plugins>） | | | | | | | | | | | — | | 本地类 |
| SFTP 类插件（待选） | | | | | | | | | | | — | | 网络类 |

## 技术验证 S1：把查看器嵌进预览面板（P2 开工前）

| 检查项 | 结果 | 说明 |
|---|---|---|
| a. 插件窗口绘制在 gpui 内容之上，不闪烁、不出现黑块 | — | |
| b. 调整预览面板大小、切换左右、最大化时插件窗口能跟上 | — | |
| c. 焦点能在插件窗口和 LumaFiles 之间切换（Tab / Esc） | — | |
| d. 插件卡死时主窗口仍可操作；杀掉桥接进程后能恢复 | — | |
| e. WebView2 类、Chromium 类插件各测一次 | — | |

> 2026-12-19：S1 未在 P0 进行；本 P0 只交付桥接进程、协议与 CLI probe。S1 延后到 P2 开工前，届时结论填回本表。

**结论**：— （全部通过 → 嵌入窗口；任意一项失败 → 预览面板只显示静态缩略图，加“在查看器中打开（F3）”按钮）

## 未决问题（2026-12-19）

- **Spike S1 延后**：P0 未进行，延后到 P2 开工前（见上方 S1 表）。
- **`COMMANDER_PATH` / `COMMANDER_INI` 是否足够**：已按设计设置这两个环境变量，但尚未用真实插件独立核实。
- **`CONTENT_PASSTHROUGH`（`size-through-plugin`）**：尚未实现（P1）。
- **发布流程**：`.github/workflows/release.yml` 尚未打包 `luma-tcbridge.exe` 与 `noh`。
- **桥接协议版本/令牌不匹配的错误**：目前是 `PluginError::Other` 文案；设置页若要区分，需后续加错误类型。
