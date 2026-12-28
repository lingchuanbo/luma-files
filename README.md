<div align="center">
  <img src="assets/icon/prime-files.png" alt="LumaFiles" width="112" height="112">

  # LumaFiles

  **面向 Windows 的快速文件管理器**，用 Rust + GPUI 从零写成。

  [![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
  [![Rust](https://img.shields.io/badge/rust-1.95%2B-orange.svg)](rust-toolchain.toml)
  [![Platform](https://img.shields.io/badge/platform-Windows%2010%2B-lightgrey.svg)](#系统要求)

  **中文** · [English](README.en.md)
</div>

LumaFiles 是一个 Windows 文件管理器：标题栏里的标签页、可左右/上下拆分的双栏、Windows 原生图标与缩略图、Explorer 的右键菜单、几乎能预览一切的预览窗格，以及像 Everything 一样边打字边出结果的整机搜索。全部代码是 Rust，界面用 [GPUI](third_party/gpui/NOHRS.md) 绘制。

它把几件通常要装好几个软件才能凑齐的事放进了同一个窗口：文件浏览与批量操作、整机文件名搜索、快速启动面板（全局热键的磁贴面板）、QuickMain 分类菜单、启动任务、内嵌终端、主题与九种界面语言。

> **关于名字**：产品名、安装包与发布文件名都是 **LumaFiles**（`LumaFiles-Setup-*`、`LumaFiles-Portable-*`）；代码内部仍沿用旧名 `nohrs`（crate 名 `nohrs-*`、配置目录 `.config/nohrs`、日志文件 `nohrs.log.*`、索引服务名 `PrimeFilesIndexer`），部分历史资源也保留 `prime-files` 字样。这些都是同一个程序；自动更新同时识别新的 `LumaFiles-Setup-*` 与旧的 `PrimeFiles-Setup-*` 资产。

> **项目来源**：本仓库 [`lingchuanbo/luma-files`](https://github.com/lingchuanbo/luma-files) 基于 [CakeDev4k/prime-files](https://github.com/CakeDev4k/prime-files) 修改而来，安装包与便携版都在本仓库的 [Releases](https://github.com/lingchuanbo/luma-files/releases) 页发布。

---

## 目录

- [下载与安装](#下载与安装)
- [系统要求](#系统要求)
- [功能详解](#功能详解)
  - [窗口、标签页与窗格](#窗口标签页与窗格)
  - [浏览与视图](#浏览与视图)
  - [选择、排序与筛选](#选择排序与筛选)
  - [文件操作](#文件操作)
  - [预览](#预览)
  - [搜索](#搜索)
  - [位置、侧边栏与工作空间](#位置侧边栏与工作空间)
  - [快速启动面板](#快速启动面板)
  - [QuickMain 分类菜单](#quickmain-分类菜单)
  - [启动任务 autorun](#启动任务-autorun)
  - [Windows 集成](#windows-集成)
  - [外观与主题](#外观与主题)
  - [内嵌终端](#内嵌终端)
  - [多语言](#多语言)
  - [便携模式](#便携模式)
  - [更新、诊断与性能](#更新诊断与性能)
  - [插件系统（WASM 原生）](#插件系统wasm-原生)
- [键盘快捷键](#键盘快捷键)
- [命令行](#命令行)
- [配置文件](#配置文件)
- [从源码构建](#从源码构建)
- [项目结构](#项目结构)
- [测试与质量保障](#测试与质量保障)
- [参与翻译](#参与翻译)
- [常见问题](#常见问题)
- [文档索引](#文档索引)
- [规划中的功能](#规划中的功能)
- [许可证](#许可证)

---

## 下载与安装

发布页：<https://github.com/lingchuanbo/luma-files/releases/latest>

每个版本提供这些文件：

| 文件 | 说明 |
|---|---|
| `LumaFiles-Setup-<版本>.exe` | Inno Setup 安装包，只为当前用户安装，安装本身不需要管理员权限 |
| `LumaFiles-Portable-<版本>-x64.zip` / `-arm64.zip` | 便携版压缩包，解压即用，配置与数据都放在程序旁的 `userdata` 里 |
| `SHA256SUMS.txt` | 所有发布文件的 SHA-256，下载后可自行核对 |

安装包会按需补上缺少的组件：

- **Visual C++ 运行时**（`vcruntime140.dll`）：机器上没有时从 Microsoft 下载并安装；
- **Media Feature Pack**：Windows "N" 版没有 Media Foundation，程序会直接起不来，此时用 DISM 打开该功能；
- **7-Zip**：可选勾选，用于在预览里查看 `.rar`、`.7z`、`.iso`（不装也能用，只是这几类没有预览）；
- **索引服务**（`luma-files-indexer.exe`）：随包提供，只有在设置里打开"即时索引"时才安装到系统里。

安装包目前没有代码签名，Windows 可能提示"Windows 已保护你的电脑"。点 **更多信息 → 仍要运行** 即可；文件完整性请用 `SHA256SUMS.txt` 核对。安装向导的界面语言只有葡萄牙语和英语两种，装好后的程序界面语言可在设置里改（支持九种）。

### 系统要求

| 项目 | 要求 |
|---|---|
| 系统 | Windows 10 1903（10.0.18362）或更高，Windows 11 同样支持 |
| 架构 | x64（安装包与便携版）；ARM64 提供便携版 |
| 运行库 | Visual C++ 2015–2022 运行时（安装包会自动补） |
| 其他 | 需要桌面会话；不依赖浏览器、.NET 或外部运行环境 |

代码里保留了跨平台的抽象（服务层、CLI、存储层都能在非 Windows 上编译），但发布产物、界面与本文描述都以 Windows 为准。

---

## 功能详解

### 窗口、标签页与窗格

- **标签页**在标题栏里，可横向排布，也可像 Zen 浏览器那样改成**竖列**（左侧或右侧）；宽度可自适应或固定，可显示序号、图标、盘符，可限制标题长度，新标签可开在当前标签右侧。
- **双栏**：`Ctrl+\` 左右拆分（再按一次收起），`Ctrl+Shift+\` 上下拆分。两栏各有自己的标签页、历史与视图；可互换位置、可同步浏览同一目录，`F5`/`F6` 在栏间复制/移动。
- **会话恢复**：关闭时记住打开的标签页与所在文件夹，下次启动原样回来（可在设置里关掉）。
- **多窗口**：可再开一个资源管理器窗口，各自独立。
- **侧边栏、预览、终端**都可以停靠在列表的任意一侧，位置在设置里改。
- 窗口关闭可以只是**收到托盘**（复制等任务继续跑），托盘图标可换；可设为**随 Windows 启动**并最小化启动。

### 浏览与视图

- **视图连续缩放**：同一个缩放值从详细信息表格 → 树 → 列表 → 图标磁贴连续变化，`Ctrl+滚轮` 平滑调节，不用在几个固定模式之间切换。另有 **Miller 多列视图**（一列一个文件夹，选中的项目在右侧展开下一列）。
- **每个文件夹记住自己的视图**：排序、缩放、分组，改过之后在任何标签页、重启之后都保持；没改过的文件夹用默认值。
- **树视图**：文件夹就地展开，子项插到父项下方一层，选择、重命名、右键菜单和文件操作照常可用。
- **图标与缩略图**：走 Windows Shell，后台线程提取，按缩放级别选择合适的尺寸；音频文件在图标视图里可以直接显示**波形**。
- **分组**：按类型、日期、大小把列表切成带标题的段落。
- **自定义列**：除名称、类型、大小、修改时间外，可再挂一列由 Windows Shell 属性系统提供的列（`System.DateCreated`、`System.FileOwner`、`System.Video.FrameWidth`、`System.Author` 等 canonical name），也可配多列；列宽可拖、可自动适配，可设最大宽度。
- **文件类型着色**：用分号分隔的通配模式（`*.jpg;*.svg`、`README*`）给名称、类型标签、大小、日期上色，前面的规则优先。
- **状态角标**：Git/SVN 工作副本的状态、云盘文件（OneDrive 及其同族）是否已下载到本机，直接标在图标上。
- **目录实时跟随**：别的程序在你看的文件夹里新建、下载、删除、改名，列表自动更新，不必按 F5。
- **固定表头、斑马纹、选中描边、行高、平滑滚动、名称行数**等显示细节都在设置里。
- **地址栏**：面包屑单击进入，双击变成可编辑的完整路径；鼠标移到地址栏内才显示“复制路径”和“层级切换”按钮（移开隐藏；快捷键 `Alt+L` 随时可用），点击复制按钮复制当前文件夹完整路径。鼠标移到“此电脑”层级会列出全部驱动盘（含剩余/总容量，点击即进入该盘），移到其他路径层级会弹出该层文件夹列表（可切到同级目录），顶部输入框支持中文/简拼筛选（`Enter` 进入选中项，`Ctrl+Enter` 或底部按钮调用快搜继续搜该层及子文件夹）；点击 `…` 或层级切换按钮打开层级切换面板（面板内按 `1`–`9` 或方向键 + `Enter` 直达对应层级，不与 `Alt+数字` 切换标签冲突）。地址栏同时是一个"运行框"——输入 `> notepad` 启动程序，输入 URL 用浏览器打开，其余仍按路径处理。
- **此电脑**里每个盘显示容量卡片与侧边栏小进度条。
- **网络位置**：SMB 共享、映射盘、WebDAV 都能浏览。

### 选择、排序与筛选

- 框选（在空白处按下拖动）、`Ctrl+A`/`Ctrl+Shift+A`/`Ctrl+I` 反选、按扩展名一键选中同类文件、`Shift`/`Ctrl` 常规多选。
- 排序：名称、扩展名、大小、时间（各键可反序）。比较方式可选：按字符编码（小写/大写）或按系统语言的排序规则，并可把连续数字当数字比较（`2` 排在 `10` 前面）；也可以让文件夹在按日期/大小排序时仍按名称排列。
- **筛选栏**（`Ctrl+Shift+L`）：按文件类型与名称模式收窄当前文件夹，不影响搜索。
- **快速搜索条**：像 File Pilot 那样一个输入框，默认只过滤当前文件夹，`Ctrl+F` 切换成搜索当前文件夹及其子文件夹，结果边打边到。
- **忽略列表**：把某些名字排除在列表之外。

### 文件操作

- 复制、剪切、粘贴（`Ctrl+C`/`X`/`V`），**粘贴冲突**有完整解决对话框（替换/跳过/改名/全部应用）；跨盘移动自动处理。
- **删除分两档**：`Delete` 进回收站，`Shift+Delete` 永久删除（可要求二次确认）。回收站里的项目能看到原路径，可还原、可清空。
- **撤销 / 重做**（`Ctrl+Z` / `Ctrl+Y`）覆盖程序自己做过的操作；Windows 自带的撤销栈不可脚本化，所以这里另记一份。
- 重命名（`F2`，就地编辑）、新建文件夹（`F7`）、批量重命名（独立窗口：规则、预览、历史、事务式提交）。
- **拖放**：把文件拖到资源管理器、桌面、Premiere、浏览器上传框；也能把文件拖进列表或拖到某个文件夹上。
- **长任务反馈**：复制/移动/删除/压缩有进度、可暂停、可取消、可限速，进度同时显示在任务栏按钮上。
- **计算哈希**：右键算 MD5/SHA-1/SHA-256，一行一个结果进剪贴板。
- **整理文件夹**：按 `[organize]` 规则把当前文件夹里的东西移进子目录（`{ext}`、`{year}`、`{month}`、`{kind}` 模板），先预览再应用，可撤销。
- **压缩与解压**：最大压缩 7z、快速/最大压缩 ZIP、仅压缩所选为 7z、解压到同名文件夹。解压由随包的 HatchZip 完成，没装 7-Zip 也能用；`.rar`、`.7z`、`.iso` 的浏览与预览则借 7-Zip。
- **暂存架（Shelf）**：把路径暂存起来（存的是路径不是副本），作为窗口里的一个"位置"打开，跨重启保留。
- **常用目录**：侧边栏收藏 + `Ctrl+D` 目录菜单（Total Commander 风格，可自己建子菜单）。

### 预览

预览有两个入口：停靠在列表一侧的**预览窗格**（下表中的格式都在这里显示），以及**独立进程** `LumaPreview.exe`。后者既能单独开一个窗口显示某个文件，也能只解码一帧交回主窗口，把画面嵌成列表上方的卡片（内嵌预览）——解码放在独立进程，是为了第三方解码器崩溃时只损失预览，不损失文件管理器。

| 类型 | 能力 |
|---|---|
| 图片 | 按面板尺寸从文件本身解码；PNG、JPEG、GIF、BMP、SVG、WebP、TIFF、AVIF 等 |
| 视频 / 音频 | Windows Media Foundation（与"电影和电视"同一个引擎），硬件解码；音频显示波形，视频/音频打开即播 |
| PDF | `Windows.Data.Pdf` 在后台线程逐页渲染，第一页先出 |
| 3D 模型 | OBJ、STL、glTF、FBX，自带的 CPU 光栅器绘制，拖动旋转、滚轮缩放、双击复位 |
| 文档 | Word、OpenDocument、RTF 以及 Windows Search 能读的格式，按 Markdown 视图排版显示（标题、列表、表格、粗斜体） |
| 创意软件文件 | Photoshop（.psd/.psb）、Illustrator（.ai）、Affinity（.af/.afphoto/.afdesign/.afpub）、Premiere（.prproj）、After Effects（.aep/.aepx） |
| 文本 / 代码 / Markdown | 带语法高亮 |
| 压缩包 | 像文件夹一样浏览（`arc:` 地址），可进入子目录 |
| 文件夹 | 列出内容 |
| 声音悬停试听 | 鼠标停在音频文件上就播放，延迟可调 |

### 搜索

搜索分三层，互不干扰：

1. **过滤当前文件夹**：快速搜索条直接过滤屏幕上的列表，`Ctrl+Alt+F` 打开独立的搜索窗口并锁定当前文件夹。
2. **搜索子文件夹**（`Ctrl+F`）：当前文件夹及其所有子文件夹，按名称匹配，结果流式返回。
3. **整机搜索**（Everything 风格，`Ctrl+Alt+E` 在列表下方，`Ctrl+Shift+F` 打开独立搜索窗口）：边打字边列出整台电脑固定盘上的名字。

整机搜索的查询语法照搬 Everything：

| 写法 | 含义 |
|---|---|
| `报告 2026` | 多个词同时命中（AND，不要求相邻） |
| `*.webp`、`IMG_?` | 文件名通配 |
| `-草稿`、`-*.tmp` | 排除 |
| `D:\Downloads\素材` | 路径：命中该目录本身及其下一切，可只写一部分，末尾 `\` 可省 |
| `"D:\My Files"` | 带空格的路径用引号 |
| `regex:^IMG_\d+` | 正则（Rust `regex` 语法，默认不区分大小写，`-regex:` 取反） |
| `ext:pdf`、`size:>2MB`、`date:today`、`folder:` | 类型/大小/时间/范围的筛选器，可与上面任意组合（关键字同时接受英语与葡萄牙语写法） |

名字从哪来，取决于"索引来源"：

- **本程序自建索引**：启动时（或在需要时）遍历固定盘，把名字放进内存索引；无服务时超过 6 小时重建一次。
- **NTFS 即时索引服务**（`luma-files-indexer.exe`）：读 NTFS 的 **MFT**（主文件表）拿全盘名字，再用 USN 变更日志维护增量，和 Everything 的做法一致。首次扫描以秒计（冷启动整盘遍历要几分钟），之后每 30 分钟重读一次；装在系统里，需要管理员权限，安装与开关都在设置 › 搜索的“高级”标签页里。
- **复用 Everything 的索引**：装了 Everything 时可以通过它的 SDK（`dll` 目录里的 `Everything*.dll`）直接读它的索引，自己不建。

**拼音首字母**：`wjj` 能找到"文件夹"，`gz` 能找到"工作"——只匹配首字母，不匹配整音节（与 Total Commander 的习惯一致）。

**排除规则**（设置 › 搜索的“磁盘”与“排除项”标签页，写入 `search.toml`）：按盘开关参与搜索、排除隐藏项/系统项、排除系统文件夹（Windows 目录、临时文件、旧版 Windows 等六类）、排除文件夹、排除模式（`*.tmp`、`*/node_modules/*`）、"只保留这些文件"与"排除这些文件"两组掩码。所有规则都是**查询时过滤**：改完下一次按键就生效，不重建索引、不重启服务。

**独立搜索窗口**：`Ctrl+Shift+F` 打开，也可以在任何程序里连按两次 Ctrl 呼出（设置 › 搜索，可关）；窗口默认置顶（设置 › 搜索 的“保持在最前”可关）。结果旁的筛选器栏照 Everything 的筛选器做：默认选中“所有”，关闭窗口时记住当时选中的筛选器、下次打开恢复；搜索框里输入 `@` 弹出筛选器，选中的那个（一次一个）显示成搜索框左边的彩色按钮（鼠标移上去有 ×，空框按 Backspace 也能去掉），按下“视频”再输入“猫”就只在视频里找，“文件夹”“图片”等同理；筛选器可以在设置里增删改，各有自己的颜色、匹配方式、排序和快捷键。开始菜单里的程序列在最佳匹配之后（输入程序名或拼音），常去的文件夹排在前面；结果上方可用排序方式（相关性/名称/修改日期/大小/类型/路径，另有方向和文件夹置顶）与分组依据（匹配程度/类型/日期/所在文件夹/大小）切换。详见 [`docs/search-index-settings.md`](docs/search-index-settings.md)。

### 位置、侧边栏与工作空间

- **侧边栏**读的是 Windows Shell：快速访问（固定的在前，常用的在后）、此电脑下的各盘（带 Explorer 里的名字）、网络。
- **回收站**是窗口里的一个"位置"，不是浮层：地址栏显示它，列表位置显示里面每一项以及它原来在哪。
- **暂存架**同样是一个"位置"。
- **工作空间**：把常用文件夹收进一个工作空间，打开时以卡片显示（名称、来源文件夹、里面有多大、上次修改时间），末尾有卡片可以继续拖文件夹进来；卡片可换图标。
- **最近访问**：`Alt+↓` 打开最近去过的文件夹。

### 快速启动面板

一个全局热键（默认 `Ctrl+Alt+Space`）召唤的磁贴面板，类似手机桌面或 Launchpad：

- **网格或列表**两种布局，格子大小、图标尺寸、是否画格子边框、是否显示名称提示、列数都可调。
- **分组**：每个分组是一屏，可自定义名称；分组内的项目按槽位排布。
- **项目类型**：程序、文件夹、文件、URL、UWP 应用、命令（`cmd`/`pwsh`/`powershell`/`python` 脚本，可隐藏窗口、可保留控制台）、分组引用。
- **动态分组**：`source = "folder:<路径>"` 自动列出某个目录的顶层内容；`recent` / `most_used` 按使用记录生成。
- 窗口行为：自动隐藏、置顶、启动后关闭、重复启动时"激活/新开/询问"。
- 配置在 `quicklaunch.toml`，界面改完立即热加载；命令行也能管理（`noh quick-launch`，见下文"命令行"）。
- 另有一个独立的**启动器窗口**（`LumaFiles.exe launcher`，带全局热键与结果排序），它属于早期的"启动器"这一支柱，界面上的主要入口仍然是快速启动面板与 QuickMain。

### QuickMain 分类菜单

另一个全局热键（默认 `Alt+G`）召唤的**分类菜单**，面向"对当前选中项执行某个命令"的场景（类似 Total Commander 的右键扩展菜单）：

- 菜单是一棵树：分类 → 分类 → 命令，一次显示一层，键盘或鼠标逐层进入；每个分类可以有自己的全局热键。
- 命令里可用占位符：`%P`（完整路径）、`%N`（文件名）、`%S`（选中项，多个则逐项）、`%E`（扩展名）、`%D`（所在目录）、`%T`（临时目录）等；路径里可写 `%NAME%` 环境变量与 `{luma}`/`{config}`/`{portable}`。
- 可视化编辑器：左侧整棵菜单、中间子项列表、右侧属性，另有"测试打开"。
- 菜单存在 `quickmain.toml`；在设置 › 高级里可以整体关掉（关掉即释放全局热键）。

### 启动任务 autorun

`autorun.toml` 里的一串任务，在窗口就绪后按顺序执行一次：

- 六种任务类型：`delay`（等待）、`set_env`（设置环境变量，对本次运行全程有效，QuickMain 与快速启动也能读到）、`run`（启动程序，可带参数、工作目录、管理员权限）、`config_set`（写一个配置项）、`load_plugin` 与 `action`（目前只解析并保留，尚未执行）。
- 每个任务可以指定"失败时是否继续执行后面的任务"（默认继续），也可以单独禁用。
- 可以**从 Total Commander 的 `autorun.cfg` 导入**。
- 设置 › 高级里只有一个总开关（`[advanced] autorun_enabled`），文件本身可以手写，也可用设置页的列表编辑器改。

### Windows 集成

全部在 设置 › Windows 集成 里，逐项可开可关：

- **默认文件管理器**（可选）：接管文件夹、驱动器、`Win+E` 与任务栏的资源管理器按钮，让它们都开到 LumaFiles；卸载时会写回注册表，把文件夹还给 Explorer。
- **Listary**（可选）：让 Listary 打开的文件夹进 LumaFiles（Listary 6 没有命令行/API，这里改它自己的 JSON 并重启它）；卸载时会自动还原。
- **其他程序里的"打开所在位置"**：QQ、微信、WPS、Premiere 的"在文件夹中显示"、浏览器的"在文件夹中显示"、`explorer /select,...`，都会落到 LumaFiles 的窗口里。
- **文件对话框辅助**：在别的程序的"打开/保存"对话框下方挂一条跳转栏，可以跳到 LumaFiles 里正在浏览的目录，或把选中的文件交给对话框。
- **任务栏跳转列表**：三个任务——显示窗口、搜索整台电脑、打开快速启动。
- **右键菜单**：列表里右键出来的是 Windows 原生菜单（含"发送到""属性"等）加上 LumaFiles 自己的条目；每一行显示与否、顺序、三个预设（`full`/`standard`/`slim`，或 `custom` 手工调整）都在设置 › 右键菜单里。
- **单实例**：`LumaFiles.exe <路径>` 在已运行时把路径交给现有窗口，开成新标签，而不是再起一个进程。
- **托盘**：常驻通知区，菜单可唤回窗口或退出。

### 外观与主题

- 亮/暗/跟随系统三种模式，强调色（预设色或任意 `#rrggbb`，带取色轮），内容区背景色。
- **主题文件**：写一个只包含想覆盖字段的 TOML（示例见 [`docs/themes/forest.toml`](docs/themes/forest.toml)），在 `[theme] file` 里指向它，其余沿用主配置。
- 整个界面的字体可按已安装字体名指定；图标包可切换。
- **空间热力图**：文件夹体积的树状图，可按体积或按文件类型着色，三档体积阈值与四种颜色都可调。
- **紧凑模式**（Zen 浏览器风格）：标签页、标题栏、侧边栏、预览、底部状态栏都藏起来，鼠标贴到窗口边缘才滑出；可逐项选择藏哪些、是否覆盖在列表之上、显示/隐藏延迟、动画时长、边缘触发宽度、圆角边框粗细。

### 内嵌终端

每个标签页可以带一个终端（`Ctrl+'` 或 ``Ctrl+` ``），在标签页所在的文件夹启动，停靠在窗格的一侧。终端跑在 Windows 伪控制台（ConPTY）里，输出由 `alacritty_terminal` 解析成字符网格再绘制；shell 优先用 PowerShell 7（`pwsh.exe`），没有则退回 Windows PowerShell。

如果只是想在这个文件夹里开一个外部窗口，快捷键表里还有"在命令提示符中打开文件夹"与"在 PowerShell 中打开文件夹"两个命令（默认无键位，可自行绑）。

### 多语言

界面文字支持九种语言：葡萄牙语、英语、西班牙语、法语、德语、意大利语、俄语、日语、简体中文。默认跟随 Windows 的区域格式，可在 设置 › 常规 里固定。

### 便携模式

设置 › 关于 › 存储 里可以切到便携模式：配置、数据库、索引缓存、日志全部搬到程序旁的 `userdata` 目录，整个文件夹拷走就是一份完整的安装（发布页的 `LumaFiles-Portable-*.zip` 已经这样配好）。切换时会把已有配置与数据复制过去，不覆盖目标位置已有的文件；缓存与历史日志不搬（它们都能重建）。

### 更新、诊断与性能

- **自动更新**：只有安装版会自我更新（靠 exe 旁边的 `unins000.exe` 判断，从 `target\` 跑出来的开发版永远不会覆盖自己）。启动时查 GitHub 最新发布，发现新版本就在后台下载安装包并用 `SHA256SUMS.txt` 校验，校验不过就丢弃；然后在关闭程序时静默安装，或在 设置 › 关于 里点"立即更新"（带 `/RELAUNCH=1` 自动重开）。可在同一处关闭。网络走 Windows 自带的 `curl.exe`，不额外引入 HTTP 栈。
- **运行日志**：默认关闭，在 设置 › 关于 › 运行日志 打开；开启后按天滚动写入 `nohrs.log.<日期>`（大小上限、保留总量可配），崩溃另写 `panic.log`。文件位置：安装版在 exe 同目录，便携版在 `userdata\logs`。
- **速度测试**：设置 › 关于 里可跑一组固定操作（创建、列目录、复制、算哈希），给两台机器或两个版本做对比。
- **性能基准**：仓库里有 criterion 基准（目录列表、存储层），见 [测试与质量保障](#测试与质量保障)。

### 插件系统（WASM 原生）

- **Total Commander 插件**：Windows 上通过 `luma-tcbridge.exe` 桥接进程支持 WFX / WLX / WDX 插件（64 位），可在设置 › 插件 里添加与管理，插件文件系统会出现在侧边栏。
- **WASM 原生插件**：`nohrs-plugin-host` 用 wasmtime 运行 `lumafiles:plugin@0.2.0` 组件，分三类：
  - **内容插件（列）**：`[[wasm]]` 列参与列选择与取值，支持慢值重试、编辑/热加载；自带 `noh plugin new/build/test/dev` 与示例 `linecount`（`Lines`）。
  - **查看器插件**：F3 优先用 WASM viewer 打开文本、表格、图像与分页文档（独立窗口，Esc/N/P/F2、PageUp/PageDown）；示例 `textpeek`、`pixpeek`、`pagepeek`；也能生成缩略图。
  - **文件系统插件**：`\\<根名>` 出现在侧边栏，支持浏览、导航、图标、预览、F3 下载本地副本、新建/重命名/删除/复制/移动/剪切；传输有字节进度、支持中途暂停/取消；示例 `samplefs`。网络型插件可通过 `[permissions] sockets = ["host:port"]` 申请出站 TCP 白名单（无规则则网络全禁；HTTP/UDP 尚未支持）。
- **打包与分发**：`noh plugin keygen`、`pack`（恒写 SHA-256 校验，可选 Ed25519 签名）、`install`（本地 `.lfp` / HTTPS URL / 仓库）、`verify`、`trust/untrust/keys`、`list`、`update --check` / `update`、`rollback`、`uninstall`、`repo add/list/remove/refresh`、`search`；设置页“原生 WASM 插件”卡片可安装 `.lfp`、查看版本/来源/签名/上一版本，并执行更新…/回滚/卸载。详见 [docs/wasm-plugins.md](docs/wasm-plugins.md)。
- **安全**：每个 guest 调用有默认 10 秒看门狗（死循环不会挂住界面；暂停不计入超时），超时后自动丢弃并重开；篡改或签名不符的 `.lfp` 会被拒绝，旧安装保持不变；未签名包仍可安装但会明确警告。TS/Python 模板、临时面板、拖出资源管理器与 Plugin Store 仍在规划中。

---

## 键盘快捷键

默认键位如下，全部可以在 设置 › 快捷键 里改，或写进 `config.toml` 的 `[keybindings]`（值为空字符串表示解绑；同一个键被两个命令占用时会提示冲突）。

### 文件

| 按键 | 命令 |
|---|---|
| `Ctrl+C` | 复制 |
| `Ctrl+X` | 剪切 |
| `Ctrl+V` | 粘贴 |
| `F2` | 重命名 |
| `Ctrl+Z` | 撤销 |
| `Ctrl+Y` | 重做 |
| `F1` | 刷新文件夹 |
| `F5` | 复制到另一栏 |
| `F6` | 移动到另一栏 |
| `Ctrl+Shift+N` | 复制文件名 |
| `Ctrl+Shift+M` | 复制文件名（不含扩展名） |
| `Ctrl+Shift+C` | 复制文件路径 |
| `Ctrl+Alt+Shift+C` | 复制所有自定义列内容 |
| — | 复制文件名和完整路径 |
| `Alt+D` | 聚焦地址栏 |
| `Alt+L` | 打开/关闭地址栏层级切换面板（面板内按 `1`–`9` 直达第 1–9 层） |
| `Alt+Shift+Z` | 打开桌面文件夹 |
| `Delete` | 移到回收站 |
| `Shift+Delete` | 永久删除 |
| `F7` | 新建文件夹 |
| `Alt+↑` | 转到上一级文件夹 |
| `Alt+↓` | 最近访问 |
| `Ctrl+D` | 常用目录菜单 |
| `Ctrl+Shift+S` | 发送到暂存架 |
| — | 打开暂存架 |
| — | 整理文件夹 |
| — | 在新进程预览 |
| — | 内嵌预览（独立进程） |
| `Ctrl+Shift+7` | 最大压缩为 7z |
| `Ctrl+Shift+8` | 快速压缩为 ZIP |
| `Ctrl+Shift+9` | 最大压缩为 ZIP |
| `Ctrl+Shift+0` | 压缩所选项目为 7z |
| `Ctrl+E` | 解压到同名文件夹 |

### 选择和搜索

| 按键 | 命令 |
|---|---|
| `Ctrl+Shift+P` | 命令面板 |
| `Ctrl+A` | 全选 |
| `Ctrl+Shift+A` | 取消全选 |
| `Ctrl+I` | 反选 |
| `Alt+=` | 选择相同扩展名的文件 |
| `Ctrl+F` | 搜索子文件夹 |
| `Ctrl+Alt+E` | 搜索整台电脑 |
| `Ctrl+Shift+F` | 搜索（独立搜索窗口；连按两次 Ctrl 也能呼出） |
| `Ctrl+Alt+F` | 在此文件夹中搜索 |
| `Ctrl+Shift+L` | 筛选栏 |
| `Ctrl+0` | 选择显示文件类型 |
| `Ctrl+9` | 显示所有文件 |
| `Ctrl+1` | 按文件名排序 |
| `Ctrl+2` | 按扩展名排序 |
| `Ctrl+3` | 按大小排序 |
| `Ctrl+4` | 按时间排序 |

### 标签页和窗格

| 按键 | 命令 |
|---|---|
| `Ctrl+T` | 新建标签页 |
| `Ctrl+W` | 关闭标签页 |
| `Ctrl+\` | 左右拆分或关闭 |
| `Ctrl+Shift+\` | 上下拆分 |
| `Ctrl+Alt+1` | 转到窗格 1 |
| `Ctrl+Alt+2` | 转到窗格 2 |
| `Ctrl+]` / `Tab` | 下一个窗格 |
| `Ctrl+[` / `Ctrl+Shift+Tab` | 上一个窗格 |
| `Ctrl+Tab` | 左右栏互换 |
| `Shift+]` | 下一个标签 |
| `Shift+[` | 上一个标签 |
| `Ctrl+P` | 标签菜单 |
| `Alt+P` | 自定义列菜单 |
| `Ctrl+→` | 把当前标签发送到右侧栏 |
| `Ctrl+←` | 把当前标签发送到左侧栏 |
| `Ctrl+Shift+→` | 在右侧栏打开当前文件夹 |
| `Ctrl+Shift+←` | 在左侧栏打开当前文件夹 |
| `Ctrl+B` | 显示或隐藏侧边栏 |
| `Alt+Q` | 显示或隐藏预览窗格 |
| `Ctrl+'` / ``Ctrl+` `` | 显示或隐藏标签页的终端 |

### 显示

| 按键 | 命令 |
|---|---|
| `Ctrl+/` | 显示所有快捷键 |
| `Ctrl+=` | 放大 |
| `Ctrl+-` | 缩小 |
| `Ctrl+Alt+0` | 默认缩放 |

### 在其他程序中打开

这三个命令默认没有键位，可从右键菜单、命令面板或设置页里自己绑：

- 在命令提示符中打开文件夹
- 在 PowerShell 中打开文件夹
- 在 Windows 资源管理器中打开文件夹

> 另外：空格键在列表上打开"快速查看"卡片（再按一次收起），`Ctrl+Shift+F` 在任意程序里唤起整机搜索（这一条是全局热键）。

---

## 命令行

### `LumaFiles.exe`

| 命令 | 说明 |
|---|---|
| `LumaFiles.exe [路径]` | 打开文件夹，或打开文件所在文件夹并选中它；已有实例时开成新标签 |
| `LumaFiles.exe open <路径>` | 同上，显式写法 |
| `LumaFiles.exe current-path` | 打印当前活动标签的文件夹（需要窗口在运行） |
| `LumaFiles.exe launcher` | 只打开启动器窗口，不打开资源管理器 |
| `LumaFiles.exe quick_launcher` | 打开/收起快速启动面板（也接受 `-quick_launcher`、`--quick-launcher` 等写法） |
| `LumaFiles.exe search` | 打开/收起独立搜索窗口（也接受 `-search`） |
| `LumaFiles.exe config <子命令>` | 配置管理，见下 |
| `LumaFiles.exe --theme dark` / `--accent "#3b82f6"` | 本次运行覆盖主题/强调色 |
| `LumaFiles.exe --background` | 最小化启动（随 Windows 启动时用） |

`config` 子命令：

```powershell
LumaFiles.exe config show      # 打印合并后的完整配置（JSON：默认值 < 文件 < 环境变量 < 命令行）
LumaFiles.exe config edit      # 用 $EDITOR 打开 config.toml（不存在则创建）
LumaFiles.exe config validate  # 校验 config.toml，报告解析错误与警告
LumaFiles.exe config schema    # 输出 config.toml 的 JSON Schema
LumaFiles.exe config path      # 打印 config.toml 的完整路径
LumaFiles.exe config reset     # 重置为默认（先备份现有文件）
```

### `noh`（命令行工具）

`noh` 是终端侧的入口，与 GUI 共用同一套文件操作实现。它不随安装包分发，从源码构建：

```powershell
cargo build --release -p nohrs-cli
# 产物：target\release\noh.exe
```

| 命令 | 作用 |
|---|---|
| `noh rm [参数] <路径...>` | 默认**移到回收站**的删除，可作为 `rm` 的前置；`--permanent` 才真删 |
| `noh restore [名称/路径]` | 从回收站还原；不带参数时还原最近一件 |
| `noh trash list` / `purge` / `empty` | 列出、按条件彻底删除、清空回收站 |
| `noh log show` / `path` / `clear` | 读回程序自己的滚动日志（`--ops` 只看已完成操作的耗时，`--json` 给 `jq`） |
| `noh quick-launch list` / `add` / `remove` / `run` / `check` / `apps` | 命令行管理快速启动面板（别名 `noh ql`） |
| `noh doctor` | 检查 `noh rm` 依赖的各个部件是否就位 |
| `noh shim install` / `uninstall` / `status` | 用符号链接把 `noh` 放到系统命令之前（`shim` 依赖符号链接，主要在 Linux/macOS 上使用；Windows 上把 `noh.exe` 所在目录加进 `PATH` 即可） |
| `noh completions <shell>` | 生成 bash/zsh/fish 补全脚本 |
| `noh plugin probe <dll>` | 仅 Windows：把 Total Commander 内容插件（`.wdx64`）载入桥接进程以检查其字段（加 `--file <文件>` 还打印该文件的字段值） |

`noh rm` 的要点：`-f` 不等于"永久删除"（`rm -rf build/` 照样进回收站，真要删得写 `--permanent`）；`.`、`..` 与根目录一律拒绝；符号链接只删链接本身；失败的项目不影响其余项目继续处理，退出码为 1。

---

## 配置文件

### 位置

程序按 XDG 风格解析路径（Windows 上取 `%USERPROFILE%` 作为 home）：

| 内容 | 安装版 | 便携版 |
|---|---|---|
| 配置 | `%USERPROFILE%\.config\nohrs\` | `userdata\`（exe 旁） |
| 数据（数据库、状态） | `%USERPROFILE%\.local\share\nohrs\` | `userdata\data\` |
| 缓存（索引、图标） | `%USERPROFILE%\.cache\nohrs\` | `userdata\cache\` |
| 状态（会话等） | `%USERPROFILE%\.local\state\nohrs\` | `userdata\state\` |
| 运行日志 | exe 同目录 | `userdata\logs\` |
| 进程间通信端点 | `%LOCALAPPDATA%\nohrs\` | `userdata\runtime\` |

`XDG_CONFIG_HOME`、`XDG_DATA_HOME`、`XDG_CACHE_HOME`、`XDG_STATE_HOME` 若被设为绝对路径则优先使用。

### 文件组成

| 文件 | 内容 |
|---|---|
| `config.toml` | 常规：界面、文件列表、标签页、窗格、快捷键、右键菜单、打开方式、整理规则、高级开关 |
| `appearance.toml` | 主题、强调色、背景、文件类型颜色、空间热力图 |
| `search.toml` | 索引来源、参与搜索的磁盘、排除规则、搜索后端 |
| `quicklaunch.toml` | 快速启动面板的窗口、分组与项目 |
| `quickmain.toml` | QuickMain 菜单树 |
| `autorun.toml` | 启动任务 |

分文件只是为了让界面改动不覆盖 `config.toml` 里手写的注释；缺失的分文件是正常的，加载时会以它们覆盖 `config.toml` 中同类设置。

### 常用片段

```toml
# config.toml
schema_version = 1

[ui]
app_name = ""                    # 窗口标题；留空显示 LumaFiles
default_sort = "name"            # "name" | "modified" | "size" | "kind"
default_sort_descending = false
show_hidden = false
font_family = ""                 # 例如 "Microsoft YaHei UI"；留空用系统字体
property_columns = []            # 例如 ["System.DateCreated", "System.FileOwner"]
file_type_colors = [
  { pattern = "*.webp;*.svg", color = "#ff8800" },
  { pattern = "README*",      color = "#22aaff" },
]

[keybindings]
copy = "ctrl-shift-c"            # 改成别的键
trash = ""                       # 空字符串 = 解绑
```

```toml
# config.toml —— 双击一个文件时用哪个程序打开
[explorer.open_with]
force_external_modifier = "ctrl" # 有内链规则时，按住它临时改用系统默认程序

[[explorer.open_with.rule]]
id = "rule-psd"
extensions = ["psd", "psb"]      # 不含点号；"" 表示无扩展名的文件
enabled = true
program = "%LumaFiles%\\tools\\photopea.exe"
args = "%S"                      # 占位符 %P %N %S %E %P%S（所有选中文件的全路径）；留空等同 "%S"
cwd = ""                         # 留空 = 程序所在目录
run_mode = "normal"              # "normal" | "hidden" | "minimized"
elevated = false
```

```toml
# config.toml —— 整理文件夹
[organize]
rules = [
  { name = "照片按月", extensions = ["jpg", "png"], into = "照片/{year}/{month}" },
  { name = "大文件",   min_size_kib = 102400,       into = "大文件" },
  { name = "旧视频",   extensions = ["mp4"], older_than_days = 365, into = "旧视频" },
]
```

```toml
# appearance.toml —— 空间热力图
[space_map]
color = "size"                                    # "size" 按体积 | "kind" 按类型
bands_gb = [10, 5, 1]                             # 三档阈值，必须递减
colors = ["#ef4444", "#f97316", "#fb923c", "#22c55e"]
```

```toml
# search.toml —— 整机搜索的范围与排除
[indexing]
source = "auto"          # "auto" | "prime-files" | "everything"
volumes = []             # 例如 ["C:", "D:"]；空 = 所有固定盘

[indexing.exclude]
enabled = true           # 下面几项的开关
hidden = false
system = false
paths = ["C:\\Temp"]     # 整棵排除的文件夹
globs = ["*.tmp", "*/node_modules/*"]
include_only = []        # 只保留的文件掩码
masks = ["*.tmp"]        # 排除的文件掩码
```

```toml
# config.toml —— 高级
[advanced]
autorun_enabled = false  # 启动时执行 autorun.toml
quickmenu_enabled = true # QuickMain 菜单；关掉会释放它的全局热键
```

### 校验、Schema 与热加载

- 语法错误不会让程序起不来：用默认配置启动，并在状态栏说明原因与文件位置；未知键只警告；`schema_version` 比程序新时提示可能需要更新版本。
- 提交在仓库里的 JSON Schema：[`docs/config.schema.json`](docs/config.schema.json)、[`docs/quicklaunch.schema.json`](docs/quicklaunch.schema.json)，在 VS Code（Even Better TOML 扩展）里可补全与校验。
- 重新生成（输出与提交内容逐字节一致，仓库里有单元测试盯着）：

  ```powershell
  cargo run -p nohrs-core --example schema > docs/config.schema.json
  cargo run -p nohrs-core --example quicklaunch_schema > docs/quicklaunch.schema.json
  ```

- **热加载**：主题、外观、文件列表相关、搜索与索引设置改完立即生效；`[keybindings]` 与诊断日志设置需要重启。

---

## 从源码构建

### 环境

- [Rust](https://rustup.rs)（stable，`rust-toolchain.toml` 会锁定；`rust-version = "1.95"`）
- Windows 10/11 + MSVC 工具链（`x86_64-pc-windows-msvc`，ARM64 为 `aarch64-pc-windows-msvc`）
- 可选：Inno Setup 6（打安装包）、Python 3（重新生成图标与 i18n 表）

### 构建命令

```powershell
# 日常开发：release 配置，增量、多 codegen unit，重编快
cargo build --release -p nohrs -p nohrs-indexer

# 发布用：dist 配置，单 codegen unit + fat LTO，体积更小、跑得更快
cargo build --profile dist -p nohrs -p nohrs-indexer

# 直接跑
cargo run --release -p nohrs

# 命令行工具
cargo build --release -p nohrs-cli
```

产物：

| 文件 | 说明 |
|---|---|
| `target\<profile>\LumaFiles.exe` | 主程序 |
| `target\<profile>\LumaPreview.exe` | 独立进程预览（与主程序同一个 crate，第二个 bin） |
| `target\<profile>\luma-files-indexer.exe` | NTFS 索引服务 |
| `target\<profile>\noh.exe` | 命令行工具 |

两个 profile 的分工写在 `Cargo.toml` 里：`release` 服务日常重编，`dist` 是安装包真正发布的那个。

### 编译脚本

| 脚本 | 作用 |
|---|---|
| `iniciar-nohrs.bat` | 关掉正在运行的 LumaFiles（先正常退出以保存标签页）→ `cargo build --release -p nohrs` → 启动 |
| `compilar.bat` | 编译 `LumaFiles.exe` 与 `luma-files-indexer.exe`（`release` 配置） |
| `compilar.bat dist` | 用 `dist` 配置编译到 `target\dist`，并把 `target\release\dll`（Everything SDK）与 `target\release\tools`（HatchZip）复制过去，供安装包使用 |

### 打安装包

```powershell
& "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" `
  /DAppVersion=0.4.0 `
  /DExeSource=..\target\dist\LumaFiles.exe `
  /DIndexerSource=..\target\dist\luma-files-indexer.exe `
  /DPreviewSource=..\target\dist\LumaPreview.exe `
  installer\luma-files.iss
```

`installer\luma-files.iss` 里有全部细节：只为当前用户安装（`PrivilegesRequired=lowest`）、`MinVersion=10.0.18362`、按需下载 VC++ 运行时与 7-Zip、在 N 版上用 DISM 打开 Media Feature Pack、把索引服务复制到程序目录并在卸载时反安装、卸载时把文件夹与 Listary 还给 Explorer。

### 发布流程

`.github/workflows/release.yml`：推送 `v*` 标签（标签必须等于 `v<workspace 版本>`）时，在 `windows-latest` 与 `windows-11-arm` 上构建，产出 x64/ARM64 便携包与 x64 安装包，生成 `SHA256SUMS.txt`，可选提交 VirusTotal 扫描，最后以 `installer/RELEASE_NOTES.md` 作为发布说明发布（标签里带 `-` 的标记为预发布）。手动触发时只上传构建产物，不发布。

### 第三方补丁

仓库内含一份 [gpui](https://github.com/zed-industries/zed) 0.2.2 的副本（`third_party/gpui`），带一个针对 Windows 拖放的修复：不修的话把文件从窗口里拖出去再拖回自己的窗口会崩。改动说明在 [`third_party/gpui/NOHRS.md`](third_party/gpui/NOHRS.md)。

图标由 `assets/icon/make_icon.py` 生成（`.ico` 与 `.png`），`crates/nohrs/build.rs` 把图标与版本信息编进 exe。

---

## 项目结构

### crate 一览

| crate | 职责 |
|---|---|
| `nohrs` | 可执行程序：`LumaFiles.exe` 与 `LumaPreview.exe`，负责启动序列与各模块的接线 |
| `nohrs-cli` | `noh` 命令行工具（无 GUI 依赖，可在非 Windows 上构建与测试） |
| `nohrs-core` | 配置（4 层覆盖、Schema、分文件）、错误类型、i18n 表、快捷键表、日志、窗口类名 |
| `nohrs-models` | 纯数据类型（`FileEntry` 等），不依赖其他 crate |
| `nohrs-services` | 文件系统：列目录、复制/移动/重命名/删除/回收站、空间统计、暂存架、整理规则、传输进度；搜索；启动项；语法高亮；启动任务 |
| `nohrs-store` | 持久化：SQLite（元数据、历史、回收站台账）+ redb（键值：会话、标签、窗口位置） |
| `nohrs-ui` | GPUI 组件、主题、图标资源、窗口外观 |
| `nohrs-pages` | 页面层：资源管理器（含全部浏览/操作/预览/搜索）、设置页、快速启动、独立搜索窗口、托盘、更新器、终端、多窗口 |
| `nohrs-launcher` | 独立启动器窗口：全局热键、结果排序、搜索框 |
| `nohrs-quickmain` | QuickMain 分类菜单：配置、编辑器、热键、占位符展开、运行 |
| `nohrs-indexer` | NTFS 索引服务 `luma-files-indexer.exe` 与客户端（MFT 解析、USN 增量、管道协议、拼音） |

### 分层与依赖方向

```text
        nohrs (bin)                nohrs-cli (noh)
            │                          │
   ┌────────┼─────────┐                │
   ▼        ▼         ▼                │
 pages   launcher   quickmain          │
   │        │         │                │
   └────────┴────┬────┘                │
                 ▼                     ▼
            ┌─────────┐          ┌──────────┐
            │   ui    │          │ services │
            └────┬────┘          └────┬─────┘
                 │                    ▼
                 │              ┌──────────┐
                 │              │  store   │
                 │              └────┬─────┘
                 └────────┬──────────┘
                          ▼
                     ┌─────────┐
                     │ models  │
                     └────┬────┘
                          ▼
                     ┌─────────┐
                     │  core   │
                     └─────────┘
```

规则：只允许向下依赖；`models` 与 `core` 不反向依赖；页面之间不横向引用，需要共享的逻辑下沉到 `services` 或 `store`。

### 几条关键数据流

- **列目录**：点击文件夹 → 页面在后台线程调 `services::fs::list_dir` → `Vec<FileEntry>` 经通道回到前台 → 更新列表并重绘。
- **整机搜索**：输入 → 防抖 → 名字来源（内存索引 / 索引服务管道 / Everything SDK）→ 查询时按排除规则过滤 → 结果流式刷新列表或独立窗口。
- **预览**：页面发现选中项变化 → 起 `LumaPreview.exe`（或复用它）→ 子进程解码并把画面/帧交回主进程绘制，主进程只负责显示。
- **文件操作**：操作在服务层执行并带进度/取消/限速 → 记录到撤销栈 → 长任务同时更新任务栏进度。

---

## 测试与质量保障

```powershell
cargo test                      # 默认成员：cli / core / models / services / store
cargo test --workspace          # 连 GUI crate 一起（需要 Windows 桌面环境）
cargo clippy --workspace --all-targets
cargo fmt --all -- --check
cargo deny check                # deny.toml：许可证、重复依赖、禁用 crate
typos                           # typos.toml
```

- **基准**：`crates/nohrs-services/benches/listing.rs`、`crates/nohrs-store/benches/store.rs`（criterion）；`crates/nohrs-services/examples/` 下还有几组 A/B 计时程序，用来对比优化前后。
- **Schema 一致性**：`cargo test` 里会校验提交的 JSON Schema 与生成结果逐字节一致。
- **i18n 一致性**：`python scripts/i18n_generate.py --check` 检查生成的表是否过期，`python scripts/i18n_check.py --list` 校验源文件，`python scripts/i18n_index.py --check` 检查 [`docs/i18n.md`](docs/i18n.md) 索引是否过期；Rust 侧另有测试确认 JSON 与编译进程序的表一致。
- **界面测试**：`nohrs-pages` 里用 GPUI 的 `TestAppContext` 覆盖导航、历史、搜索生命周期、预览加载、排序筛选、列宽调整等；`docs/testing.md` 是测试约定，`docs/PERFORMANCE.md` 记性能预算与测量方法。

代码风格约束（`Cargo.toml` 的 lints + `clippy.toml`）：禁止 `unsafe`（第三方绑定层除外），`unwrap`/`expect` 在应用代码里只警告、测试里允许，公开项必须有文档注释，同步文件读写被 lint 禁止（必须走 `services::fs` 或后台任务，避免卡住渲染线程）。

---

## 参与翻译

界面文字的**唯一来源**是 [`locales/translations.json`](locales/translations.json)：一条一个键，九种语言。葡萄牙语文本本身就是键（代码里写 `t!("Copiar")`），所以键和用法不会漂移；占位符（`{name}`、`{n}`）在各语言里必须写法一致。

不想读葡语也能找键：**[`docs/i18n.md`](docs/i18n.md)** 是自动生成的索引，列出每个键的 English 与简体中文，按英文排序——搜到那句话，第一列就是要在代码里写的字面量。它也列出了 17 组"英文译文相同"的键（如 `Nenhum`/`Nenhuma`/`Sem` 都是 `None`），这些键不能合并，否则其他语言的性数配合会丢。

```powershell
python scripts/i18n_generate.py       # 重新生成 crates/nohrs-core/src/i18n/{strings.rs,extra.rs}
python scripts/i18n_check.py --list   # 校验 JSON 本身（缺语言、空文本、占位符不一致）
python scripts/i18n_index.py          # 重新生成 docs/i18n.md
python scripts/i18n_index.py --check  # 索引过期则失败
```

生成的文件不要手改。漏跑生成步骤会被 `cargo test` 抓到。

---

## 常见问题

**Windows 提示"已保护你的电脑"？**
安装包没有代码签名。点"更多信息 → 仍要运行"，并用发布页的 `SHA256SUMS.txt` 核对文件。

**装完打不开，或者一闪就退？**
多半是 Windows "N" 版缺少 Media Foundation。安装包会用 DISM 打开 Media Feature Pack，装完需要重启；手动排查可以看 exe 同目录的 `panic.log`。

**预览里 `.rar`、`.7z`、`.iso` 是空的？**
这几类需要 7-Zip（安装时可以勾选）。ZIP 与 tar 家族由随包的 HatchZip 处理，不需要 7-Zip。

**整机搜索搜不到东西？**
依次检查：设置 › 搜索的“磁盘”与“排除项”标签页里，磁盘是否参与搜索 → 排除规则是否把它筛掉了 → 索引来源（本程序 / Everything / 自动）→ 如果选了索引服务，服务是否已安装并在运行。也可以在设置里点"立即重建"。

**便携版为什么从不提示更新？**
自动更新只对安装版生效，避免覆盖你自己编译的版本；便携版请下载新包替换。

**日志在哪？**
默认不写日志，先在 设置 › 关于 › 运行日志 打开。安装版在 exe 同目录（`nohrs.log.<日期>`、`panic.log`），便携版在 `userdata\logs`。`LumaFiles.exe config path` 可以确认配置文件位置。

**`noh` 在哪里？**
不随安装包分发，需要 `cargo build --release -p nohrs-cli` 自己构建。

---

## 文档索引

| 文档 | 内容 |
|---|---|
| [`docs/architecture.md`](docs/architecture.md) | workspace 分层、crate 职责、依赖规则 |
| [`docs/config.md`](docs/config.md) | 配置文件的完整参考、加载顺序、热加载、迁移 |
| [`docs/cli.md`](docs/cli.md) | `noh` 各命令的细节与回收站台账设计 |
| [`docs/explorer-essentials.md`](docs/explorer-essentials.md) | 文件操作、拖放、拆分视图、标签页的约定 |
| [`docs/search-index-settings.md`](docs/search-index-settings.md) | 搜索设置页（窗口、筛选器、索引）、查询语法、排除规则 |
| [`docs/search.md`](docs/search.md) | 搜索后端（Tantivy / ripgrep / Spotlight）与资源策略 |
| [`docs/QuickDock-技术实现方案与边界约定.md`](docs/QuickDock-技术实现方案与边界约定.md) | 快速启动面板的技术方案与边界 |
| [`docs/QuickMain-设计文档.md`](docs/QuickMain-设计文档.md) | QuickMain 菜单的完整设计 |
| [`docs/LumaFiles-自动启动任务-使用指南.md`](docs/LumaFiles-自动启动任务-使用指南.md) | 启动任务怎么写、怎么排查 |
| [`docs/内链外链程序打开方式-设计文档.md`](docs/内链外链程序打开方式-设计文档.md) | "打开方式"规则的判定与实现 |
| [`docs/PERFORMANCE.md`](docs/PERFORMANCE.md) / [`docs/size.md`](docs/size.md) | 性能预算与二进制体积记录 |
| [`docs/persistence.md`](docs/persistence.md) / [`docs/logging.md`](docs/logging.md) | 存储层与日志 |
| [`docs/testing.md`](docs/testing.md) | 测试约定 |
| [`docs/i18n.md`](docs/i18n.md) | 界面文字索引：每个键的 English 与简体中文（自动生成） |
| [`docs/glint/`](docs/glint/README.md) | Glint 外观（主题、景观、壁纸）与动效拆解、搬运边界和分阶段建议（规划文档，尚未实现） |
| [`docs/adr/`](docs/adr) | 架构决策记录（搜索方案、workspace 拆分、去 tokio 等） |

> 说明：`docs/` 里有一部分文档写于 macOS 阶段或设计阶段（`launcher.md`、`plugin-*.md`、`ROADMAP.md` 等），设计结论仍有参考价值，但平台相关的细节以当前代码与本文为准。

---

## 规划中的功能

以下是仓库里已有设计文档、但**尚未实现**的部分，写在这里是为了不让它们被误认为现有功能：

- **插件系统（后续）**：TS/Python 模板、临时面板类插件（比较/搜索运算符、`FsLinksToLocalFiles`）、拖出到资源管理器、HTTP outgoing/UDP、Plugin Store 与后台自动更新通知、签名密钥轮换等；已实现的内容列/查看器/文件系统插件与 `.lfp` 分发见上文“插件系统（WASM 原生）”与 [`docs/wasm-plugins.md`](docs/wasm-plugins.md)。
- **Git / S3 页面**：只有占位视图。

---

## 许可证

MIT，见 [`LICENSE`](LICENSE)。
