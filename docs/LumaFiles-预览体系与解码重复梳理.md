# LumaFiles 预览体系与解码重复梳理

> 日期：2026-12-03
> 范围：`crates/nohrs-pages`、`crates/nohrs`（`LumaPreview` 二进制）、`crates/nohrs-services`
> 方法：静态阅读代码，**未编译、未运行**；行号以当前工作区为准
> 性质：现状记录与判断，不含排期。不是优化提案，也不承诺收益。

---

## 0. 结论先行

| 问题 | 结论 |
|---|---|
| 用户能"看图"的入口 | **6 种**（网格缩略图、侧栏预览、Space 快速预览、分屏全幅预览、内嵌卡片、独立进程窗口） |
| 实际绘制面 | **4 个**（列表 tile、预览 `render()`、内嵌卡片、`LumaPreview` 窗口）；后三个入口共用同一个 `render()` |
| 格式解码内核 | **没有重复实现**。全部委托给 Shell / WIC / `image` crate / Windows.Data.Pdf / Media Foundation |
| 解码外围胶水 | **明显重复**：预乘转换 7 份、解码管线 5 份、音频峰值 2 套、MediaEngine 封装 2 套、扩展名表 6 套 |
| 重复是否已造成问题 | **是，4 处用户可见不一致**（EXIF 方向、GIF 首帧、aif/aiff/mka、tif/ico/heic/avif） |
| 优化（去重）收益 | **不大**：约两三百行胶水，不在热点路径上，省不出可感知的性能或内存 |
| 真正值得做的 | 先修那 4 处不一致；去重降级为"下次改到这些文件时顺手做" |

一句话：**这不是一个值得专项重构的题，但值得留档**——以后有人要在预览里加格式、改解码，先看这份文档能避免把第 8 份预乘循环写出来。

---

## 1. 六种看图入口

| # | 方式 | 触发 | 画面位置 | 解码来源 | 缩放/平移 |
|---|---|---|---|---|---|
| 1 | 网格缩略图 | 图标视图（`zoom > LIST_MAX`） | 列表每个 tile | Windows Shell | 随缩放换尺寸档 |
| 2 | 侧栏预览面板 | 单击文件；方向键跟随（80ms 防抖） | 右侧可停靠面板 | WIC → Shell 图兜底 | 有 |
| 3 | Space 快速预览 | `Space`，列表有焦点时 | 覆盖整个窗格的模态卡片 | 复用 #2 | 同 #2 |
| 4 | 分屏全幅预览 | 分屏下 `Alt+Q` | **另一个窗格**整体被替换 | 复用 #2 | 同 #2 |
| 5 | 内嵌预览卡片 | 命令面板「内嵌预览（独立进程）」，无默认快捷键 | 浮在列表上的卡片 | 子进程 `LumaPreview --frame` | 有，放大重解码 |
| 6 | 独立预览窗口 | 命令面板「在新进程预览」，无默认快捷键 | 独立 `LumaPreview` 窗口 | 子进程内 gpui `img` | 仅适配显示 |

### 1.1 各入口的实现位置

**#1 网格缩略图**

