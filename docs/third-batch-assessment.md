# 第三批（战略级）评估与完成情况

对象：`docs/rustyfiles-对比与可移植清单.md` §5 第三批的七项。
本批原则：**可落地、可测试的先做；需要多进程/发布基础设施/多窗口架构的，给出评估结论而不是半成品。**

## 后续阶段（main 分支）

- **多窗口基础设施 + 标签迁移**（`d104630`、`f790b33`）：`nohrs_pages::multi_window` 由 `app.rs` 安装窗口工厂；标签右键新增「在新窗口打开」「移到新窗口」（后者成功打开新窗口后才关闭原标签）。实机验证：同一进程出现两个 `LumaFiles_WinClass` 窗口，源窗口标签数减少。
- **DirectLook 的可行切片：独立进程预览**（`preview_main`）：新增 `LumaPreview.exe`（独立 GPUI 窗口、系统明暗跟随），命令面板「在新进程预览」把选中文件交给它；安装器与 portable 包都带上它。实机验证：主程序外出现独立 `LumaPreview` 进程窗口并正确显示图片；该进程崩溃/退出不影响主程序。\n- **跨窗口合并标签**（本轮）：标签右键新增「发送到另一个窗口」——枚举 `App::windows()` 中的其它 Explorer 窗口，把当前标签的目录作为新标签加进对方的当前面板并激活该窗口，随后关闭源标签；没有其它窗口时在状态栏说明。GPUI 内部拖拽不跨窗口派发，所以用命令而不是拖拽。实机验证：两窗口下发送后源窗口标签减少、目标窗口增加同名标签。\n- **DirectLook 的视频时间轴与播放**（本轮）：`LumaPreview --video-frame <file> <ms> <edge>` 用 Media Foundation `IMFSourceReader` seek 到任意时间并解出 RGB32 帧（按 `MF_MT_DEFAULT_STRIDE` 处理上下方向，转成 BGRA），`--video-duration` 返回时长；内嵌卡片据此显示播放/暂停、`m:ss / m:ss` 时间与可点击进度条，Space 播放/暂停、左右方向键 ±1s、`r` 重解当前帧；播放按真实时钟推进（解码慢就丢帧，不会慢放）。实机验证：示例 mp4 正常显示、0:05/0:10 时间与进度、点击进度条跳转、暂停/继续；worker 每次解码后退出，无残留进程。\n- **DirectLook 的内嵌宿主**（本轮）：`LumaPreview --frame <file> <max>` 让预览进程解码首帧（图片走 `image`，视频/其他走 Shell 缩略图）并经 stdout 传回；命令面板「内嵌预览（独立进程）」在列表上弹出一张卡片，由主窗进程用 `RenderImage` 绘制这张帧。放弃 Win32 `SetParent`（GPUI 的 DirectComposition 表面会盖住子窗口，实机验证子窗口存在但不可见），改为“进程解码、主窗绘制”。实机验证：卡片内正确显示 `EMBED` 图片，Esc/点击卡片外关闭，解码进程一次性退出（无残留）；卡片打开时主程序仍可正常操作。
- **归档内添加文件**（`17f35a0`）：从资源管理器拖入已打开的 zip 即追加条目；`archive_drop` 纯逻辑测试覆盖 zip/只读/普通目录三种去向。
- **多属性列**（`62bf9f6`）：`[ui] property_columns = [...]` 每属性一列，覆盖旧的单列设置；实机验证 DateCreated + Size 两列同时显示。
- **7z 归档内写操作 + 纯 Rust 浏览/解压**（`7d16dae`）：删除/重命名/新建目录/添加文件通过 `ArchiveReader` + `ArchiveWriter` 重写；打开 7z 与提取条目不依赖 7-Zip 或 `tar.exe`（LZMA 也能读）。5 项 7z 编辑测试 + 实机删除验证（列表从 `nota.txt,docs/` 变为仅 `docs/`）。

## 仍未完成（下一阶段）

- **DirectLook 完整形态**：独立进程窗口预览、内嵌宿主、视频时间轴/播放均已落地；仍未做的是音频输出与可变帧率的平滑播放（当前按真实时间取帧，解码慢时丢帧）。
- **标签拖出（真正 tear-out）**：已实现拖拽 tear-out——拖动标签到内容区会出现“松手：在新窗口打开这个标签”，松手后新窗口打开并关闭原标签（实机验证两个窗口）；跨窗口合并已用「发送到另一个窗口」命令实现（实机验证）。仍未做：把标签拖到窗口外直接分离（GPUI 不派发越界 drop 事件）、真正拖拽跨窗口合并（GPUI 拖拽不跨窗口派发）。
- **rar 写操作**：无纯 Rust 实现；界面提示只读。
- **Velopack**：见下，待 CI/签名条件。

## 已完成并合并