- 队列与缓存：[`explorer/thumbnails.rs`](../crates/nohrs-pages/src/explorer/thumbnails.rs)（模块说明在 `:1`）。
- 2 个"快"线程只问系统缓存，4 个"慢"线程现场生成（`:15`、`:21`）；进程内共享 512 MB 预算（`:34`）。
- Shell 抽取：`IShellItemImageFactory::GetImage`，按 `SIIGBF_INCACHEONLY / THUMBNAILONLY / ICONONLY` 区分三档（`:1489`）。
- 尺寸按 64/128/256/512 取整档（[`zoom.rs:115`](../crates/nohrs-pages/src/explorer/zoom.rs#L115)），避免拖缩放时逐像素重抽。
- tile 里的取舍：[`grid.rs:307`](../crates/nohrs-pages/src/explorer/view/listing/grid.rs#L307) 取缩略图，`:409` 决定画图片、波形还是图标。

**#2 侧栏预览面板**

- 触发：点击行（[`row.rs:223`](../crates/nohrs-pages/src/explorer/view/listing/row.rs#L223)、[`grid.rs:392`](../crates/nohrs-pages/src/explorer/view/listing/grid.rs#L392)）；方向键跟随有 80ms 防抖（[`preview.rs:17`](../crates/nohrs-pages/src/explorer/preview.rs#L17)）。
- 分类：`read_preview` → `PreviewOutcome`，图片落 `Image`（[`preview.rs:620`](../crates/nohrs-pages/src/explorer/preview.rs#L620)）。
- 图片是双路：`fitted_picture` 先要 WIC 按面板尺寸解码（[`view/preview.rs:40`](../crates/nohrs-pages/src/explorer/view/preview.rs#L40)，解码在 [`picture.rs:65`](../crates/nohrs-pages/src/explorer/picture.rs#L65)）；WIC 没到用 Shell 图占位；**GIF 或 zoom > 1 退回整张解码**。
- 交互：`zoom_frame`（[`view/preview.rs:721`](../crates/nohrs-pages/src/explorer/view/preview.rs#L721)）负责滚轮缩放、中键/左键拖动平移。

**#3 Space 快速预览**

- `toggle_quick_look`（[`preview.rs:269`](../crates/nohrs-pages/src/explorer/preview.rs#L269)）只设 `quick_look = true`，不清空侧栏状态。
- 绘制：`render_quick_look`（[`view/preview.rs:160`](../crates/nohrs-pages/src/explorer/view/preview.rs#L160)）把同一个 `render()` 放进居中卡片；侧栏只留空白占位，避免列表重排两遍（[`view.rs:779`](../crates/nohrs-pages/src/explorer/view.rs#L779)）。

**#4 分屏全幅预览**

- 单窗格时 `Alt+Q`（`TogglePreview`，[`shortcuts.rs:575`](../crates/nohrs-core/src/shortcuts.rs#L575)）只开关侧栏。
- 分屏时走 `toggle_preview_in_other_pane`（[`preview.rs:434`](../crates/nohrs-pages/src/explorer/preview.rs#L434)）→ `show_in_sibling`（`:403`），把别的窗格 `preview_full = true`，列表整个换成预览（[`view.rs:752`](../crates/nohrs-pages/src/explorer/view.rs#L752)）。

**#5 内嵌预览卡片**

- 模块说明与状态：[`embedded_preview.rs:1`](../crates/nohrs-pages/src/explorer/embedded_preview.rs#L1) 起。
- 解码在子进程：`LumaPreview --frame <file> <edge>`，BGRA 经 stdout 回传（[`frame.rs:264`](../crates/nohrs-pages/src/frame.rs#L264) 起，协议在 `:335` 起）。
- 卡片里放大超过 1.4 倍会以更高 edge 重解，上限 4096（`:28`~`:32`）；视频另走 `--video-frame` / `--video-duration`。

**#6 独立预览窗口**

- [`nohrs/src/preview_main.rs`](../crates/nohrs/src/preview_main.rs) 定义 `LumaPreview` 二进制：`<file>` 开窗口，`--frame` 只解码不建窗。
- 窗口内只做等比适配（`:88`~`:102`），没有缩放/平移控件。

---

## 2. 格式 × 表面：同一张图走哪条路

图例：✅ 内建解码；🅢 只能向 Shell 要缩略图（Shell 给不出时回落为类型图标）；➖ 显示占位/提示；⚠️ 有条件。

| 格式 | 网格 tile | 侧栏 / QuickLook / 分屏 | 内嵌卡片（子进程） | 独立窗口 |
|---|---|---|---|---|
| PNG / JPEG | 🅢 | WIC ✅（Shell 占位） | `image` crate ✅ | gpui ✅ |
| GIF | 🅢 | 整张解码 ✅，动画 | `image` crate ✅，首帧 | gpui ✅，首帧 |
| WebP | 🅢 | WIC ⚠️（装扩展时）/ Shell 🅢 | `image` crate ✅ | gpui ✅ |
| TIFF / ICO | 🅢 | Shell 🅢 + "无预览"提示 | `image` crate ✅ | gpui ✅ |
| AVIF / HEIC | 🅢 | Shell 🅢 + "无预览"提示 | AVIF ⚠️ / HEIC 🅢 | AVIF ⚠️ / HEIC ➖ |
| SVG | 🅢 | gpui ✅（WIC/Shell 失败后） | Shell 🅢 | ➖ |
| PSD / AI / Affinity | 🅢 | `creative.rs` ✅ | Shell 🅢 | ➖ |
| PDF | 🅢（封面） | `Windows.Data.Pdf` ✅ | Shell 🅢 | ➖ |
| 视频 | Shell 海报 | MediaEngine ✅ | MF SourceReader ✅ | ➖ |
| 音频 | MF 波形（开关） | MediaEngine ✅ | Shell 图标 | ➖ |

要点：**同一张 PNG/JPEG 在本进程里最多有 4 条解码路线**。这不是 bug，是几条路线各有优势（Shell 有系统缓存、WIC 高质量按需、`image` crate 可放子进程隔 crash、gpui 的 loader 顺带支持 SVG）；代价是能力表、方向处理、动画行为要各维护一份。

补充：`nohrs-pages/Cargo.toml` 只声明了 `image` 的 `png/jpeg/bmp` 特性，GIF/WebP/TIFF/ICO/AVIF 实际能解，是靠 `third_party/gpui` 的 `image` 默认特性经 Cargo 特性合并"顺带"打开的。**这是一处隐性耦合**：哪天 gpui 收窄特性，这几个格式会静默失效。

---

## 3. 重复实现清单

### 3.1 预乘 BGRA 转换，7 份

公式都是 `(c * a + 127) / 255`，两种变体：

| 位置 | 变体 | 说明 |
|---|---|---|
| [`frame.rs:47`](../crates/nohrs-pages/src/frame.rs#L47) | RGBA 读、BGRA 写 | 解码管线用 |
| [`thumbnails.rs:1696`](../crates/nohrs-pages/src/explorer/thumbnails.rs#L1696) | 同上 | 仅非 Windows 编译 |
| [`quick_launch.rs:702`](../crates/nohrs-pages/src/quick_launch.rs#L702) | 同上 | 自定义 PNG 图标 |
| [`creative.rs:366`](../crates/nohrs-pages/src/explorer/creative.rs#L366) | 同上 | AI 缩略图 |
| [`creative.rs:255`](../crates/nohrs-pages/src/explorer/creative.rs#L255) | 逐通道填 BGRA | PSD 平面图 |
| [`pdf.rs:81`](../crates/nohrs-pages/src/explorer/pdf.rs#L81) | 同第一种 | PDF 页位图 |
| [`launch/windows.rs:279`](../crates/nohrs-services/src/launch/windows.rs#L279) | BGRA 原地预乘 | 服务层图标，不 swap |

另有两份"只交换 R/B、不预乘"的缓存往返：[`quick_launch.rs:724`](../crates/nohrs-pages/src/quick_launch.rs#L724)、`:746`。

### 3.2 "解码 → 缩放 → BGRA → RenderImage"管线，5 份

- [`frame.rs:34`](../crates/nohrs-pages/src/frame.rs#L34) `render_frame`
- [`thumbnails.rs:1688`](../crates/nohrs-pages/src/explorer/thumbnails.rs#L1688)（非 Windows）
- [`quick_launch.rs:695`](../crates/nohrs-pages/src/quick_launch.rs#L695) `decode_png_icon`
- [`creative.rs:356`](../crates/nohrs-pages/src/explorer/creative.rs#L356) `picture`
- [`pdf.rs:77`](../crates/nohrs-pages/src/explorer/pdf.rs#L77) `to_render_image`

五处的骨架完全一致：`open`/`load_from_memory` → `thumbnail(edge)` → `into_rgba8` → 预乘 → [`thumbnails::render_image`](../crates/nohrs-pages/src/explorer/thumbnails.rs#L1439)。共享的只有最后一步。

### 3.3 音频峰值提取，2 套

- [`media.rs:491`](../crates/nohrs-pages/src/explorer/media.rs#L491) `read_peaks`：预览面板的实时波形，边读边发。
- [`waveforms.rs:619`](../crates/nohrs-pages/src/explorer/waveforms.rs#L619) `peaks_read`：网格 tile 的 128 根波形，整段或抽样。

两处都做同一串调用：`MFCreateSourceReaderFromURL` → 关闭全部流 → 只开音频流 → 请求 `MFAudioFormat_Float` → 取 channels/rate → `ReadSample` + `Lock` → 按 `rate / 100 * channels` 聚合峰值。连"每 10ms 一块"的常数都各写一份。

### 3.4 MediaEngine 播放器封装，2 套

- [`media.rs:328`](../crates/nohrs-pages/src/explorer/media.rs#L328)：视频 + 音频，WIC 抓帧。
- [`hover_audio.rs:210`](../crates/nohrs-pages/src/explorer/hover_audio.rs#L210)：音频 only，`MF_MEDIA_ENGINE_AUDIOONLY`。

`CLSID_MFMediaEngineClassFactory` 创建、`IMFMediaEngineNotify` 回调壳、Play/Pause/SetVolume/SetSource 的包装重复。`MFStartup` 还分散在 4 个模块（frame / media / waveforms / hover_audio），`MFSTARTUP_LITE` 与 `MFSTARTUP_FULL` 混用。

### 3.5 扩展名与能力表，6 套且互不一致

| 位置 | 覆盖 |
|---|---|
| [`preview.rs:92`](../crates/nohrs-pages/src/explorer/preview.rs#L92) `is_image_path` | 7 种，无 tif/ico/heic/avif |
| [`preview.rs:106`](../crates/nohrs-pages/src/explorer/preview.rs#L106) `is_binary_image_path` | 同上 |
| [`frame.rs:16`](../crates/nohrs-pages/src/frame.rs#L16) `PICTURES` | 10 种 |
| [`preview_main.rs:29`](../crates/nohrs/src/preview_main.rs#L29) `PICTURES` | 10 种，与 `frame.rs` 完全重复 |
| [`filter.rs:69`](../crates/nohrs-pages/src/explorer/filter.rs#L69) | 19 种，含 psd/raw/cr2/nef/dng |
| [`everything.rs:412`](../crates/nohrs-pages/src/explorer/everything.rs#L412) | 12 种，含 heic/heif |

音频同理：[`media.rs:77`](../crates/nohrs-pages/src/explorer/media.rs#L77) 8 种；[`waveforms.rs:71`](../crates/nohrs-pages/src/explorer/waveforms.rs#L71) 11 种（多 `aif/aiff/mka`）。

### 3.6 零碎重复

- `extension_of` 5 份：[core 正版](../crates/nohrs-core/src/config/open_with.rs#L184)、[`preview.rs:124`](../crates/nohrs-pages/src/explorer/preview.rs#L124)、[`thumbnails.rs:783`](../crates/nohrs-pages/src/explorer/thumbnails.rs#L783)、[`type_style.rs:66`](../crates/nohrs-pages/src/explorer/type_style.rs#L66)、[`organize.rs:186`](../crates/nohrs-services/src/fs/organize.rs#L186)。
- "fit 到 edge"的尺寸算法：[`picture.rs:33`](../crates/nohrs-pages/src/explorer/picture.rs#L33)、media 抓帧内联缩放、`creative::fit`、以及各处直接调 `thumbnail()`。
- base64：生产代码 1 份（[`creative.rs:326`](../crates/nohrs-pages/src/explorer/creative.rs#L326)）；`launch/windows.rs:1506` 那份在 `mod tests` 里，只做测试辅助，不算债。

### 3.7 规模

| 项 | 份数 | 近重复行数（估） |
|---|---:|---:|
| 预乘循环 | 7 | ~45 |
| 解码管线 | 5 | ~75 |
| 音频峰值 | 2 | ~140 |
| MediaEngine 封装 | 2 | ~160 |
| 扩展名表 | 6 | ~35 |
| `extension_of` | 5 | ~35 |
| 合计 | | **~490 行**（含注释与测试夹具，净重复逻辑约 250–300 行） |

---

## 4. 已经造成的不一致（用户可见）

| # | 现象 | 原因 | 位置 |
|---|---|---|---|
| 1 | 手机竖拍照片在侧栏是正的，在内嵌卡片/独立窗口里是躺着的 | 侧栏 WIC 应用 EXIF 方向；`image` crate 路径没应用 | [`picture.rs:87`](../crates/nohrs-pages/src/explorer/picture.rs#L87) vs [`frame.rs:41`](../crates/nohrs-pages/src/frame.rs#L41)、[`preview_main.rs:97`](../crates/nohrs/src/preview_main.rs#L97) |
| 2 | GIF 在侧栏会动，在独立窗口只显示首帧 | gpui 只有带 `.id()` 的 `img` 才推进动画；独立窗口没给 id | [`view/preview.rs:305`](../crates/nohrs-pages/src/explorer/view/preview.rs#L305) vs [`preview_main.rs:97`](../crates/nohrs/src/preview_main.rs#L97) |
| 3 | `.aif/.aiff/.mka` 在网格有波形，进预览却"无预览" | 两份 `is_audio` 表不一致 | [`waveforms.rs:71`](../crates/nohrs-pages/src/explorer/waveforms.rs#L71) vs [`media.rs:77`](../crates/nohrs-pages/src/explorer/media.rs#L77) |
| 4 | `.tif/.ico/.heic/.avif` 被筛选器算作图片，预览却只给 Shell 兜底图 + "此文件无预览" | 筛选能力表宽于预览解码白名单 | [`filter.rs:69`](../crates/nohrs-pages/src/explorer/filter.rs#L69) vs [`preview.rs:106`](../crates/nohrs-pages/src/explorer/preview.rs#L106) |

另有一处**潜在**坑：`render_image` 把 BGRA 字节装进 `image::RgbaImage::from_raw`（[`thumbnails.rs:1439`](../crates/nohrs-pages/src/explorer/thumbnails.rs#L1439)），只是当字节盒用。谁日后对它调 `to_rgba8()` 或做图像运算，通道就错了。函数名与类型都不提示这一点。

---

## 5. 为什么说"优化不大"

1. **不在热点路径**。这些代码都在后台线程或一次性解码里，耗时由解码器本身决定；合并胶水不会让滚动、切文件夹、打开预览变快。
2. **省不下内存**。预乘是原地改字节，管线是同一张图，合并前后占用一样。真正影响内存的是"整张解码"策略（预览放大 > 100% 或 GIF 时的 `ImageCache`），与去重无关。
3. **净省约 200–300 行，但要回归 6 个入口 × 10 类格式**。风险/收益不划算。
4. **用户能感知的只有第 4 节那 4 条**，而它们各自只需几行修复，不需要动架构。

因此建议把"去重"从优化项降级为**整理项**：下次因为别的原因改到这些文件时，顺手收口；不单独立项。

---

## 6. 建议（如果以后要做）

### P0：修 4 处不一致（值钱且便宜）

1. EXIF：在 `frame.rs::render_frame`、独立窗口路径、`creative::picture` 解出方向并应用（`image` 0.25 的 `ImageDecoder::orientation` / `DynamicImage::apply_orientation`）。
2. GIF：给独立窗口的 `img` 加 `.id(...)`，与侧栏行为对齐。
3. `is_audio`：以 `waveforms.rs` 的 11 种为准合并到一处，预览复用。
4. 图片能力表：以"能解码"为准统一，`tif/ico` 进 `is_binary_image_path`；`heic/avif` 明确标注"仅 Shell/需扩展"。

### P1：收口像素与扩展名（低风险、纯整理）

- 新增 `pixels` 小模块（放 `nohrs-core` 或 `nohrs-pages` 内部，**不新增依赖**）：
  - `premultiply_rgba_to_bgra(&mut [u8])`
  - `premultiply_bgra_in_place(&mut [u8])`
  - `decode_fitted(source, edge) -> (w, h, Vec<u8>)`：`frame` / `quick_launch` / `creative` / `pdf` 四个调用方直接换。
  - `nohrs-services` 可用前者（它本来就不依赖 gpui）。
- 扩展名/能力表收进 `nohrs-core`，`frame.rs`、`preview.rs`、`filter.rs`、`everything.rs`、`preview_main.rs` 全引用；`preview_main` 直接复用 `frame::is_picture`，删掉自己那份。

### P2：媒体解码收口（收益中等、风险中）

- 音频：抽 `audio::reader`，只保留"打开/选流/读样本"，消费端各有各的聚合（`media` 边读边发、`waveforms` 出 128 根）。
- MediaEngine：只共享 `create()` + 回调骨架；视频输出与 audio-only 的差异留在调用方。做不到就别硬合。

### 不做

- 不新建 crate、不引入 trait 抽象、不把手写 PSD/AI/Affinity 解析改成插件式。
- 不合并 Shell / WIC / `image` crate 三条解码路线——它们分别解决缓存命中、预览质量、崩溃隔离。
- 不动 `LumaPreview` 的进程边界。

---

## 7. 附录 A：关键文件

| 文件 | 职责 |
|---|---|
| [`explorer/thumbnails.rs`](../crates/nohrs-pages/src/explorer/thumbnails.rs) | Shell 缩略图/图标抽取、缓存、预算 |
| [`explorer/picture.rs`](../crates/nohrs-pages/src/explorer/picture.rs) | WIC 按预览尺寸解码、EXIF 方向 |
| [`explorer/view/preview.rs`](../crates/nohrs-pages/src/explorer/view/preview.rs) | 预览渲染、缩放/平移、Quick Look 卡片 |
| [`explorer/preview.rs`](../crates/nohrs-pages/src/explorer/preview.rs) | 预览分类、跟随、分屏转发 |
| [`explorer/embedded_preview.rs`](../crates/nohrs-pages/src/explorer/embedded_preview.rs) | 内嵌卡片状态与渲染 |
| [`frame.rs`](../crates/nohrs-pages/src/frame.rs) | 子进程帧协议、图片/视频帧解码 |
| [`nohrs/src/preview_main.rs`](../crates/nohrs/src/preview_main.rs) | `LumaPreview` 独立窗口与 `--frame` |
| [`explorer/creative.rs`](../crates/nohrs-pages/src/explorer/creative.rs) | PSD/AI/Affinity 自研解码 |
| [`explorer/media.rs`](../crates/nohrs-pages/src/explorer/media.rs) | MediaEngine 播放、实时波形 |
| [`explorer/waveforms.rs`](../crates/nohrs-pages/src/explorer/waveforms.rs) | 网格波形峰值与缓存 |
| [`explorer/hover_audio.rs`](../crates/nohrs-pages/src/explorer/hover_audio.rs) | hover 试听的 MediaEngine 封装 |

## 8. 附录 B：自查命令

```powershell
# 预乘与像素收尾
rg -n "premultiply|as_chunks_mut::<4>" crates

# 解码管线嫌疑
rg -n "image::open|image::load_from_memory|into_rgba8" crates

# 扩展名表
rg -n '"png", "jpg"|"wav", "mp3"' crates

# 音频/视频解码初始化
rg -n "MFStartup|MFCreateSourceReader" crates

# 扩展名小工具重复
rg -n "fn extension_of|fn extension\(" crates
```

## 9. 变更记录

| 日期 | 变更 |
|---|---|
| 2026-12-03 | 首版：入口盘点、解码矩阵、重复清单、不一致清单、收益判断 |