| 项 | 提交 | 说明 |
|---|---|---|
| i18n JSON 迁移 | `1f2eb94` | `locales/translations.json` 为唯一源（956+ 键 × 9 语言）；`scripts/i18n_generate.py` 生成 Rust 表（rustfmt 稳定、`--check` 防过期），`scripts/i18n_check.py` 校验缺语言/空值/占位符/重复键；Rust 测试强制 JSON 与生成表一致 |
| 归档内编辑（ZIP） | `19bfcd9` / `0b0ae8f` | 删除条目与目录、重命名（子项随动）、新建文件夹、添加文件；临时 zip 重写 + 原子替换；拒绝 `..`/盘符/覆盖；列表内 Delete/F2/Ctrl+Shift+N；实机验证删除与改名 |
| 规则整理器 | `a2325b9` / `8f2c146` | `[organize] rules`（扩展名/名字/大小/年龄 → `{ext}/{year}/{month}/{kind}` 模板）；引擎 6 测；命令面板「整理文件夹」→ 预览 → 应用（后台移动、先建目录、不覆盖、记入撤销）；实机验证照片/文档分类 |
| 列视图（Miller columns） | `3d22063` | 表头「分栏」按钮与右键视图菜单；首列当前文件夹，点文件夹读目录并追加下一列、点文件打开；Esc/切换视图退出；模型 2 测；实机验证两级列 |

## 评估结论：本批未做（推荐下一阶段单独启动）

### 1. DirectLook 独立进程预览

- **现状**：预览/视频解码在 `nohrs-pages` 主进程内（`explorer/view/preview.rs`），大文件或异常解码器崩溃会带走整个窗口。
- **建议设计**：新增 `luma-files-preview` 二进制（GPUI 或原生窗口）+ 命名管道协议（`open{path,rect,options}` / `pause` / `close` / `ping`），主进程只持有子进程句柄与最新帧/窗口位置；崩溃时主进程重启子进程并退回“无预览”状态。
- **难点/风险**：跨进程窗口嵌入与 DPI、焦点与键盘路由、GPU 资源生命周期、安装包/便携包多带一个可执行文件、单实例交接（可复用 `ipc.rs` 的 token 应答模型）。
- **估计**：5–10 人日；本机无法可靠验证多进程 GUI 生命周期（沙箱对进程/窗口行为有干扰），因此本批不做。
- **下一步**：先只把「视频/超大文件预览」切到子进程，图片/文本预览留主进程；用配置开关灰度，保留回退。

### 2. Velopack 增量更新

- **现状**：Inno Setup 安装器 + GitHub Release；已在本批之前补了 portable zip、ARM64、beta prerelease、VirusTotal（`.github/workflows/release.yml`）。
- **建议设计**：`vpk pack` 生成 Setup + portable + delta；通道 `stable`/`beta` 由 tag 决定；`UpdateManager` 在应用内检查并应用增量包；签名与 SmartScreen 需要证书。
- **难点/风险**：CI 无法在本机执行（与现有 workflow 一样只能语法校验）；需要代码签名与发布密钥；与现有 Inno Setup 迁移期并存；ARM64 通道需单独 runner 验证。
- **估计**：1–2 周；收益是增量更新和静默安装，但当前安装器/便携/自动更新（`updater.rs`）已覆盖主路径，**建议在代码签名与 CI 验证条件具备后单独排期**。

### 3. 标签拖出成新窗口（tab tear-out）

- **现状**：单窗口单 `RootView`；标签页在窗口内重排，跨窗口迁移没有基础设施。
- **建议设计**：拖动标签越过窗口边缘 → 通知应用层（app.rs 打开新窗口，传入该标签的 cwd/视图状态）→ 源标签关闭；拖回则反向合并。需要：跨窗口共享 store/标签状态、焦点与快捷键路由、托盘/IPC 的“主窗口”概念扩展。
- **难点/风险**：`RootView` 当前持有唯一 explorer 页与 `SettingsPage` 等实体，拆成多窗口要拆分所有权；GPUI 多窗口生命周期与 window handle 管理；拖拽越界事件在自定义标题栏里的检测。
- **估计**：5–8 人日；属于架构级改动，**不建议和本批其他项混做**。
- **下一步**：先做「标签右键 → 在新窗口打开」作为 tear-out 的 80% 体验（无需拖拽越界检测），再评估真正拖出。

### 4. 归档内编辑的剩余部分

- 仅 ZIP 可写；7z 写操作（`sevenz-rust2` 的 writer 能力）和 rar 写操作（无纯 Rust 实现）未做。当前界面会明确提示“该格式暂不支持在压缩包内编辑”，不会误操作。
- 归档内“添加文件”引擎已实现并有测试（`add_files`），但命令入口（文件选择器）尚未接线，标记为未完成。

## 验证记录

- core 166、services 160、pages 646 项测试通过（唯一失败为 TEMP 位于仓库内的环境性测试 `a_plain_folder_is_not_any_checkout`）；clippy 无告警；i18n 校验通过。
- 实机截图：`.test-localapp/shots/r10-preview.png`（整理预览）、`r10-applied.png`（应用后）、`r11-columns.png` / `r11-drilled2.png`（分栏视图）。
- 跳转列表（第二批）仍受本机系统设置限制未能肉眼验证；发布 workflow 仍只能在 CI 验证。