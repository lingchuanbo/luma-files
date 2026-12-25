# LumaFiles 插件系统（对齐 Total Commander WFX / WLX / WDX）设计与边界约定 · v1

> 状态：草案 v1.1。§17 的 Q2、Q3、Q5 已由 BoBO 确认（2026-11-22），其余问题按默认做法执行
> 读者：实现方（DeepSeek）和 BoBO。插件作者请看 `docs/LumaPlugin-SDK开发指南.md`。
> 决策记录：[ADR 0010](./adr/0010-tc-plugin-kinds-and-native-bridge.md)。兼容性记录：[`plugin-compat.md`](./plugin-compat.md)。
> 关系：本文**不推翻** ADR 0005（WASM Component Model 作为原生插件路线），而是在它之上补两件事：
> 1. 插件按 TC 的三类划分：文件系统、查看器、内容；
> 2. 新增 TC 原生插件兼容层，可以直接加载现有的 **64 位** `.wfx64 / .wlx64 / .wdx64`（Q3：**不支持 32 位插件**）。
>
> 对齐基准（官方 SDK）：文件系统插件 **2.1 SE**、查看器插件 **2.13**、内容插件 **2.12**。
> 来源：<https://ghisler.github.io/WFX-SDK/contents.htm>、<https://ghisler.github.io/WLX-SDK/contents.htm>、<https://ghisler.github.io/WDX-SDK/contents.htm>
>
> 文中凡写“必须 / 禁止”的，实现方不得自行变更；没写到的情况按 §16 处理。

---

## 0. 结论先行

| 决策 | 内容 | 理由 |
|---|---|---|
| D1 两条插件路线 | **原生插件**：WASM 组件，沙箱运行，跨语言；**兼容插件**：TC 原生 DLL，进程外加载 | 原生路线安全、可移植；兼容路线让 TC 现有的成千上万个插件直接可用 |
| D2 一套宿主抽象 | 界面层只认 `FsProvider / Viewer / ContentProvider` 三个 trait，下面有两个后端：`TcBackend` 和 `WasmBackend` | 资源管理器、批量重命名、搜索不用关心插件来自哪条路线 |
| D3 TC 插件**进程外**运行 | 由 `luma-tcbridge.exe`（只有 x64 版本）加载 DLL，**默认每个 DLL 一个桥接进程**，通过命名管道通信 | 主程序 `unsafe_code = deny`；第三方 DLL 崩溃、卡死、内存泄漏都不能拖垮 LumaFiles |
| D4 检测字符串用 TC 语法 | 宿主统一解析 `EXT="JPG" \| SIZE<1000 \| FIND("PK")` 这类表达式，两条路线共用 | 和 TC 一致，用户从 TC 导入的关联规则不用改 |
| D5 配置跟着 LumaFiles 走 | 新增 `plugins.toml`，放在当前配置目录（便携模式下在 `userdata/`）；TC 插件的 ini 统一放在 `{config}/plugins/tc/` | 和 `quicklaunch.toml` 等同一套机制，便携模式可整体搬走 |
| D6 先做内容插件，再做查看器，最后做文件系统 | 改动面由小到大：内容插件只加列，查看器要嵌窗口，文件系统要引入虚拟路径 | 每一步都能单独交付、单独验收 |
| D7 WASM 原生路线放在 TC 兼容之后 | 三类 WIT 接口现在定稿（见 SDK 文档），运行时（wasmtime）在 P4 实现 | 兼容层能立刻带来价值；WIT 先定稿，插件作者可以提前准备 |

---

## 1. 术语对照

| TC | LumaFiles 界面名 | 代码名 | TC 后端 | WASM 后端 |
|---|---|---|---|---|
| 文件系统插件 (.WFX) | 文件系统插件 | `fs` / `FsProvider` | `.wfx64`（以及 PE 头为 x64 的 `.wfx`） | world `fs-plugin` |
| 查看器插件 (.WLX) | 查看器插件 | `viewer` / `Viewer` | `.wlx64`（同上） | world `viewer-plugin` |
| 内容插件 (.WDX) | 内容插件 | `content` / `ContentProvider` | `.wdx64`（同上） | world `content-plugin` |
| 网上邻居 `\\\` | 插件根 | `plugin root` | — | — |
| Lister（F3） | 查看器窗口 | `ViewerWindow` | — | — |
| 快速查看（Ctrl+Q） | 预览面板 | `preview` | — | — |
| 自定义列 | 列集 | `ColumnSet` | — | — |
| 压缩包插件 (.WCX) | 压缩包插件 | **P6**（Q5），本期不做 | — | — |

---

## 2. 总体架构

```text
┌──────────────────────────── LumaFiles.exe（主进程）────────────────────────────┐
│  nohrs-pages：资源管理器 / 预览面板 / 查看器窗口 / 批量重命名 / 搜索 / 设置页  │
│        │  只依赖下面的 trait，不知道插件来自哪条路线                          │
│        ▼                                                                       │
│  nohrs-plugins（新 crate）                                                     │
│    registry.rs   插件注册表、启用/禁用、优先级                                  │
│    detect.rs     TC 检测字符串解析与求值（纯逻辑）                               │
│    config.rs     plugins.toml 模型、校验、迁移                                   │
│    fs.rs / viewer.rs / content.rs    三个 trait 和数据类型                       │
│    content_cache.rs                  内容字段缓存与延迟取值队列                    │
│    tc/ （TcBackend）  启动、监控、重启桥接进程；命名管道客户端                   │
│    wasm/（WasmBackend，P4）  调用 nohrs-plugin-host                              │
└───────────────┬──────────────────────────────────────────────┬────────────────┘
                │ 命名管道（每个插件一条）                     │ 进程内（P4）
                ▼                                              ▼
┌──────────────── luma-tcbridge.exe（x64）──────────────┐  ┌── nohrs-plugin-host ──┐
│  nohrs-tcbridge（新 crate，bin）                     │  │  wasmtime + WASI P2   │
│   LoadLibraryW + GetProcAddress                       │  │  三个 world           │
│   UI 线程：消息循环，查看器窗口、ListLoadW            │  └───────────────────────┘
│   调用线程：串行化所有插件调用                        │
│   后台传输线程：仅当 FsGetBackgroundFlags 允许         │
│   回调桥：Progress / Log / Request / Crypt → 主进程    │
└───────────────────────────────────────────────────────┘
```

### 2.1 crate 划分

| crate | 类型 | 新增或改动 | 平台 | 说明 |
|---|---|---|---|---|
| `nohrs-tcbridge-proto` | lib | **新增** | 全平台可编译 | 管道帧格式和消息枚举；帧和消息只依赖 `serde`、`serde_json`。Windows 上还拥有重叠 I/O 的命名管道传输（`pipe` 模块，`windows` 依赖仅按 target 引入），主进程和桥接进程共用同一份管道实现 |
| `nohrs-plugins` | lib | **新增** | 全平台可编译；`tc/` 全平台编译（非 Windows 为 stand-in），只有 Windows 固有的 `engine` / `win` 模块 `#[cfg(windows)]` | trait、注册表、检测字符串、配置、缓存、TcBackend |
| `nohrs-tcbridge` | bin | **新增** | 只支持 Windows x64 | 产出 `luma-tcbridge.exe`。**不做** x86 构建（Q3） |
| `nohrs-tcbridge-fixture` | cdylib | **新增（测试专用）** | 全平台可编译（只在 Windows 测试里被桥接进程加载） | 桥接测试用的 64 位 WDX 夹具插件：覆盖全部字段类型，并按文件名触发 crash / hang / stop / fail；**不随产品发布** |
| `nohrs-cli` | bin | 改动（P0） | 全平台可编译（`plugin probe` 实际只在 Windows 可用） | 新增 `noh plugin probe`；为此依赖 `nohrs-plugins`（仍然不依赖 gpui） |
| `nohrs-plugin-host` | lib | P4 新增 | 全平台 | 按 ADR 0005 实现，本文只规定它要实现的三个 world |
| `nohrs-pages` | lib | 改动 | — | 接入点见 §7–§9、§12 |
| `nohrs-core` | lib | 改动 | — | `paths.rs` 新增 `plugins_file()`、`plugins_dir()`、`tc_ini_dir()`；i18n 文案 |
| `nohrs-services` | lib | 改动（P3） | — | 新增 `vfs.rs`：本地路径和插件路径之间的复制、移动 |

- 依赖方向：`pages → plugins → (tcbridge-proto, core)`；`tcbridge → tcbridge-proto`；`nohrs-cli → nohrs-plugins`（P0 的 `noh plugin probe` 用）。**禁止** `tcbridge` 依赖 `core` 及以上任何 crate：桥接进程要保持小巧、启动快，而且不能把 gpui 等依赖带进第三方 DLL 所在的进程。
- 新 crate 不进入 `default-members`（与 GUI crate 同样处理），但 `nohrs-tcbridge-proto` 和 `nohrs-plugins` 中的纯逻辑模块必须在 Linux CI 上通过 `cargo test -p`。P0 起 `nohrs-cli`（属于 `default-members`）为 `noh plugin probe` 依赖 `nohrs-plugins`，会被 `default-members` 的构建一并构建（CLI 仍然不依赖 gpui）。
- `unsafe` 只允许出现在（2026-12-19 修订，原因见下）：`nohrs-tcbridge`（整个 crate 加 `#![allow(unsafe_code)]`，每处写 `// SAFETY:`）、`nohrs-tcbridge-proto` 的 Windows 用 `pipe` 模块、`nohrs-plugins/src/tc/win.rs`（Win32 的 Job Object、管道创建、令牌与 SDDL 配管——管道服务器和 Job Object 必须由主进程创建）、`nohrs-tcbridge-fixture`（测试插件），以及将来 `nohrs-pages` 中新增的 `plugin_slot.rs`（嵌入窗口用，逐项 allow）。每个 `unsafe` 块都必须带 `// SAFETY:` 注释；`nohrs-plugins` 的其余部分和 CLI 仍然没有 `unsafe`。
- 上述 `unsafe` 范围是对原规则“只允许出现在 bridge crate”的修订。原因：主进程侧创建命名管道服务器和 Job Object、读取当前用户 SID 并校验管道客户端进程，无法避开 Win32 调用。

> **实现与本文的差异（2026-12-19）**：P0 按实现修订了以下几处——`tc/` 改为全平台编译（仅 `engine` / `win` 为 Windows 专用）；`unsafe` 范围扩到 `nohrs-tcbridge-proto` 的 `pipe` 模块、`nohrs-plugins/src/tc/win.rs`、`nohrs-tcbridge-fixture` 与将来的 `plugin_slot.rs`（§2.1）；`nohrs-cli` 为 `noh plugin probe` 依赖 `nohrs-plugins`（§2.1）；管道安全描述符改为当前用户 + SYSTEM + Administrators，握手由桥接进程先发 `Hello` 并校验客户端 pid（§5.2）；`COMMANDER_PATH` / `COMMANDER_INI` 对真实插件是否足够尚未核实（§5.6）；`CONTENT_PASSTHROUGH` / `size-through-plugin` 替换未实现（§5.3，P1）；Spike S1 延后到 P2 开工前（§9.2、§15）。

---

## 3. 宿主抽象（`nohrs-plugins`）

> 所有方法都是**同步签名，在后台线程调用**。界面线程只能通过 `cx.background_spawn` 或插件专用工作队列调用，**禁止**在 gpui 前台线程直接调用任何插件方法。

### 3.1 公共类型

```rust
pub struct PluginId(String);              // plugins.toml 里的 id，[a-z0-9_]{1,32}
pub enum Backend { Tc, Wasm }        // Q3：TC 后端只有 x64，不区分位数

pub struct PluginInfo {
    pub id: PluginId,
    pub name: String,                     // 显示名
    pub kinds: Kinds,                     // bitflags: FS | VIEWER | CONTENT（一个 DLL 可同时是 WFX 和 WDX）
    pub backend: Backend,
    pub version: Option<String>,
    pub detect: Option<DetectExpr>,       // 生效的检测字符串：用户覆盖值，或插件自带值
    pub state: PluginState,               // Ready | Starting | Crashed { count, last } | Disabled | Missing
}

#[derive(thiserror::Error)]
pub enum PluginError {
    NotSupported, NotFound, Exists, AccessDenied, Aborted,
    Timeout { call: &'static str, after: Duration },
    Crashed,                              // 桥接进程退出
    Io(String), Network(String), AuthRequired, Other(String),
}
```

### 3.2 文件系统 `FsProvider`

```rust
pub trait FsProvider: Send + Sync {
    fn root_name(&self) -> &str;
    fn capabilities(&self) -> FsCaps;     // GET | PUT | RENAME | COPY_WITHIN | DELETE | MKDIR | RMDIR | ATTRS | TIMES | EXECUTE | BG_GET | BG_PUT | PREVIEW | ICONS | RESUME | FIELDS
    fn list(&self, path: &PluginPath, cancel: &CancelToken) -> Result<Vec<VEntry>, PluginError>;
    fn get_file(&self, remote: &PluginPath, local: &Path, flags: CopyFlags, info: &VEntry, progress: &dyn Progress) -> Result<(), PluginError>;
    fn put_file(&self, local: &Path, remote: &PluginPath, flags: CopyFlags, progress: &dyn Progress) -> Result<(), PluginError>;
    fn transfer_within(&self, from: &PluginPath, to: &PluginPath, mv: bool, overwrite: bool, info: &VEntry) -> Result<(), PluginError>;
    fn delete(&self, path: &PluginPath) -> Result<(), PluginError>;
    fn make_dir(&self, path: &PluginPath) -> Result<(), PluginError>;
    fn remove_dir(&self, path: &PluginPath) -> Result<(), PluginError>;
    fn set_attrs(&self, path: &PluginPath, attrs: u32) -> Result<(), PluginError>;
    fn set_times(&self, path: &PluginPath, times: FileTimes) -> Result<(), PluginError>;
    fn execute(&self, path: &PluginPath, verb: Verb) -> Result<ExecResult, PluginError>;  // Verb: Open | Properties | Chmod(String) | Command(String)
    fn disconnect(&self, root: &PluginPath) -> Result<(), PluginError>;
    fn status(&self, path: &PluginPath, phase: StatusPhase, op: StatusOp);              // 对应 FsStatusInfo，失败只记日志
    fn icon(&self, path: &PluginPath, size: u32) -> Option<IconResult>;
    fn preview(&self, path: &PluginPath, w: u32, h: u32) -> Option<ImageRgba>;
    fn content(&self) -> Option<&dyn ContentProvider>;                                  // FsContent* 字段
}
pub enum ExecResult { Done, OpenLocally, Navigate(String) }   // FS_EXEC_OK / FS_EXEC_YOURSELF / FS_EXEC_SYMLINK；FS_EXEC_ERROR 映射为 Err
```

`PluginPath` 是插件内部路径：以 `\` 开头、用 `\` 分隔，与 TC 一致；根目录是 `\`。

### 3.3 查看器 `Viewer`

```rust
pub trait Viewer: Send + Sync {
    fn detect(&self) -> Option<&DetectExpr>;
    fn open(&self, file: &Path, opts: ViewOptions, surface: Surface) -> Result<Box<dyn ViewerSession>, PluginError>;
    fn thumbnail(&self, file: &Path, head: &[u8], w: u32, h: u32) -> Option<ImageRgba>;   // ListGetPreviewBitmap
}
pub enum Surface {
    NativeChild { parent_hwnd: isize },   // TC 后端：插件在这个父窗口下创建子窗口
    Rendered,                             // WASM 后端：插件返回文档模型，由 LumaFiles 绘制
}
pub trait ViewerSession: Send {
    fn load_next(&mut self, file: &Path) -> Result<bool, PluginError>;                    // ListLoadNext；false 表示插件不能复用，需要重新 open
    fn set_options(&mut self, opts: ViewOptions);                                         // lc_newparams
    fn search(&mut self, text: &str, flags: SearchFlags) -> Result<bool, PluginError>;    // ListSearchText
    fn copy(&mut self) -> Result<(), PluginError>;                                        // lc_copy
    fn select_all(&mut self) -> Result<(), PluginError>;                                  // lc_selectall
    fn print(&mut self) -> Result<(), PluginError>;                                       // ListPrint（P2 可不做）
    fn bounds_changed(&mut self, rect: Rect);
    fn document(&self) -> Option<RenderedDoc>;                                            // 仅 Rendered
}
pub struct ViewOptions { wrap: bool, fit: bool, fit_larger_only: bool, center: bool, dark: bool, encoding: TextEncoding }
```

### 3.4 内容 `ContentProvider`

```rust
pub trait ContentProvider: Send + Sync {
    fn detect(&self) -> Option<&DetectExpr>;
    fn fields(&self) -> &[FieldDef];                       // 首次加载后缓存，插件重启后才刷新
    fn value(&self, file: &Path, field: u16, unit: u16, allow_slow: bool) -> FieldResult;
    fn fulltext(&self, file: &Path, field: u16, offset: u64) -> Result<Option<String>, PluginError>;
    fn set_value(&self, file: &Path, field: u16, unit: u16, value: FieldValue, batch: SetBatch) -> Result<(), PluginError>;
    fn stop(&self, file: &Path);                           // ContentStopGetValue
    fn state(&self, event: ContentState, dir: &Path);      // ContentSendStateInformation：进入新目录、刷新、显示提示
    fn default_sort(&self, field: u16) -> SortOrder;
}
pub struct FieldDef { pub name: String, pub kind: FieldKind, pub units: Vec<String>, pub choices: Vec<String>, pub flags: FieldFlags }
pub enum FieldKind { Int32, Int64, Float, Date, Time, DateTime, Bool, Choice, Text, FullText }   // ft_string / ft_stringw 合并为 Text，ft_fulltext / ft_fulltextw 合并为 FullText
pub enum FieldResult { Value(FieldValue), Empty, Delayed, OnDemand, NoSuchField, FileError, NotSupported, Err(PluginError) }
```

---

## 4. 检测字符串（`detect.rs`，纯逻辑）

### 4.1 语法（与 TC 对齐）

```text
expr    := or
or      := and ( '|' and )*
and     := unary ( '&' unary )*
unary   := '!' unary | '(' expr ')' | cmp | 'FORCE' | 'MULTIMEDIA'
cmp     := operand op literal | 'FIND(' string ')' | 'FINDI(' string ')'
operand := 'EXT' | 'SIZE' | '[' number ']'
op      := '=' | '!=' | '<' | '>' | '<=' | '>='
literal := string | number
```

- `EXT` 不区分大小写，不带点。`SIZE` 单位为字节。`[n]` 取文件第 n 个字节，可以和数字或单字符字符串比较。
- `FIND` 和 `FINDI`（不区分大小写）在文件开头 **8 KB** 内查找；读不到 8 KB 就按实际长度查。**实现前请对照 WLX SDK 的 ListGetDetectString 一页核实这个长度**。
- `FORCE`：只有用户在查看器里手动按“插件”或数字键切换插件时才匹配，自动选择查看器时不匹配。
- `MULTIMEDIA`：官方 2.13 的 `ListGetDetectString` 页写明它**恒为 TRUE**（"It is always TRUE"），不是文件类型判断；插件在表达式里带上它，只表示该插件覆盖 TC 的内置多媒体查看器。所以 `MULTIMEDIA & (EXT="PDF" | …)`（slister / vlister 的真实 detect）实际按括号里的 `EXT` 匹配。2026-12-20 按官方文档修正（原先写成“映射为内置预览支持的媒体类型”有误）；`nohrs_plugins::detect` 求值时 `MULTIMEDIA` 恒真。
- 宽松处理：关键字不区分大小写；字符串用双引号；遇到无法解析的字符串，该插件按“空检测字符串”处理，在设置页里标红，**不阻止插件加载**。
- 空检测字符串的语义：查看器插件表示“对所有文件都尝试”，与 TC 一致；内容插件表示“对所有文件提供字段”。

### 4.2 求值
- 只有在表达式确实用到 `[n]` 或 `FIND` 时才读文件头部，读取放在后台线程。
- 同一个文件的头部在一次导航内缓存一份，多个插件共用。
- 必须有单元测试：语法的每条规则、运算优先级（`&` 高于 `|`）、读到半截文件、空文件、非法输入。另外从 TC 常见插件的 `pluginst.inf` 里摘 20 条真实检测字符串，作为回归测试样本。

---

## 5. TC 兼容层

### 5.1 进程模型
- **一个 DLL 一个桥接进程**（`[bridge] per_plugin_process = true`，默认值）。同一个 DLL 同时是 WFX 和 WDX 时，共用同一个进程（这是 TC 的行为，插件内部可能共享全局状态）。
- **懒启动**：第一次需要用到时才启动。查看器插件空闲 10 分钟后退出；内容插件在当前目录还在用到它的列时常驻；文件系统插件在用户断开连接或空闲 30 分钟后退出。退出前先调用 `ContentPluginUnloading`、`FsDisconnect`（如果插件导出了这些函数）。
- 主进程用 **Job Object** 管理所有桥接进程，设置 `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`：主进程退出时桥接进程一起退出，不会残留。
- 位数（Q3：只支持 64 位）：`.wfx64 / .wlx64 / .wdx64` 直接交给 x64 桥接。老扩展名 `.wfx / .wlx / .wdx` 先读 PE 头里的 Machine 字段：`AMD64` 照常加载（有些作者给 64 位文件也用了老扩展名）；`I386` **拒绝加载**，设置页显示“这是 32 位插件，LumaFiles 只支持 64 位插件，请向作者索取 64 位版本”；ARM64 等其他架构显示“不支持的架构”。读 PE 头只解析文件字节，**不执行** DLL。
- 崩溃处理：桥接进程意外退出时，所有正在进行的调用返回 `PluginError::Crashed`，`state` 变为 `Crashed { count }`。下次用到时自动重启，**10 分钟内崩溃 3 次就自动禁用**，设置页显示原因和“重新启用”按钮。

### 5.2 管道协议（`nohrs-tcbridge-proto`）
- 管道名：`\\.\pipe\lumafiles-plugin-<主进程pid>-<插件id>-<随机64位>`。由主进程创建。SDDL 为 `D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{当前用户 SID})`：当前用户、SYSTEM 和 Administrators 都有完全访问权限（管道服务器需要这些）。管道名和一次性令牌通过命令行传给桥接进程。
- 握手：桥接进程连接后先发 `Event::Hello { proto_version, token, pid }`；主进程校验一次性令牌、管道客户端 pid（`GetNamedPipeClientProcessId` 必须是自己启动的子进程；`Hello.pid` 同样要等于该 pid）和协议版本，全部一致才回 `Response id=0 Ok(Welcome)`；不一致就关闭管道并结束桥接进程。
- 帧格式：`u32 总长度 | u8 帧类型 | u64 请求id | u32 json长度 | json | 二进制负载`。二进制负载只用于图片（BGRA）和文件头部字节，**禁止**把字节数组塞进 JSON。
- 帧类型：`Request`（主→桥）、`Response`（桥→主）、`Callback`（桥→主，插件回调）、`CallbackReply`（主→桥）、`Event`（桥→主，单向通知，如日志、查看器窗口发来的按键）。
- 并发：主进程可以连续发出多个请求；桥接进程内部按规则串行执行（§5.4），按请求 id 回应，回应可以乱序。
- 版本：桥接进程在 `Hello` 里带上 `proto_version`；与主进程的 `PROTO_VERSION` 不一致就拒绝连接，目前是 `PluginError::Other` 文案（设置页若要区分版本不匹配，需后续加错误类型）。
- 体积上限：单帧最大 64 MB；目录列表超过 50 000 项时分批返回（`ListChunk`），每批 5 000 项。

### 5.3 函数映射与分期

| TC 导出函数 | 宿主方法 | 阶段 | 备注 |
|---|---|---|---|
| **WDX** `ContentGetDetectString` / `ContentSetDefaultParams` / `ContentGetSupportedField` / `ContentGetValue(W)` | `detect` / 初始化 / `fields` / `value` | P1 | 优先调用 W 版本，没有才用 ANSI 版本 |
| `ContentStopGetValue(W)` / `ContentGetDefaultSortOrder` / `ContentPluginUnloading` / `ContentGetSupportedFieldFlags` / `ContentSendStateInformation(W)` | 同名方法 | P1 | |
| `ContentSetValue(W)` / `ContentEditValue` | `set_value` / 编辑对话框 | P1.5 | 和批量改属性一起做 |
| `ContentCompareFiles` / `ContentFindValue` / `ContentGetSupportedOperators` | 比较、搜索 | P5 | 2.12 新增；P1 搜索时由宿主自己比较 |
| **WLX** `ListLoad(W)` / `ListLoadNext(W)` / `ListCloseWindow` / `ListGetDetectString` / `ListSetDefaultParams` | `open` / `load_next` / 关闭 / `detect` / 初始化 | P2 | |
| `ListSendCommand` / `ListSearchText(W)` / `ListNotificationReceived` | 复制、全选、换行与适应窗口 / `search` / 消息转发 | P2 | |
| `ListGetPreviewBitmap(W)` | `thumbnail` | P2 | 返回 HBITMAP，由桥接进程转成 BGRA 再传回 |
| `ListPrint(W)` / `ListSearchDialog` | 打印 / 插件自带的搜索对话框 | P2.5 | |
| **WFX** `FsInit(W)` / `FsSetDefaultParams` / `FsGetDefRootName` / `FsFindFirst(W)` / `FsFindNext(W)` / `FsFindClose` | 初始化 / `root_name` / `list` | P3 | `FsFindFirst` 返回 `INVALID_HANDLE_VALUE` 且错误码为 `ERROR_NO_MORE_FILES` 时表示空目录，不是失败 |
| `FsGetFile(W)` / `FsPutFile(W)` / `FsRenMovFile(W)` / `FsDeleteFile(W)` / `FsMkDir(W)` / `FsRemoveDir(W)` | 传输与文件操作 | P3 | |
| `FsExecuteFile(W)` / `FsSetAttr(W)` / `FsSetTime(W)` / `FsDisconnect(W)` / `FsStatusInfo(W)` | 同名方法 | P3 | |
| `FsSetCryptCallback(W)` | 凭据，见 §8.5 | P3 | |
| `FsExtractCustomIcon(W)` / `FsGetPreviewBitmap(W)` | `icon` / `preview` | P3 | |
| `FsContent*` | `content()` | P3 | 复用内容插件的整套接入 |
| `FsGetBackgroundFlags` | 后台传输 | P3.5 | |
| `FsLinksToLocalFiles` / `FsGetLocalName(W)` | 临时面板类插件 | P5 | 有了它们才能对插件里的文件直接用本地操作 |

- **常量和结构体布局一律以官方头文件为准**（`fsplugin.h`、`listplug.h`、`contplug.h`），在 `nohrs-tcbridge/src/sdk.rs` 中翻译成 Rust，每个常量注释出处。**禁止**凭记忆手写数值。
- 某个函数插件没有导出，就把对应能力位置为 0；界面上对应入口置灰，**不要**调用后再处理报错。
- `ContentGetSupportedFieldFlags` 返回的 `CONTENT_PASSTHROUGH`（`size-through-plugin` 替换）目前只在字段标志里解析并显示，宿主侧按插件返回值替换大小等字段的行为尚未实现，留到 P1。

### 5.4 线程与超时（桥接进程内）

| 线程 | 跑什么 | 规则 |
|---|---|---|
| UI 线程 | `ListLoad*`、`ListCloseWindow`、`ListSendCommand`、`ListSearchText`、所有窗口消息 | 只要有查看器会话就必须持续处理消息，**绝不能**被其他插件调用阻塞 |
| 调用线程 | 其余所有 WFX 和 WDX 调用 | **严格串行**。TC 插件默认不是线程安全的 |
| 后台传输线程 | 仅 `FsGetBackgroundFlags` 声明支持的 `FsGetFile` / `FsPutFile` | 同时最多 1 个后台传输，与调用线程并行 |

超时（由主进程计时，超时后不再等待；桥接进程继续执行，结果丢弃）：

| 调用 | 超时 | 超时后 |
|---|---|---|
| `ContentGetValue`（快速取值，`allow_slow=false`） | 500 ms | 按 `Delayed` 处理，转入慢速队列 |
| `ContentGetValue`（慢速取值） | 30 s | 显示“—”，同一会话内这个文件的这个字段不再取值 |
| `ListGetPreviewBitmap` | 5 s | 用 Shell 缩略图 |
| `FsFindFirst/Next` | 不超时，可取消 | 用户取消后放弃结果；10 s 仍没返回则杀掉桥接进程，因为 WFX 列目录没有取消接口 |
| 其他 WFX 调用 | 不超时 | 由进度回调返回“中止”来取消 |
| 任意调用期间桥接进程 60 s 没有任何回应（心跳也没有） | — | 判定卡死，杀掉进程并按崩溃处理 |

### 5.5 回调映射

| TC 回调 | 宿主行为 |
|---|---|
| `ProgressProc(PluginNr, Source, Target, Percent)` | 转成 `Progress::report`，进入现有的传输队列界面。返回值 1 表示用户点了取消 |
| `LogProc(PluginNr, MsgType, Text)` | 写入 `tracing`（target `plugin.<id>`）。`MSGTYPE_CONNECT` 时在状态栏显示“已连接 …”；`IMPORTANTERROR` 时弹出提示（不是模态框） |
| `RequestProc(PluginNr, Type, Title, Text, ReturnedText, MaxLen)` | 弹出对应的对话框：用户名、密码（掩码显示）、目标目录、URL、确认。桥接线程等待用户回答，**没有超时**；用户取消则回调返回 FALSE |
| `CryptProc(PluginNr, CryptoNr, Mode, ConnectionName, Password, MaxLen)` | 见 §8.5 |

### 5.6 初始化参数与 ini 文件
- `*SetDefaultParams` 结构里的 `DefaultIniName` 固定传 `{tc_ini_dir}\wincmd.ini`，其中 `tc_ini_dir = {config}\plugins\tc\`。**不要**创建这个 `wincmd.ini`（插件只取它所在的目录，用来放自己的 ini）。如果有插件确实要读写 `wincmd.ini`，就让它读写这个隔离文件，绝不碰用户真实的 TC 配置。
- 版本号字段按对齐基准填写：WFX 2.1、WLX 2.13、WDX 2.12。
- 环境变量：启动桥接进程时设置 `COMMANDER_PATH = {tc_ini_dir}` 和 `COMMANDER_INI = {tc_ini_dir}\wincmd.ini`，因为不少插件靠这两个变量找配置目录。**需要核实**：TC 实际设置的是哪几个变量；以真实插件的行为为准，未决时记入 PR 的“未决问题”。这两个变量按上述设置，但是否足以让真实插件正常工作尚未用真实插件独立验证（未决，见 [`plugin-compat.md`](./plugin-compat.md) 的未决问题）。

### 5.7 编码
- 只调用 W（UTF-16）函数。只导出 ANSI 版本的插件**拒绝加载**，设置页显示原因（Q4 随 Q3 一起确定：64 位插件按规定都提供 W 版本，不做 ANSI 兼容）。
- 路径长度：W 版本函数使用 `MAX_PATH` 以上的缓冲区，具体长度以头文件为准。

### 5.8 已知不兼容（必须写进 SDK 文档 §11）
- 插件通过窗口类名查找 TC 主窗口（`TTOTAL_CMD`）并向它发消息的功能**不可用**。
- 查看器插件向父窗口发送 TC Lister 的私有消息时，只支持 SDK 文档化的 `WM_COMMAND` 通知；其他消息忽略。
- 依赖 TC 内置命令（`cm_*`）的功能不可用。
- 插件弹出的模态对话框：父窗口是桥接进程里的窗口（查看器）或桌面窗口加 owner（WFX），可能不在 LumaFiles 窗口中央。

---

## 6. 配置：`plugins.toml`

位置：`paths::plugins_file() = active_config_dir().join("plugins.toml")`。插件文件默认安装到 `paths::plugins_dir() = data_dir().join("plugins")`，也允许引用任意绝对路径（例如用户现有的 TC 插件目录）。便携模式下路径可以写 `{portable}\...`，展开规则复用快速启动的 `launch::expand`。

```toml
schema_version = 1

[bridge]
per_plugin_process = true     # false = 同位数的 TC 插件共用一个桥接进程（省内存，隔离变差）
viewer_idle_minutes = 10
fs_idle_minutes = 30

[viewer_policy]
order = "plugins_first"       # plugins_first（默认，Q2 已确认）| builtin_first
quick_view = true             # 预览面板里是否使用查看器插件
thumbnails = true             # 是否用 ListGetPreviewBitmap 补充缩略图

[[fs]]
id = "sftp"
path = '{portable}\plugins\sftpplug\sftpplug.wfx64'
root_name = ""                # 留空 = 取 FsGetDefRootName
enabled = true
sha256 = "…"                  # 首次信任时记录；文件变化后要重新确认（§13）

[[viewer]]                    # 数组顺序就是优先级
id = "imagine"
path = 'D:\TC\plugins\wlx\Imagine\Imagine.wlx64'
detect = 'EXT="JPG" | EXT="PNG" | EXT="WEBP"'   # 留空 = 取插件自带检测字符串
use_in = ["viewer", "quick_view", "thumbnail"]
enabled = true
sha256 = "…"

[[content]]
id = "mediainfo"
path = '…\mediainfo.wdx64'
detect = ""
enabled = true
sha256 = "…"

[[content]]
id = "linecount"
package = "linecount"         # WASM 原生插件：引用 plugins_dir 下的包名，不写 path
enabled = true
```

- 模型和校验写在 `nohrs-plugins/src/config.rs`，规则参照 `quicklaunch.toml`：`deny_unknown_fields`、id 只允许 `[a-z0-9_]{1,32}`、数组中 id 重复时保留第一个并报警告、`schema_version` 比当前版本新时只读不写、写回时原子写入并保留 `.bak`、热重载复用 root 的 400 ms 循环。
- **id 跨三个数组唯一**。同一个 DLL 既是 WFX 又是 WDX 时，在 `[[fs]]` 和 `[[content]]` 里各写一条，用 `path` 相同来识别同一个 DLL（见 §5.1）。

### 6.1 从 Total Commander 导入（P1 起，每个阶段导入对应的那一类）
- 设置页提供“从 Total Commander 导入…”：自动查找 `%APPDATA%\GHISLER\wincmd.ini`，也可以手动选择 `wincmd.ini`。
- 读取 `[FileSystemPlugins]`、`[ListerPlugins]`、`[ContentPlugins]` 三节（以及 64 位 TC 可能用到的对应节），解析插件路径、检测字符串和顺序。**节名和键名的具体格式以真实 wincmd.ini 为准**，实现前请用 BoBO 机器上的 TC 配置样本核实。
- 路径中的 `%COMMANDER_PATH%` 展开为 TC 安装目录：先看 ini 里的 `InstallDir` 或注册表，找不到就让用户选择。
- 导入只**添加**插件，不删除也不覆盖已有的同名条目。导入前先列出预览清单，让用户勾选。

### 6.2 安装插件包
- 用户把 TC 插件 zip 包拖进 LumaFiles，或者在设置页点“添加…”选中 zip：读取包里的 `pluginst.inf`（TC 自动安装格式：`[plugininstall]` 节中的 `type`、`file`、`description`、`defaultdir`），解压到 `plugins_dir\<defaultdir>`，生成对应条目。**需要核实**：`pluginst.inf` 的完整键集合以 TC 帮助为准。
- 用户直接选择 `.wfx64 / .wlx64 / .wdx64` 文件：不复制，原地引用。
- WASM 原生插件包（`.lfp`，即 zip）：见 SDK 文档 §10。

---

## 7. 内容插件接入（P1）

### 7.1 列集（新功能，属于 P1 范围）
- 详细信息视图支持**列集**：一组列定义，可以按目录或按文件类型自动切换，相当于 TC 的“自定义列视图”。
- 列集单独存放在 `columns.toml`，**不写进** `config.toml`：

```toml
schema_version = 1
[[set]]
id = "media"
name = "媒体"
auto = 'EXT="MP4" | EXT="MKV" | EXT="MP3"'   # 当前目录里大部分文件命中这个检测字符串时自动切换；留空 = 只能手动切换
columns = [
  { source = "builtin:name" },
  { source = "builtin:size" },
  { source = "plugin:mediainfo/Duration", unit = "", width = 80, align = "right" },
  { source = "plugin:mediainfo/Width", width = 60, align = "right" },
]
```

- `source` 中的字段按**名字**引用，不按编号引用：插件升级后字段顺序可能变化。加载时把名字解析成编号；找不到的字段，该列显示“?”，鼠标悬停提示原因。
- 列标题右键菜单增加“添加插件列 ▸ 插件 ▸ 字段 ▸ 单位”。

### 7.2 取值流程
1. 进入目录时调用 `state(ReadNewDir)`；按 F5 刷新时调用 `state(RefreshPressed)`。
2. **只对可见行取值**。滚动时按行请求，请求进入**该插件**的队列，不同插件的队列互相独立。
3. 第一轮用 `allow_slow=false` 取值。返回 `Delayed` 的格子先显示“…”，放进慢速队列，第二轮用 `allow_slow=true`。
4. 返回 `OnDemand` 的字段（插件标记为“只在明确需要时计算”）：列里显示“按空格计算”，选中后按空格才取值，与 TC 的行为一致。
5. 离开目录时，对还没完成的慢速请求调用 `stop(file)`，并清空队列。
6. 缓存键为 `(插件id, 字段, 单位, 路径, 修改时间, 大小)`，内存 LRU 最多 50 000 项。文件变化（监视器通知）后，该文件的缓存失效。
7. 排序：按插件列排序时，只有在所有行都已取到值之后才能排序；没取到的值先排到最后，并在状态栏显示“正在计算 n 项…”。

### 7.3 批量重命名
- 占位符与 TC 对齐：`[=插件id.字段名]`、`[=插件id.字段名.单位]`。例：`[=mediainfo.Duration]`。（现有规则里已经有 `[N]`、`[E]`，在同一个解析器里扩展。）
- 预览列表里的取值一律使用 `allow_slow=true`，在后台执行并显示进度；用户可以取消。

### 7.4 搜索
- 搜索窗口新增“插件”页：添加任意条件“插件 / 字段 / 运算符 / 值”，条件之间用“且 / 或”连接。
- P1 只做宿主侧比较：数值、日期支持 `= != < > <= >=`；文本支持“包含、不包含、等于、正则”；布尔、选项支持 `= !=`。
- 插件条件只作用在名称搜索的结果上（后过滤），在后台执行，显示进度。

### 7.5 修改字段值（P1.5）
- 只对带“可编辑”标志的字段开放。
- 入口：右键菜单“修改属性 ▸ 插件字段”，可以批量修改。多文件依次调用，首尾分别带上 `SetBatch::First` / `SetBatch::Last`（对应 SDK 的 setflags）。

---

## 8. 文件系统插件接入（P3）

### 8.1 路径与导航
- 资源管理器的 `cwd` 仍然是字符串。约定以 `\\\` 开头的就是插件路径：`\\\<根名>\<插件内路径>`，与 TC 的网上邻居写法一致。
- `\\\` 本身是插件根目录，列出所有启用的文件系统插件，每个显示为一个文件夹，图标来自插件，没有就用默认图标。
- 侧边栏新增“插件”分组，列出所有文件系统插件的根。
- 地址栏直接输入 `\\\Secure FTP\server1\dir` 即可跳转；也接受 `plugin://sftp/server1/dir`，自动换算成前一种写法。
- 根名冲突时（两个插件的根名相同），后面那个自动加后缀 ` (2)`。

### 8.2 插件目录中不可用的功能（P3）
以下入口在插件路径下必须置灰或隐藏，**不允许**拿插件路径去调用本地文件系统 API：标签、空间地图、Everything 搜索、文件夹监视（改为手动刷新，或在操作完成后由 `FsStatusInfo` 的结束通知触发刷新）、“在此打开终端”、属性对话框（改为调用 `Verb::Properties`）、拖出到 Windows 资源管理器（P5 再做：先下载到临时目录再拖出）。

### 8.3 文件操作
在 `nohrs-services/src/vfs.rs` 里实现，统一接入现有的传输队列和冲突处理界面：

| 源 → 目标 | 实现 |
|---|---|
| 本地 → 插件 | `put_file`，按需带覆盖、续传标志 |
| 插件 → 本地 | `get_file` |
| 插件 A → 同一个插件 | `transfer_within(mv)` |
| 插件 A → 插件 B | 先 `get_file` 到 `{cache}\plugins\transfer\`，再 `put_file`，完成后删除临时文件 |
| 删除 | 文件用 `delete`，目录用递归 `list` 加 `remove_dir`。**插件目录没有回收站**，必须二次确认 |
| 新建文件夹、重命名 | `make_dir`、`transfer_within(mv=true)` |

- 每批操作开始和结束时调用 `status(Start/End, op)`，对应 `FsStatusInfo`。
- 冲突：插件返回“已存在”或“已存在且可续传”时，弹出现有的冲突对话框；用户选“续传”时带上续传标志重新调用。

### 8.4 打开文件
`execute(Verb::Open)` 的结果：
- `Done`：插件自己处理完了。
- `Navigate(path)`：跳转到插件返回的路径（可能是本地路径，也可能是另一个插件路径）。
- `OpenLocally`：下载到 `{cache}\plugins\open\<插件id>\<随机目录>\<文件名>`，用默认程序打开，并**监视这个文件**。文件被修改后，在状态栏提示“是否上传回 …？”，确认后执行 `put_file` 覆盖。临时目录在 LumaFiles 退出时清理，24 小时以上的残留在下次启动时清理。

### 8.5 凭据
- `FsSetCryptCallback` 传入的选项中声明“主密码已设置”（对应头文件中的常量），让插件使用宿主提供的密码存储。
- `CryptProc` 落到 **Windows 凭据管理器**（`CredWriteW` / `CredReadW` / `CredDeleteW`），目标名为 `LumaFiles/plugin/<插件id>/<连接名>`。复制、移动对应重命名操作；不弹界面的读取请求只读、不提示。这部分代码放在主进程，桥接进程只负责转发。
- **不**实现 TC 的主密码机制，也**不**读取 TC 的 `wcx_ftp.ini` 等加密存储。

### 8.6 后台传输（P3.5）
插件声明支持后台下载或上传时，传输进入现有的后台队列，在桥接进程的后台线程上执行（§5.4）；不支持时，传输期间该插件的其他调用排队等待，界面上显示“插件忙”。

---

> 2026-12-20 P3-a（WFX 桥接只读列目录，实测见 `docs/plugin-compat.md`）：协议 v5 新增 `LoadFs { dll, ini_name }` → `FsLoaded { root_name }`、`FsList { path }` → `FsEntries(Vec<FsEntry>)`；`FsEntry { name, attributes, size, last_write }`；错误 `NotAFileSystemPlugin` / `FileSystemAnsiOnly`。桥接新增 `fs_sdk.rs`（按官方 `fsplugin.h` 2.1：`FsDefaultParamStruct` 272 字节、接口 2.10；`WIN32_FIND_DATAW` 592 字节，偏移 44/564，单测校验）与 `fs.rs`：`LoadLibraryExW` 后要求 `FsInitW`+`FsFindFirstW`+`FsFindNextW`+`FsFindClose`；`FsInitW(0, ...)` 传入无界面占位回调（进度 0、日志忽略、`tRequestProcW` 恒 FALSE），`FsSetDefaultParams` → `FsGetDefRootName`（无则 DLL 主文件名）→ 目录用 `FsFindFirstW`/`FsFindNextW`/`FsFindClose`（`INVALID_HANDLE_VALUE`+`ERROR_NO_MORE_FILES`=空目录；过滤 `.`/`..`；上限 100000；任何路径都 `FsFindClose`）。`path` 是插件内路径（`\` 根、`\Sub` 子目录，不含根名）。宿主 `TcFsPlugin::open/root_name/list`（`Kind::Fs`）；`FsList` 超时只 `kill_bridge`。`plugins.toml` 新增 `[[fs]] { id, path, root_name="", enabled=true }`（id 与 content/viewer 共用）；CLI `noh plugin fs <wfx64> [--dir <插件内路径>]`。实测：`Uninstaller64.wfx64` 根名 `Uninstaller64` 列 170 条（中文名正确），`davplug.wfx64` 根名 `WebDAV` 列 2 条（`F7=new connection.txt`、`Quick connection`）；`\Quick connection` 因无凭据界面在 `FsFindFirstW` 挂起 30 秒→只杀桥接并报错；32 位 `envvar.wfx` 与 `DirSizeCalc.wdx64` 负例被拒。**未做（P3 余项）**：主界面侧边栏/`\\\根名\路径`/图标/列/刷新、`FsGetFileW`/`FsPutFileW`/`FsRenMovFileW`/`FsDeleteFileW`/`FsMkDirW`/`FsRemoveDirW`、`FsExecuteFileW`、`FsSetAttrW`/`FsSetTimeW`/`FsDisconnectW`/`FsStatusInfoW`、`FsSetCryptCallbackW`+凭据、`FsContent*`、`FsGetPreviewBitmapW`、后台传输、真实 WebDAV 服务器/`tc-plugins` 测试、ANSI 根名正确解码（现 UTF-8 有损，可 `root_name` 覆盖）。

> 2026-12-20 P3-b（WFX 只读浏览接入主界面；实测见 `docs/plugin-compat.md`）：新增 `nohrs-pages/src/explorer/wfx.rs`。侧边栏“插件”组（`view/sidebar.rs`，位于常用目录之后、此电脑之前）列出已启用 `[[fs]]` 根：根名取 `root_name`，为空用 `FsGetDefRootName`，同名追加 ` (2)`；每应用运行首次渲染时探测一次（短命桥接）并缓存。路径约定：`\\\` = 根列表，`\\\根名` = 插件根（送插件 `\`），`\\\根名\子目录` = 送 `\子目录`。`navigation.rs`：`read_folder_with_expand` 对 `wfx::is_location` 走 `wfx::read_location`（后台列表线程 `TcFsPlugin::open`→`list`，20s 超时只杀桥接，列表后桥接退出）；`parent_location` 依次 `子目录→根→\\\→此电脑`。`view/header.rs` 画 `插件 > 根名 > …` 面包屑并隐藏“用其他程序打开”；`places.rs` 把插件路径排除出虚拟地点；`state.rs` 的 tab 标题对 `\\\` 显示本地化“插件”。条目映射：`attributes&0x10`→`dir`，`size`，`last_write` FILETIME/10^7−11644473600→Unix 秒（无则 0），路径为当前目录 + `\` + name。防护：`lister.rs` 的 F3（`view_in_viewer`）与 `navigation.rs` 的 Enter/双击对插件文件只发通知“插件中的文件暂不能打开；目前可以使用插件浏览和列表。”；`preview.rs::read_preview` 对插件路径返回“插件中的文件暂不支持预览。”；`plugin_column.rs` 跳过 WDX 列；VCS/云同步/文件夹监视因 `Path::is_dir()` 为假自然跳过。夹具 `tcbridge_fixture_wdx` 增 WFX 导出（`LumaFixture`：`子目录`/`Deeper/leaf.txt`、`Empty Folder`→`ERROR_NO_MORE_FILES`、Unicode 名、`.`/`..` 过滤、未知路径 error 2）。debug 实测：侧边栏两个根、点击进入、子目录 Enter、空目录、真实 `Uninstaller64` 170 条、F3 防护、Alt+Q 预览消息、Alt+Up 回根列表；release 真实 app（Ctrl+B 打开侧边栏）浏览 `Uninstaller64`（170 条、大小/修改时间列有值）、F3/预览按钮防护，无残留桥接。**P3-b 余项**：打开/下载插件文件与预览、全部写操作（`FsPutFileW`/`FsRenMovFileW`/`FsDeleteFileW`/`FsMkDirW`/`FsRemoveDirW`）、`FsExecuteFileW`、凭据（`FsSetCryptCallbackW`/连接 UI）、`FsContent*`/`FsGetPreviewBitmapW`/后台传输/`FsDisconnectW`、设置页 `[[fs]]` 管理、根列表热刷新、桥接会话复用、搜索/网格/空间图在插件路径上的验证。

> 2026-12-20 P3-c（WFX 打开/下载/预览、写操作、`FsExecuteFileW`、`FsContent*` 列、`FsGetPreviewBitmapW`、设置页 `[[fs]]` 管理、根列表热刷新、会话复用；凭据与 WebDAV 按用户要求暂不做；实测见 `docs/plugin-compat.md`）：协议升 v6，补齐 `FsGetFile`/`FsPutFile`/`FsRenMov`/`FsDeleteFile`/`FsRemoveDir`/`FsMkDir`/`FsExecute`/`FsPreviewBitmap`/`FsContentFields`/`FsContentValue`/`FsStatus`/`FsDisconnect`/`FsSetAttr`/`FsSetTime` 及 `FsLoaded.background_flags`、`FsTransfer`/`FsOk`/`FsExecute`/`FsFields`/`FsValue`、`FsExecuteResult`、`FsField(Kind)`、`FsContentValue` 与 `FileSystemFunctionMissing`→`PluginError::NotSupported`。桥接按可选导出加载，缺函数不阻止加载；`FsStatusInfoW` 在每个批量操作外层自动发 Start/End（支持的操作见 `fs_call`），`FsPlugin::drop` 调 `FsContentPluginUnloading`。宿主 `TcFsPlugin` 增全部对应方法与 `fs_call` 统一超时杀桥接；`wfx::sessions()` 按插件 id 缓存 `Arc<TcFsPlugin>`，`invalidate_roots()` 递增 generation、清缓存与会话；设置页添加/开关/移除后调用并 `refresh_windows`，侧边栏/当前插件目录热刷新（根失效退回 `\\\`）。`materialize` 下载到 `<profile>/cache/wfx-open/<插件id>/<哈希>/<文件名>`；F3 先把插件文件下到本地再交查看器插件，无匹配/失败则用内置 `LumaPreview.exe` 打开本地副本（不再把 `\\\…` 交给查看器或 Shell）；Enter/双击走 `FsExecuteFileW`（Done 刷新提示 / OpenLocally 下载后用默认程序 / Navigate 换算插件路径跳转）；预览面板、预览 F3 按钮、Quick Look 基于下载副本，`preview_saveable=false`，目录显示无预览+插件位图。写操作：新建文件夹/重命名/删除（始终弹插件专用“永久删除、无回收站”确认；递归删除；无 undo/tag）；`wfx::transfer` 处理本地↔插件、同插件（`FsRenMovFileW`，Move=false 递归复制）、跨插件（临时副本），同名自动编号（**未接**现有冲突对话框/续传 UI）；本地↔本地流程不变；拖出到资源管理器忽略（P5）。`plugin_columns` 的 `插件id:字段名` 接 `FsContentGetSupportedField/GetValueW`（WFX 列在本地路径为空，WDX 列在插件路径为空；数字带 number 可排序；每行每格一次宿主调用，复用会话但未批量）；缩略图服务优先 `FsGetPreviewBitmapW`，NONE 回退内置图标/图标。`FsGetBackgroundFlags` 仅展示，未接后台传输队列；上传回写监视、凭据/WebDAV 为未做。夹具改为磁盘落盘（默认 `%TEMP%\luma-wfx-fixture`，不可写回退 `target/verify/wfx-fixture-root`），导出全部写/执行/内容/位图/后台标志/状态/断开/设置时间函数；debug 实测覆盖列、预览、F3 两种回退、Enter 三结果、新建/重命名/删除（含目录递归）、复制/剪切（同插件目录复制、本地↔插件上传下载）、网格缩略图、设置页 WFX 行与字段 chips、会话单桥接；release 以新桥接+主程序部署到 `D:\SoftDir\Luma`（`.bak-p3c` 备份），真实 `Uninstaller64` 只读浏览 170 条、设置页读到 3 个字段（Registry Key、Uninstall Command、Hotfix），真实写操作/打开未测；详见 `docs/plugin-compat.md` P3-c 节。


> 2026-12-21 P3.5（WFX 自定义图标、传输进度/暂停/取消、打开后上传回写；凭据与 WebDAV 仍暂不做；实测见 `docs/plugin-compat.md`）：协议 v7 增 `FsExtractIcon{path,small}`（复用 `Payload::Thumbnail`/`NoThumbnail`）与 `Event::FsProgress{source,target,percent}`。桥接 `FsExtractCustomIconW` 可选：`EXTRACTED` 不释放、`EXTRACTED_DESTROY` 读后 `DestroyIcon`、`DELAYED` 按 SDK 以 `FS_ICONFLAG_BACKGROUND` 重调一次、`USEDEFAULT`→`None`；`icon_pixels` 经 `GetIconInfo`→`bitmap_pixels`→释放两张位图。`tProgressProcW` 回调把插件进度作为 `Event::FsProgress` 发回宿主；宿主 `TcFsPlugin::custom_icon`/`subscribe_progress`、`FsProgressEvent`、engine `fs_extract_icon` 与事件分发。页面 `wfx::custom_icon` + `bitmap_image`（BGRA→RGBA，同时修正 `preview_bitmap` 的颜色通道）；`thumbnails` 对 WFX 条目图标优先插件自定义图标，否则回退内置字形；图标按路径/尺寸走既有缩略图缓存（未按插件返回的图标名缓存）。传输：`wfx::transfer` 接收 `TransferProgress`，在顶层条目与树内文件之间 `wait()`（暂停/取消生效点）并更新 detail；`start_wfx_transfer` 打开现有进度对话框（标题 复制/移动），缓存会话的进度转发线程把 `Event::FsProgress` 写成 `源 → 目标 · N%`；`ActiveTransfer.cancel_hook` 在取消时调用 `wfx::kill_transfer_bridges` 于后台结束涉及的缓存桥接，使卡在单个大文件插件调用中的传输立即返回（连接/会话状态丢失，下次调用重启重连，不计崩溃）；取消后状态 `已取消：…`、无半成品。上传回写：Enter/双击 `OpenLocally` 成功 `open_entry` 后，`watch_opened_plugin_file` 以 `(len, mtime)` 基线每 600ms 轮询本地副本（最多 30 分钟，面板关闭即停），变化后弹确认框（Cancel/Enviar），确认→后台 `upload_back`（`FsPutFileW` overwrite）→刷新+状态；取消后不再提示该副本；F3/查看器副本不监视。夹具：`FsExtractCustomIconW` 用系统图标覆盖 `EXTRACTED`/`EXTRACTED_DESTROY`/`DELAYED`→`BACKGROUND`/`USEDEFAULT`；`FsInitW` 保存 `tProgressProcW`，`FsGetFileW`/`FsPutFileW` 报 0→100，`beta.bin` 故意 0→33→66→100 每步停 2.5s 供观察/取消。debug 实测图标六种结果、进度对话框与 `beta.bin → beta.bin · 0%` 事件、取消（无文件、桥接结束、下次重启）、上传回写（本地 1234→1260B，插件 1260B 含新文本，状态“文件已上传回插件。”）；release 部署 `.bak-p35`，真实 `Uninstaller64` 170 条显示插件提取的真实程序图标（含 DELAYED 重试）。未做：`BG_ASK_USER` 独立后台连接、暂停的 UI 实测、真实插件传输/取消/上传回写、图标名缓存/网格回退图标等，详见 `docs/plugin-compat.md` P3.5 节。


## 9. 查看器插件接入（P2）

### 9.1 查看器窗口（F3）：由桥接进程拥有
- 原生 TC 插件需要一个父 HWND。P2 把**整个查看器窗口放在桥接进程里**：一个普通的 Win32 框架窗口（标题栏加菜单），插件窗口是它的子窗口。这样避免了跨进程的父子窗口，是最稳的做法。
- 窗口的 owner 设为 LumaFiles 主窗口（允许跨进程设置 owner），这样它跟随主窗口最小化，并显示在主窗口之上。
- 菜单和按键与 TC Lister 对齐（只做列出的这些）：
  - `1`–`7` 切换模式：`1` 文本、`2` 二进制、`3` 十六进制、`4` 插件或多媒体、`5` HTML、`6` Unicode、`7` UTF-8。P2 只做 `1` 和 `4`：`1`（以及 `2/3/5/6/7`）关闭插件窗口、交给 LumaFiles 的内置预览；`4` 循环到下一个查看器插件（强制打开当前文件，跳过 detect）。
  - **`N` / `P`（以及 `空格` / `Backspace`）是切文件，不是切插件**（以 TC Lister 截图为准，修正早期稿）：切到 F3 当时列表里的下一个、上一个文件；先用当前插件（若它仍接受该文件），否则按 detect 顺序找下一个，都不行就回退内置预览。**插件切换**走 `插件` 菜单（列出已启用插件并勾选当前项、`内部查看器（不使用插件）`）或 `4` 循环；菜单/`4` 强制指定插件时跳过 detect（手动 FORCE 语义）。
  - `Ctrl+F` / `F3` 搜索（小查找窗，Enter → `ListSearchTextW(..., lcs_findfirst)`，Esc 取消；插件未导出 `ListSearchTextW` 时菜单项置灰）；`Ctrl+C` 复制、`Ctrl+A` 全选（`ListSendCommand(lc_copy / lc_selectall)`）；`W` 自动换行、`F` 适应窗口（翻转对应 `lcp_*` 位，`ListSendCommand(lc_newparams, 全部 show flags)` 并更新菜单勾选）；`Esc` 关闭；`F2` 重新加载；`F1` / `帮助 › 关于 Lister…` 弹说明。
  - TC 约定插件把自己不处理的按键发回父窗口，但真实插件并不都这么做（slister 的键盘焦点在自己的子窗口/线程上）。P2-c 在查看器线程安装 `WH_KEYBOARD_LL` 低级键盘钩子：只有**前台窗口属于本桥接进程**时才认这些键（别的前台程序一键不碰；查找弹窗/关于框打开时挂起；焦点在 EDIT/ComboBox/RichEdit/Scintilla 等文本框时不抢裸字母、空格、Backspace），命中就吞掉并转成同一条菜单命令；钩子装不上时退回消息泵拦截。窗口菜单命令与键盘共用同一套命令 id 与 `run_command`。
- TC Lister 外观（P2-c）：框架窗标题 `Lister - [<文件或文件夹的完整路径>]`；默认 900×620（本进程逻辑坐标，150% DPI 下 1350×930 物理像素）居中于 owner；创建时不带 `WS_VISIBLE`，`ListLoadW` 成功后 `ShowWindow`（不闪白）；`lcp_darkmode` 为真时 `DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE=20)` 深色标题栏；窗口图标从宿主传的 `icon`（LumaFiles.exe）用 `ExtractIconExW` 取出，取不到退回 `IDI_APPLICATION`；原生菜单栏为 `文件 / 编辑 / 选项 / 插件 / 编码 / 帮助`，文案由宿主用 `t!` 按当前语言传入（桥接不依赖 `nohrs-core`；CLI 未传时用英文默认）。窗口移动/缩放结束（`WM_EXITSIZEMOVE`）、打开后与关闭前上报 `ViewerBounds{frame}`，宿主在本次 app 会话内记住最后位置与大小，下次 F3 把窗口放回原处（不跨重启持久化）。
- 桥接→宿主事件（协议 v3）：`ViewerCommand::{NextFile, PrevFile, Reload, CyclePlugin, SwitchPlugin{id}, UseBuiltin}` 与 `ViewerBounds{frame}`；`ViewerOpen` 新增 `frame` / `icon` / `plugins`（插件菜单项与当前项）/ `labels`（装箱，避免请求枚举过大）。宿主 `TcViewerPlugin::subscribe_events()` 在打开前订阅；`lister.rs` 每次会话起一个 `lister-watch` 线程收事件并串行（`GATE`）重开会话/切插件/回退预览。
- 卡死隔离：F3 的 `ListLoadW`（打开查看器）超时预算 8 秒（CLI 仍用默认 30 秒），超时后 `TcViewerPlugin::kill_bridge()` **只杀该桥接进程**并按该插件失败处理（下一个候选或内置预览）；`ListCloseWindow` 超时同样只杀桥接。主窗口全程不等待插件（等待在工作线程），实测挂起的 WLX 期间主窗口 `Responding=True` 且可 `PrintWindow` 截图。
- 深色模式：LumaFiles 当前是深色主题时，`ViewOptions.dark = true`，映射为 2.13 的深色模式标志；框架窗口用 `DwmSetWindowAttribute(DWMWA_USE_IMMERSIVE_DARK_MODE)`。
- 用户按 `N` 一路切到最后，或者没有任何插件匹配时：关闭插件窗口，用 LumaFiles 的内置预览打开这个文件（内置预览是 gpui 窗口，和插件窗口相互独立）。

> 2026-12-20 P2-b（F3 最小闭环，实测见 `docs/plugin-compat.md`）：快捷键表新增 `Ver no visualizador`（id `view_in_viewer`，默认 `f3`，可在 `[keybindings]` 改）；实现于 `nohrs-pages/src/explorer/lister.rs`。F3 取当前选中项（`selected_paths()` 第一项），**没有选中项时只在状态栏提示 “Selecione um arquivo ou pasta para ver.”，不开任何窗口**（对齐 TC 先选对象的提示）。有选中项时在后台线程按 `plugins.toml` 的 `[[viewer]]` 顺序逐个候选（新表，与 `[[content]]` 共用一个 id 命名空间；字段 `id` / `path` / `detect` / `enabled`）：`TcViewerPlugin` 一插件一桥接，detect 取用户 `detect` 覆盖或 `ListGetDetectString`，由 `nohrs_plugins::detect` 求值（EXT/SIZE/`[n]`/FIND/FINDI/FORCE/MULTIMEDIA/比较/`!`/`&`/`|`/括号；`FORCE` 自动选择时不成立；无法解析按空串=尝试所有文件并记日志；`MULTIMEDIA` 按官方文档恒真）；第一个匹配且 `ListLoadW` 成功的胜出——窗口 owner=主窗口 HWND、居中、深色主题传 `lcp_darkmode`。胜出会话存进程级槽位，桥接与窗口保持打开；下一次 F3 先关闭旧的。没有启用的查看器插件、没有插件匹配、都已试但打不开、或 `plugins.toml` 读不了：回退到内置预览（`LumaPreview.exe`，与“在新进程预览”同一程序），状态栏分别给出信息/警告；内置预览起不来时报错。设置页 → 插件新增 “Visualizador (WLX)” 组：列出 `[[viewer]]`（顺序即优先级）、Ativar/Desativar、Remover、`Adicionar plugin de visualizador…`（选 .wlx64，PE 头须 x64，原地引用），替换原来的 “Em breve” 占位。**尚未做**：TC Lister 的框架菜单栏（文件/编辑/选项/插件/编码/帮助）与子项、`1`–`7` 模式切换、插件窗口有焦点时的 `N` / `P` 切插件、`Esc` 关闭、`Espaço` / `Backspace` 切下一个文件、搜索/复制/全选/换行/适应窗口、`4` 回插件、`viewer_policy`（固定插件优先，`builtin_first` 未做）、预览面板嵌入与缩略图（S1 失败分支）、手动按 FORCE 选插件的入口、`detect` 无法解析时设置页标红、`lcp_darkmodenative`。

### 9.2 预览面板（Ctrl+Q 的对应物）：需要先做技术验证
> 2026-12-19 记录：Spike S1 延后到 P2 开工前；P0 只交付桥接进程、协议与 CLI probe。
>
> 2026-12-20 实测（S1 **未通过**，详见 `docs/plugin-compat.md` S1 表）：独立进程的 `WS_CHILD` 窗口 `SetParent` 到 gpui 主窗口后不可见（被 gpui 的 DirectX 内容覆盖，子窗口自身仍以约 60 次/秒收到 `WM_PAINT`）；点击其区域时主窗口也收到点击并选中下方行、子窗口拿不到键盘焦点；子窗口线程在 `WM_PAINT` 里死循环时主窗口 `Responding=False`，结束子进程才恢复。→ 预览面板按本节的失败分支：**只显示 `thumbnail()` 静态图 + “在查看器中打开（F3）”按钮**；F3 查看器窗口（§9.1，桥接进程拥有的顶层窗口）照常做。

目标：在 gpui 主窗口的预览面板区域里嵌入插件窗口。做法：
1. `nohrs-pages/src/plugin_slot.rs` 在 gpui 主窗口的 HWND 下创建一个 `WS_CHILD` 的“插槽”窗口，每帧布局变化后用 `SetWindowPos` 让它对齐预览面板的位置和大小。
2. 把插槽窗口的 HWND 交给桥接进程，作为 `ListLoadW` 的 `ParentWin`。这就成了**跨进程的父子窗口**。

跨进程父子窗口会让两个线程的输入队列连在一起：任何一方卡住，另一方的输入也会卡住。因此 **P2 开工前必须做技术验证（Spike S1）**，逐项验证并记录结论：
- a. 插件子窗口能画在 gpui 的 DirectX 内容**之上**，没有闪烁和黑块。
- b. 预览面板拖动大小、切换左右位置、窗口最大化时，插件窗口能跟上。
- c. 焦点：点击插件窗口能接收键盘输入，`Tab` / `Esc` 能回到 LumaFiles。
- d. **卡死隔离**：用一个故意在 `ListLoadW` 里无限循环的测试插件，验证 LumaFiles 主窗口还能操作；如果被拖住，看 3 秒后杀掉桥接进程能否恢复。
- e. 用基于 WebView2 的插件（例如 TorrentLister_WLX）和 Chromium 内核的插件（例如 wlx-edge-viewer）各测一次。

Spike 任何一项失败：预览面板**不嵌入窗口**，改为显示 `thumbnail()` 的静态图，加一个“在查看器中打开（F3）”按钮。把失败原因记录在 `docs/PERFORMANCE.md` 或新的 ADR 里，留给以后处理。

> 2026-12-25（预览面板优先用查看器插件，WLX）：S1 失败的 `WS_CHILD` 路线不再使用；改为**桥接进程拥有的无边框顶层弹出窗口**（`Request::ViewerPopup`，协议 v8；`WS_POPUP | WS_EX_TOOLWINDOW`，owner = 主窗口，`SW_SHOWNOACTIVATE`），由 `explorer/plugin_slot.rs` 的槽位线程每 16 ms 用 `SetWindowPos(SWP_ASYNCWINDOWPOS)` 对齐到 `explorer/view/preview.rs` 每次绘制时报告的预览内容区矩形（`BoundsSink`）。`explorer/plugin_preview.rs` 在 `preview.rs` 的读取任务里**先**按 `[[viewer]]` 顺序走各启用插件的 detect（复用 `viewer_thumb::probe` 的缓存），命中的用 `TcViewerPlugin::open_popup` 打开；插件窗口起来后预览面板只显示它的弹出窗口，不再启动内置预览；没有插件匹配、`ListLoadW` 失败或 `open_popup` 失败时照旧走内置预览。`Alt+Q` 隐藏/`Space` Quick Look 关闭时停止该插件会话（桥接关闭窗口并退出）；重新显示时若当前预览来自插件则重新加载；`Esc` 在插件弹窗内由桥接键盘钩子关闭弹窗，宿主监测到窗口消失后改用内置预览（同一文件不再自动重试插件）。插件弹窗位于预览内容区，不覆盖面板标题栏。**已知边界**：只接 WLX 查看器（WASM viewer 的 `use_in = quick_view` 仍未接入面板）；`builtin_first` 顺序与 `[viewer_policy]` 配置尚未实现；弹窗不随预览面板的圆角裁剪；写操作/保存不适用于插件预览；拖动窗格时弹窗跟随有一个槽位轮询周期（约 16 ms）的滞后。

### 9.3 缩略图
`thumbnails.rs` 的取图顺序变为：自定义缩略图（如果有）→ Shell → **查看器插件的 `thumbnail()`**（按插件优先级，只问 `use_in` 里包含 `thumbnail` 的插件）→ 类型图标。插件缩略图使用同一套磁盘缓存，缓存键里加上插件 id 和插件文件的修改时间。

> 2026-12-20 P2-d（查看器缩略图 + 预览面板 F3 按钮，实测见 `docs/plugin-compat.md`）：协议 v4。`Payload::Loaded` 增 `preview_bitmap`；新增 `Request::ViewerThumbnail { file, width, height }` → `Payload::Thumbnail { width, height, bgra }`（顶向下 32 位 BGRA、base64）与 `BridgeError::NoPreviewBitmap` / `NoThumbnail`。桥接 `viewer.rs` 探测并调用 `ListGetPreviewBitmapW`（`WCHAR* file, width, height, contentbuf = 文件前 8192 字节, contentbuflen`），`HBITMAP` 用 `GetDIBits` 读成顶向下 32bpp BGRA（全 0 alpha 补 `0xFF`）后 `DeleteObject`；缩略图命令在查看器线程处理、不开窗、不影响已开 Lister 会话；`TcViewerPlugin::preview_bitmap_supported()` / `thumbnail(file, w, h)`；超时只 `kill_bridge`。页面 `explorer/viewer_thumb.rs`：启用 `[[viewer]]` 按序，按插件文件 mtime 缓存 `detect` + 是否导出缩略图函数（每插件每 app 运行只探测一次），导出且 detect 匹配（`FORCE=false`，用户 `detect` 优先）才开 6 秒看门狗的短命桥接取图，渲染成 `RenderImage`；`thumbnails.rs::work_slow` 在 Shell `Mode::Generate` 无图后调用它，故预览面板 / Quick Look（Space）/ 网格（`Kind::Thumbnail`）自动使用（图标 `Kind::Icon` 不走插件）。预览面板 `(此文件无预览)` 分支新增 `在查看器中打开 (F3)` 按钮（`t!` 9 语言，1187→1188 键），点击走同一 `view_in_viewer` 路径。测试夹具增 `ListGetPreviewBitmapW`（≤96×64 蓝橙棋盘+黄边+红心）与 `ListLoadW` 仅在文件名含 `hang` 时挂起。**未做/未测**：真实 WLX 均未导出缩略图函数（只用夹具验证）；未接独立磁盘缓存/缓存键加插件 id+mtime（沿用 `Thumbnails` 内存槽与重试）；未单独测试挂起在缩略图函数中的看门狗；`use_in` 限制、WebView2/Chromium 插件未测。

### 9.4 与内置预览的顺序（Q2 已确认：一律插件优先）
- 默认 `viewer_policy.order = "plugins_first"`：按 `[[viewer]]` 的数组顺序依次尝试，第一个检测字符串匹配并且 `open` 成功的胜出；**所有插件都不匹配或都打开失败**时，才用 LumaFiles 内置预览。图片、PDF、音视频、3D 文件**不做例外**，与 TC 行为一致。
- 同样适用于预览面板（`quick_view = true` 时）和缩略图以外的所有查看场景；缩略图的顺序仍按 §9.3（Shell 优先，因为它快且有系统缓存）。
- 用户可以把 `order` 改成 `builtin_first`。另外在查看器窗口里按 `4` 回到插件、按 `N` / `P` 切换插件；内置预览中提供“用插件打开”入口，方便临时切换。
- 性能约束：插件优先意味着每打开一个文件都要先求值所有查看器插件的检测字符串。求值必须在后台进行；用到 `FIND` 时，所有插件共享同一份已读取的文件头（§4.2）。预览面板切换文件时，**等待插件结果最多 300 ms**，超过就先显示内置预览，等插件加载完成后再替换，避免方向键快速浏览时出现空白。

---

## 10. WASM 原生插件（P4）

- 三个 world（`fs-plugin` / `viewer-plugin` / `content-plugin`）和所有类型定义在 SDK 文档 §3 中定稿，WIT 文件放在 `crates/nohrs-plugin-host/wit/`，SDK 模板仓库从这里复制。
- 与现有 `docs/plugin-api.md`（`nohrs:plugin@0.1.0`）的关系：
  - `previews` 由 `viewer` 取代；`decorations`（图标角标、颜色）保留；`commands`、`events` 保留。
  - 新版本为 `lumafiles:plugin@0.2.0`（包名见 §17 Q1）。0.1.0 还没有实现，也没有用户，直接废弃，不做兼容。
  - 两条路线和本文的 D1–D7 决策已记录在 [ADR 0010](./adr/0010-tc-plugin-kinds-and-native-bridge.md)；`plugin-api.md`、`plugin-overview.md`、`ROADMAP.md` 已加上指向本文的说明。
- **权限**：沿用 `docs/plugin-permissions.md`，新增两项：
  - `sockets = ["host:port"]`：给 SFTP 这类需要原始 TCP 的文件系统插件用，走 WASI sockets；P4.5-d 已落地（仅 fs；允许的 host 形式为 IPv4 字面量、方括号 IPv6、具体 DNS 名或 `*`，不支持 `*.example.com` 这类域名通配，详见 §10 P4.5-d）；
  - `edit_fields = true`：内容插件需要修改文件元数据时声明（规划项，P4 的 `set`/writable-blob 尚未实现）。
- **按句柄授权**：查看器插件和内容插件**不需要** `read_paths` 权限。宿主只把用户正在看的文件以只读 `blob` 句柄传给插件，插件拿不到路径之外的任何文件。

---

> 2026-12-21 P4-a（WASM 原生插件第一批：content world 端到端 + 开发者 CLI + Rust 模板/示例；实测见 `docs/cli.md` §8.3–8.6 与 `crates/nohrs-plugin-host/tests/README.md`）：新增 `crates/nohrs-plugin-host`（lib `nohrs_plugin_host`），wasmtime 52 + wasmtime-wasi 52（WASI p2 同步 linker；`wasmtime` 用 `default-features=false, features=["anyhow","async","component-model","cranelift","runtime","std"]`，`wasmtime-wasi` 用 `p2`——**不能开 `cache`**：会拉 zstd 0.14→zstd-sys 2.2，破坏 tantivy 的 `zstd/experimental`；Cargo.lock 已把 zstd-sys 钉回 2.0.16）。`wit/lumafiles-plugin.wit` 为权威 WIT：`package lumafiles:plugin@0.2.0`，接口 `types`（含 `timestamp/attrs/entry/image/plugin-error/blob/writable-blob`）、`host`（log/kv/secret/ask/notify/language/dark-mode/progress）、`lifecycle`、`content`、`viewer`；world `content-plugin`（`import host; import types; export lifecycle; export content;`——`import types;` 是必需的，guest 才能调用 host 持有的 blob 资源）与 `viewer-plugin`；`fs-provider`/`fs-plugin` 尚未写入 WIT（需要 WASI streams/sockets/http 依赖）。宿主 `PluginManifest::load/from_toml_str`（id `[a-z0-9_]{1,32}`、api `0.2`、kinds 校验、未知字段容忍、`[content] detect` 覆盖）与 `ContentPlugin::open/detect_string/guest_detect_string/fields/get/fulltext/set/dir_changed/shutdown`；`WasmFieldDef/Kind/Flags/Result/Value`（10 种 kind、5 种结果、单位/选项透传、`get` 的 Slow→allow_slow 流程）；host imports：`log/notify`→tracing，`kv-*`→`<data_dir>/kv/<hex>` 持久文件，`secret-*`→安全默认（get None / set NotSupported）、`ask`→None、`progress.report`→true，language/dark-mode 来自 `HostOptions`；blob 只读、按路径读、单次 read 上限 4 MiB，get/fulltext 结束即删句柄（包括 trap）；WASI `/data`、`/cache` 预挂载。**限制**：无 fuel/epoch 超时看门狗（同步调用，需在后台线程）；guest trap 后 wasmtime 组件实例不可重入，后续调用返回 `HostError::Wasm("cannot enter component instance")`，调用方应丢弃并重新 `open`；`set`/writable-blob、真实凭据/提问/通知、viewer 运行时加载、fs world、共享 Engine 缓存尚未实现；`noh plugin dev` 暂只打印不可用提示。CLI：`noh plugin new <name> --kind content --lang rust [--dir]`（Rust content 模板，viewer/fs 明确拒绝、不覆盖已有目录）、`noh plugin build [dir]`（`cargo build --target wasm32-wasip2 --release`，复制到 `dist/<id>.wasm`）、`noh plugin test --file <FILE> [--dir] [--wasm]`（打印 detect/字段/值，Slow 自动重试 allow_slow）；模板在 `crates/nohrs-cli/templates/`、WIT 经 `include_str!` 共享自 host crate；示例 `plugins/linecount`（Lines:int64 行数，`samples/hello.txt` 5 行，`[content] detect` 可覆盖）；`docs/cli.md` §8.3–8.6。测试：`cargo test -p nohrs-plugin-host` 14 unit + 12 真实组件集成 + 1 doctest；`cargo test -p nohrs-cli --lib -- plugin` 31、`--test plugin_wasm` 5；host/cli clippy `-D warnings` 干净；`cargo check -p nohrs` 通过。**本批未接主界面**：WASM 插件的 `plugins.toml` 条目/安装/管理、设置页卡片、列选择与 WDX 列管的统一、detect 过滤、`.lfp` 打包、TS/Python 模板、`dev` 热重载、viewer/fs 运行时为下一批；主程序行为与已部署 release 不变。


> 2026-12-22 P4-b（WASM content 插件接主界面）：`plugins.toml` 增 `[[wasm]] { id, path, enabled }`（`path` 可为插件目录、`plugin.toml` 或 `.wasm`；`next_id` 跨 content/viewer/fs/wasm 去重）；`PluginsFile.wasm`/`wasm_plugin(id)`。`explorer/wasm_content.rs`：按插件 id 缓存 `ContentPlugin`（`data`/`cache` 在 `<config>/plugins/wasm/{data,cache}/<id>`），`fields`/`value` 阻塞调用只跑在后台 worker；`path` 解析：目录或 `plugin.toml` 找 `dist/<id>.wasm` 再找 `target/wasm32-wasip2/release/<id>.wasm`，`.wasm` 找同目录或上级 `plugin.toml`；`WasmFieldResult/Value` 映射为 `FieldResult/FieldValue`（Int→Int64、Float、Bool、Text、Date/Time、DateTime→Windows ticks、Choice→选项标签；Empty→Empty、Slow→Delayed、OnDemand→OnDemand、Unsupported→NotSupported、Plugin/Io→FileError）；guest trap 后从缓存移除，下次重新打开。`plugin_column.rs`：`<id>:<字段名>` 解析顺序 WDX → WASM → WFX；WASM 列只对本地路径求值（插件路径为空），走既有 `outcome`/慢值重试/排序/数字列。设置页 `settings/plugins.rs` 新增第五张卡“原生 WASM 插件”（`Plugins nativos WASM`，WFX 之后、导入卡之前）：每行 id、`path · 状态`（读取中/错误/`Campos carregados (n): …`）、停用/启用、查看字段、移除、字段 chips（过滤 FullText/空名，写回 `[ui] plugin_columns`）；启用条目进入页面自动后台读字段，禁用条目只在“查看字段”时读；`Adicionar plugin WASM…` 用文件选择器选 `.wasm` 或 `plugin.toml`，先后台校验（打开组件并读字段）再以 `next_id(path)` 保存，失败显示 `Não foi possível abrir {path}: {error}` 且不写配置；`save_plugins` 成功/失败都 `wasm_content::invalidate()`，成功后照旧刷新窗口。i18n 新增 4 键（`Plugins nativos WASM`、`Adicionar plugin WASM…`、`Nenhum plugin WASM nativo ainda.`、`Escolha um componente WASM (.wasm) ou plugin.toml de um plugin nativo.`），总数 1215 keys × 9 语言。debug 实测（真实 `plugins/linecount` 组件）：debug `plugins.toml` 加 `[[wasm]] linecount path=D:\BoBO\prime-files\plugins\linecount`，`[ui] plugin_columns=["linecount:Lines"]`；本地目录两文件列表中 `Lines` 列显示 `hello.txt=5`、`big.txt=3`（>1MB 走 Slow→allow_slow 重试），截图 `target/verify/p4b-debug-columns.png`；设置页显示原生 WASM 卡片：`linecount`、`D:\BoBO\prime-files\plugins\linecount · 已加载 1 个字段: Lines`、停用/查看字段/移除、`Lines` 选中 chip、添加 WASM 插件按钮（`target/verify/p4b-debug-settings-wasm.png`）。测试：`settings::plugins` 8 passed、`explorer::plugin_column`+`wasm_content` 6 passed、plugins lib 39、core i18n 9 通过；pages/plugins/cli clippy `-D warnings` 干净。**release 部署与真机**：重新 release 构建（含 wasmtime，约 5m37s）`LumaFiles.exe` 73,355,776B（00:37），部署到 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4b`、`userdata/{config,plugins}.toml.bak-p4b`）；真实 `plugins.toml` 追加 `[[wasm]] id="linecount" path='D:\BoBO\prime-files\plugins\linecount' enabled=true`，`config.toml` 的 `plugin_columns` 为 `["linecount:Lines", "dirsizecalc:Size", "dirsizecalc:File Count", "dirsizecalc:Contains Files", "uninstaller64:Registry Key", "uninstaller64:Hotfix"]`（linecount 放首位；列宽不足时插件列会被基础列挤出视口——加宽窗口到 2380×1120 后可见 `Lines`：big.txt=3、hello.txt=5，`target/verify/p4b-release-columns.png`；真实 app 最终 pid 38816，sha256 与 target/release 一致）。`noh plugin dev [DIR] [--plugins-file FILE]` 从“未实现”改为真实命令：构建后把插件目录写入 `[[wasm]]`（同 id 更新并 enabled=true），输出 `registered …` 与 `note restart LumaFiles…`；**尚无热重载**，重启后生效；实测 `noh plugin dev plugins/linecount --plugins-file target/verify/p4-dev-plugins.toml` 成功写入（`target/verify/p4-dev-cli.out`），CLI lib 31、plugin_wasm 5 通过。**本批未做**：viewer/fs world 运行时与接入；`.lfp` 打包/插件商店、`dev` 热重载、detect 过滤、按插件字段搜索/重命名模板、WASM 插件设置 schema、`set`/edit_fields；文件选择器无扩展名过滤（选错后在后台校验阶段拒绝）；窄窗口下插件列被基础列挤出的既有布局行为未改。


> 2026-12-22 P4-d（`.lfp` 打包/安装 CLI）：`noh plugin pack [DIR] [--out DIR] [--no-build]` 构建（或复用 `dist/<id>.wasm`）并写 `<out>/<id>-<version>.lfp`（zip，deflate）：`plugin.toml`、`component.wasm`、可选 `README.md`/`LICENSE`/`icon.png`/`i18n/*.toml`；输出 `packed`/`entries`。`noh plugin install <FILE.lfp> [--install-dir DIR] [--plugins-file FILE]`：校验 zip 与 `plugin.toml`（当前仅 content），拒绝绝对路径/`..`/盘符/反斜杠条目，解压到临时目录后原子替换 `<install-dir>/<id>/`（`plugin.toml` + `dist/<id>.wasm` + 附带文件；`--install-dir` 相对路径先转绝对再登记），把绝对路径 `path` 写入/更新 `plugins.toml` 的 `[[wasm]]`（`enabled = true`）；输出 `installed`/`registered`/`note restart LumaFiles…`；无热重载。实测 `noh plugin pack plugins/linecount --out target/verify/p4-pack --no-build` → `linecount-0.1.0.lfp` (33,580B，entries plugin.toml, component.wasm, README.md)；`noh plugin install … --install-dir target/verify/p4-installed --plugins-file target/verify/p4-installed-plugins.toml` 后 `plugins.toml` 记录绝对路径 `D:\BoBO\prime-files\target\verify\p4-installed\linecount`，`noh plugin test --dir <installed> --file samples/hello.txt` 得 `Lines = 5`；证据 `target/verify/p4-{pack,install}-cli.out`；CLI lib 31 passed、`plugin_wasm` 6 passed（含 pack→install→test 往返测试，无 dist 时跳过）、clippy `-D warnings` 干净；`docs/cli.md` §8.7–8.8。**未做**：设置页/拖拽安装 `.lfp`（目前用 CLI 安装后重启）、签名/SHA-256 校验/在线源、viewer/fs 包安装与运行时、`.lfp` 内多语言发现、卸载命令、热重载。


> 2026-12-22 P4-e（viewer world 宿主运行时 + TextPeek 示例 + CLI `test-view`）：`nohrs-plugin-host` 新增第二套 bindgen `bindings_viewer`（`viewer-plugin` world，共用 `with` 映射与 `host`/`types` 导入）并把 `host`/`types` 导入实现改为 `impl_host_imports!` 宏按 bindings 展开（`host.rs`；blob 的 `PluginError` 在 viewer 侧做结构映射）。`PluginManifest.viewer: ViewerManifest { detect: Option<String>, use_in: Vec<String> }` 解析 `[viewer]`。`WasmViewer::open(manifest, wasm, HostOptions)`（WASI p2 `/data` `/cache`，`lifecycle::init`）；`detect_string`/`guest_detect_string`；`open_file(file, ViewerOptions) -> WasmDocument`（`Text{text,monospace,syntax}`、`Image(WasmImage{width,height,rgba})`、`Table{columns,rows,total_rows}`、`Paged{page_count,page_width,page_height}`）；会话操作 `content`、`rows_at`、`render_page`、`search(WasmSearchFlags, from: Option<WasmHit>)`、`set_options`、`thumbnail`、`close_session`、`shutdown`；guest 传回的资源为 wasmtime `ResourceAny`，经 `world.lumafiles_plugin_viewer().session().call_*` 调用并 `resource_drop`；trap 后同 content 不可重入。示例 `plugins/textpeek`（`viewer-plugin` world，WIT 共享副本；`[viewer] detect='EXT="TXT" | EXT="LOG" | EXT="MD"'`，`use_in=["viewer","quick_view"]`；`open` 读 ≤4MiB/调用、最多 500 行，返回带行号的等宽 `text-doc`，`set-options` 空操作，`thumbnail` None，`rows_at` 空，`render_page` NotSupported）。CLI `noh plugin test-view --file <FILE> [--dir] [--wasm]` 用 `WasmViewer` 打印 detect 与 document（text 逐行 `  | `）；`docs/cli.md` §8.9。测试：`crates/nohrs-plugin-host/tests/viewer_plugin.rs` 真实 `tests/fixtures/textpeek.wasm`（102,566B，由 `plugins/textpeek` 构建）通过——detect、行号文本、set_options、close_session 后报错、shutdown；`nohrs-plugin-host` 其余 content 测试保持；CLI `plugin_wasm` 新增 test-view 用例；clippy 干净。**未做**：WASM viewer 接入主界面 F3/预览/缩略图（当前仅宿主 + CLI 可验证）；viewer 模板 `noh plugin new --kind viewer`、打包/安装/设置页对 viewer 的支持；fs world；`noh plugin test-view` 暂不渲染 image/paged 像素与 `rows-at`/`search` 的 CLI 演示。


> 2026-12-22 P4-f（viewer 模板 + `new/build/dev/pack/install` 支持 viewer）：`noh plugin new <name> --kind viewer` 生成 Rust viewer 模板（`crates/nohrs-cli/templates/viewer/{plugin.toml.tmpl,lib.rs.tmpl,README.md.tmpl}` + 共享 Cargo.toml/WIT/samples/.gitignore；`plugin.toml` `kinds=["viewer"]`、`[viewer] use_in=["viewer","quick_view"]`；lib 实现 `viewer-plugin` world：`.txt/.log/.md` → 等宽行号 `text-doc`，最多 500 行/4 MiB，截断提示；`--kind fs` 仍拒绝）。`noh plugin dev`/`install` 接受 content 或 viewer（`fs` 拒绝）；`pack` 本就不限 kind；`noh plugin install` 的 `.lfp` 包可含 viewer。设置页 WASM 卡片：非 content 条目（viewer）不再尝试按内容宿主打开，`wasm_content::fields` 返回空字段（不显示列 chips）。实测：`noh plugin new demo_viewer --kind viewer --dir target/verify/p4-new-viewer` → `noh plugin build target/verify/p4-new-viewer/demo_viewer`（`dist/demo_viewer.wasm` 102,704B）→ `noh plugin test-view … --file samples/hello.txt` 输出 `demo_viewer (viewer)`、`detect EXT="TXT" | EXT="LOG" | EXT="MD"`、`document text (5 lines, monospace=true, syntax=none)` 带行号 1–5；`noh plugin pack …` → `demo_viewer-0.1.0.lfp` (35,929B)；`noh plugin install … --install-dir target/verify/p4-new-viewer-install --plugins-file target/verify/p4-new-viewer-plugins.toml` 成功登记，安装副本 `noh plugin test-view` 仍渲染 5 行文本。证据 `target/verify/p4-new-viewer-cli.out` 等（`target/verify/` 忽略）。测试：CLI lib plugin 32 passed（含 viewer 模板生成与 fs 拒绝）；`plugin_wasm` 7 passed（更新 new/dev 用例）；host 既有 14+12+1+1 通过；clippy/fmt 待本轮收尾。**未做**：WASM viewer 接主界面 F3/预览/缩略图；设置页对 viewer 条目的 detect/use_in 展示与安装 `.lfp` 按钮；`noh plugin new --kind fs`；fs world；热重载。


> 2026-12-22 P4-g（WASM viewer 接主界面 F3）：新增 `explorer/wasm_viewer.rs` 与新窗口类 `nohrs_core::window_class::WASM_VIEWER = "LumaFiles_WasmViewer_WinClass"`。`view_in_viewer` 的 F3 工作线程对**本地文件**先尝试已启用的 `[[wasm]]` viewer 插件（按 `plugins.toml` 顺序；插件文件先 `wfx::materialize` 成局部副本后仍可走原 WLX 流程，本轮未对 materialize 后的副本再试 WASM）：`wasm_content::files` 解析目录/清单/`.wasm`；`WasmViewer::open`（data/cache 在 `<config>/plugins/wasm/<id>`）；`detect_string()`（`[viewer] detect` 覆盖或 guest）经 `DetectExpr::parse`（解析失败按 catch-all）`matches_path(file,false)`；`ViewerOptions { dark: theme::is_dark(), ..Default }`；`open_file` 后关闭宿主并把**拥有的文档**送回 UI 线程。仅 `Text` 与 `Table` 文档由新的 gpui 窗口显示（标题 `Lister - [<file>]`，1000×720，标题栏 + `WASM viewer · <plugin>`，等宽/行高 13/20 绘制文本行，表格按列绘制）；`Image`/`Paged` 尚未在 WASM 窗口绘制，自动落到下一个插件/内建预览。窗口打开失败通知 `Não foi possível abrir o visualizador.`（i18n 新增 1 键，合计 **1216 keys × 9 语言**）。debug 真机验证：debug `plugins.toml` 加 `[[wasm]] textpeek path=plugins/textpeek`，F3 选中 `target/verify/p4-app-files/hello.txt` 打开窗口（class `LumaFiles_WasmViewer_WinClass`，hwnd 1901158，标题 `Lister - [D:\BoBO\prime-files\target\verify\p4-app-files\hello.txt]`），内容 `WASM viewer · textpeek` + 行号 `1 one / 2 two / 3 three / 4 four / 5 five`，截图 `target/verify/p4g-debug-wasm-viewer.png`。**限制/未做**：WASM viewer 窗口不支持 N/P 换文件、F2 重载、F3 查找、Esc 关闭等 Lister 快捷键；每次 F3 新开窗口（未复用/记忆位置）；`use_in`（viewer/quick_view/thumbnail）尚未分派，WASM 只用于 F3；缩略图仍只走 WLX；内建预览面板不接 WASM viewer；Image/Paged 渲染；`.lfp` 设置页安装按钮；fs world。**release 重新构建并部署**：`cargo build -p nohrs --bin LumaFiles --release` 1m06s → 部署到 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4g`、`userdata/{config,plugins}.toml.bak-p4g`；sha256 与 target/release 一致 `9496916c83c5…`）；真实 `plugins.toml` 追加 `[[wasm]] textpeek path='D:\BoBO\prime-files\plugins\textpeek' enabled=true`；真实 app（pid 36360）选中 `hello.txt` 按 F3 → 打开 `LumaFiles_WasmViewer_WinClass` 窗口（hwnd 3474722，标题 `Lister - [D:\BoBO\prime-files\target\verify\p4-app-files\hello.txt]`，内容 `WASM viewer · textpeek` + `1 one … 5 five`），截图 `target/verify/p4g-release-wasm-viewer.png`。`tests`/clippy 详见提交。


> 2026-12-22 P4-h（WASM viewer 窗口基础快捷键与 N/P 浏览）：`OpenedWasm` 带上 F3 的 `entries`/`index`；`WasmViewerWindow` 增加 `FocusHandle`（`track_focus` + 打开时 `focus(window)`）、`loading` 状态、后台 `load(path)`（新线程 `open_document`，完成后替换 `plugin`/`document`，失败保留旧文档并结束 loading）。按键：`Esc` 关闭窗口；`N`/`Space`/`Right` 下一个文件；`P`/`Backspace`/`Left` 上一个文件（列表循环）；`F2` 重新载入当前文件；均 `stop_propagation`。头部显示 `WASM viewer · <plugin> · <i>/<n>`（loading 时附 ` …`）。**已知限制**：N/P 后 OS 窗口标题仍是最初 F3 的文件名（未更新 titlebar）；暂无 F3 查找、编码切换、`1` 内建切换、`4` 切换 viewer、记住窗口位置；仅对本地文件列表有效。debug 实测（`target/verify/p4-app-files`：big.txt、hello.txt）：F3 打开 hello（头部 `textpeek · 2/2`，1 one…5 five）→ 按 `N` 后头部 `1/2`，内容变为 big.txt 的 `line one` / `xxx…` / `line three`（`target/verify/p4h-debug-next-file.png`）→ 按 `P` 回到 `2/2` 与 hello 内容（`p4h-debug-prev-file.png`）→ 按 `Esc` 后该进程 `LumaFiles_WasmViewer_WinClass` 窗口数为 0。`F2` 与 N/P 共用后台 `load` 路径。**release 重建部署与真机**：`cargo build -p nohrs --bin LumaFiles --release` 51.94s → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4h`；sha256 `fd35ab4f69fe…` 与 target/release 一致；真实 `plugins.toml` 保留 `[[wasm]] textpeek`）；真实 app（pid 17332）F3 打开 `hello.txt`（hwnd 348195100）→ 发送 `N`、`P` 后窗口头部回到 `WASM viewer · textpeek · 2/2` 并显示 1 one…5 five（`target/verify/p4h-release-wasm-viewer.png`）→ `Esc` 后该进程 WASM viewer 窗口数为 0；主窗口 `DeepSeek` 保持运行。


> 2026-12-22 P4-i（**fs world 结构切片**：WIT + 宿主 `WasmFsPlugin` + `noh plugin test-fs` + SampleFS 示例）：WIT 新增 `interface fs-provider`（`use types.{entry,image,plugin-error}`；`flags fs-capabilities { get,put,rename,copy-within,delete,make-dir,remove-dir,set-attrs,set-times,execute,resume,preview,icons }`——因 `flags capabilities` 与函数 `capabilities` 重名，flags 改名 `fs-capabilities`，guest 侧为 `FsCapabilities`；`root-name`、`capabilities`、`resource listing { next(max) }`、`%list`、`verb {open,properties,chmod(string),command(string)}`、`exec-result {done,open-locally,navigate(string)}`、`execute`、`disconnect`、`preview`、`icon`）与 `world fs-plugin { import host; import types; export lifecycle; export fs-provider; }`；**未包含**需要 WASI streams/网络/写入的 `get-file`/`put-file`/`transfer-within`/`delete`/`make-dir`/`remove-dir`/`set-attrs`/`set-times`，也未链接 sockets/http。`PluginManifest.fs: FsManifest { root_name: Option<String> }` 解析 `[fs]`。宿主新增 `bindings_fs`（第三个 bindgen 世界，`host`/`types` 导入继续由 `impl_host_imports!` 宏展开，blob 错误做结构映射）与 `WasmFsPlugin::open/root_name/capabilities/list(path,max)/execute/disconnect/preview/icon/shutdown`；`list` 循环 `listing.next` 直到空、校验条目名（空、`.`、`..`、含 `/` 或 `\` 拒绝）、结束 `resource_drop`；`WasmFsEntry{name,attrs,size,modified,created,accessed,unix_mode,link_target}`、`WasmFsCapabilities`、`WasmFsVerb`、`WasmExecResult`、`WasmTimestamp`。示例 `plugins/samplefs`（`[fs] root_name="Sample FS"`；root `\`：`docs`(dir)、`readme.txt`(42B)、`logo.bin`(4B, readonly+executable)；`\docs`：`guide.txt`(128B)、`notes.md`(64B)；`listing.next` 按 `max` 分批；capabilities 仅 EXECUTE|PREVIEW|ICONS；`execute Open \readme.txt→Done、Open \docs→Navigate("\\docs\\")、Properties→Done、Chmod/Command→NotSupported`；`preview \readme.txt` 2×2 16B rgba；`icon` 1×1 4B；其它路径 NotFound）。CLI `noh plugin test-fs [--dir][--wasm][--path][--max]` 打印 root/caps/entries（`D/R/H/S/A/L/X`）/open/preview/icon；`docs/cli.md` §8.10。实测：`noh plugin test-fs --dir plugins/samplefs --path '\'` → `root Sample FS`、`caps execute, preview, icons`、3 entries（docs/readme.txt/logo.bin）、`open \readme.txt -> Done`、`preview 2x2 (16 rgba bytes)`、`icon 1x1 (4 rgba bytes)`；`--path '\docs'` 2 entries。测试：`crates/nohrs-plugin-host/tests/fs_plugin.rs` 用真实 `fixtures/samplefs.wasm`（93,321B）覆盖 root 覆盖/能力/`max=1` 分批/子目录/not-found/verbs/preview/icon/disconnect/shutdown；`cargo test -p nohrs-plugin-host` 14 unit + 12 content + 1 viewer + 1 fs + 1 doctest 全通过；`plugin_wasm` 8 passed（新增 test-fs 用例）；host `clippy --all-targets -D warnings` 与 cli lib clippy 干净。**未做**：fs 运行时接主界面（`\\Root\…` 侧栏/列表仍只走 WFX TC 桥；`[[wasm]]` fs 条目设置页只显示不加载）；写入/传输/删除/属性/时间；sockets/http 权限；fs 模板 `noh plugin new --kind fs`；fs 打包安装（install 仍拒 fs）；fs preview/icon 接缩略图；viewer 缩略图/use_in；`.lfp` 设置页安装；热重载；窄窗口插件列布局。


> 2026-12-22 P4-j（fs 模板 + `pack/install` 接受 fs）：新增 `crates/nohrs-cli/templates/fs/{plugin.toml.tmpl,lib.rs.tmpl,README.md.tmpl}`（Rust fs 模板：`kinds=["fs"]`、`[fs] root_name="{{id}} FS"`；`fs-plugin` world 的只读虚拟树同 SampleFS：`\`→docs/readme.txt/logo.bin，`\docs`→guide.txt/notes.md，`listing.next` 分批，execute open/properties，preview/icon）。`noh plugin new --kind fs` 现在可用（content/viewer/fs 三模板齐；输出 `template rust fs` 与 `next noh plugin test-fs --path '\'`）；`noh plugin install` 不再拒绝 fs（content/viewer/fs 均可安装、登记 `[[wasm]]`）；`noh plugin dev` 仍只登记 content/viewer（fs 仍报 `refused … not a content or viewer plugin: the app loads only those worlds so far; try an fs plugin with noh plugin test-fs`）。设置页 WASM 卡片对 fs 条目同 viewer：`wasm_content::fields` 返回空（不显示列 chips、不尝试内容宿主）。实测：`noh plugin new demo_fs --kind fs --dir target/verify/p4-new-fs` → 7 文件；`noh plugin build target/verify/p4-new-fs/demo_fs` → `dist/demo_fs.wasm` 93,312B；`noh plugin test-fs --dir target/verify/p4-new-fs/demo_fs`（默认 `path=\`）→ `root demo_fs FS`、`caps execute, preview, icons`、3 entries（docs/readme.txt/logo.bin）、`open \readme.txt -> Done`、`preview 2x2 (16 rgba bytes)`、`icon 1x1 (4 rgba bytes)`；`noh plugin pack … --out target/verify/p4-new-fs-pack` → `demo_fs-0.1.0.lfp` 33,824B；`noh plugin install … --install-dir target/verify/p4-new-fs-install --plugins-file target/verify/p4-new-fs-plugins.toml` → 登记；对安装副本 `test-fs --path '\docs'` 列出 guide.txt/notes.md（`open \docs\guide.txt -> NotSupported` 符合示例仅处理 readme open）。证据 `target/verify/p4-new-fs-{cli,testfs}.out`。测试：CLI lib `plugin` 32 passed（fs 模板测试替换旧拒绝用例）、`plugin_wasm` 8 passed（含 fs new 成功）；CLI lib clippy `-D warnings` 干净；fmt 已跑。**未做**：fs 接主界面（仍 WFX-only）、fs 传输/写入/删除、fs 模板里的 `samples/hello.txt` 仅为共享占位（fs 示例不读它）、settings 中 fs 条目仅显示路径/0 字段、viewer 缩略图/use_in、`.lfp` 设置页安装、热重载。


> 2026-12-22 P4-l（设置页安装 `.lfp` 插件包 + P4 总览文档）：设置 → 插件 → 原生 WASM 插件卡片底部新增 `Instalar pacote (.lfp)…` 行（提示 `Instale um pacote .lfp empacotado por noh plugin pack.`；`Action::InstallWasmPackage`，文件选择器）。后台 `install_package(package, <config>/plugins/wasm)`：读取 zip 的 `plugin.toml`（`PluginManifest::from_toml_str`；kinds 限 content/viewer/fs；id 经 `PluginsFile::valid_id` 复查）；拒绝绝对路径/`:`/`\`/空段/`.`/`..`（文件与目录条目都检查）、要求 `plugin.toml`+`component.wasm`、拒绝重复/冲突清单；解到 `.<id>.installing-<pid>`，组件放 `dist/<id>.wasm`，再原子替换 `<id>/`（旧目录备份 `.<id>.old-<pid>`，失败恢复，成功删备份）；失败清 staging、磁盘与配置不变。成功后更新/追加 `[[wasm]]`（id、final dir 绝对路径、enabled=true）、清旧字段缓存、`wasm_content::invalidate()`、`save_plugins(wanted, Some(before), cx)`、`wasm_read(id,false)`，状态栏 `Pacote instalado: {id}`；失败 `Não foi possível instalar o pacote: {error}`。新增 `State.wasm_generation: HashMap<String,u64>`（安装成功/移除时递增，`wasm_read` 捕获代次并丢弃过时结果）。i18n 新增 4 键（`Instalar pacote (.lfp)…`、`Instale um pacote .lfp empacotado por noh plugin pack.`、`Pacote instalado: {id}`、`Não foi possível instalar o pacote: {error}`，合计 **1220 keys × 9 语言**）。测试（`settings::plugins`）：**13 passed**（新增 5：同 id 替换旧安装且新装；content/viewer/fs 及组合 kind；14 种不安全条目逐一拒绝且保留旧安装；损坏包（缺 component/plugin.toml、坏 TOML、非法 kind、非 zip、不存在）拒绝并保留旧安装、无 staging 残留；登记逻辑新增/复用 id/不动其他条目）；`the_section_builds_its_cards` 增加安装行顺序/提示断言；`cargo test -p nohrs-core --lib -- i18n` 9 passed；pages lib clippy `-D warnings` 干净。残余边界：`install_package` 成功替换目录后若紧接着 `save_plugins` 写 `plugins.toml` 失败，配置回滚并报保存错误，但已替换的目录不会自动回滚。新增总览文档 **`docs/wasm-plugins.md`**（三 world 状态矩阵、快速上手、注册/配置、代码地图、验证命令与基线、已知缺口、剩余验收顺序；P4-a…P4-l）。发布：真实 release app 未为 P4-l 重新构建（设置页安装仅单测/编译验证；真实 app 仍为 pid 17332 的 P4-h release）。


> 2026-12-22 P4-m（WASM viewer 标题栏随 N/P/F2 更新）：`WasmViewerWindow::load(path)` 在后台重开前同步 `window.set_window_title(&format!("Lister - [{path}]"))`，因此 N/P/空格/退格/左右/F2 之后 OS 标题栏显示当前文件（此前停留在首次 F3 的文件名）；加载失败时标题已指向目标文件而内容仍是旧文档（边缘情况，未加回滚）。移除 P4-h 的“OS 标题栏不更新”限制。`cargo check -p nohrs-pages --lib` 通过；真机截图待下一次 debug/release 重建验证。


> 2026-12-22 P4-n（**WASM fs 接主界面（只读切片）**）：`explorer/wfx.rs` 扩展（仅此文件，+1083/−92）。`FsRoot` 增 `backend: FsBackend::{Tc, Wasm(Box<WasmRoot>)}`（`WasmRoot { dir, wasm, manifest }`）；`roots()` 先保持 `[[fs]]` 顺序（`collect_tc_roots`），再追加启用的 `[[wasm]]` 且 manifest `has_kind("fs")` 的条目（`collect_wasm_roots`；缺失 manifest/组件或打开失败仅 `tracing::warn!` 跳过该条，不影响 WFX）；root 名 = `WasmFsPlugin::root_name()` → manifest `name` → id，经 `unique_name` 去重；`path = \\\<name>`。WASM 会话缓存 `wasm_sessions(): Mutex<HashMap<root.path, Arc<Mutex<WasmFsPlugin>>>>`（根发现时打开的宿主直接入缓存，首次列目录复用；`invalidate_roots()` 清根缓存/TC 会话并 drain WASM 会话、shutdown；guest trap 后从缓存移除，下次重开；poison 用现有 `lock` 恢复）。`read_location`：WASM 根 `list(&internal, 64)` → `FileEntryDto`（dir 大小 0、file `size.unwrap_or(0)`、`modified = seconds.max(0)`，缺省 0）；`\\` 行来自 `root_entries()`（WASM 显示 guest icon）。`open_file`：WASM 根 `execute(internal, Open)` → `Done`→`Done`；`Navigate(target)` 经 `navigate_target` 把内部路径 `\docs\` 映射为 `\\\Sample FS\docs`；`OpenLocally`→Err（无 get-file）；`Properties` 未接。`preview_bitmap`/`custom_icon`：`preview(internal, edge, edge)` / `icon(internal, edge)` → `WasmImage` RGBA **预乘 alpha 并 R/B 交换为 GPUI `RenderImage` 要求的 BGRA**（`rgba_image`；不交换会把 SampleFS 蓝色图标画成橙色；TC `bitmap_image` 未动）；列表/网格/侧栏图标与缩略图接入。`is_directory`：WASM 根为 true，其余列父目录查 `name` + `attrs.directory`。**只读**：`create_folder/rename/delete_paths/transfer/upload_to/download_from/copy_or_move_within/upload_back/materialize` 对 WASM 根返回 `WASM_READ_ONLY = "WASM filesystem plugins are read-only in this build"`；`plugin_for()` 拒绝 WASM 根（TC id 冲突不会误路由）；`content_value`→None；`kill_transfer_bridges` 跳过 WASM 根；`F3`/列表预览对 WASM 文件走 `materialize` 而报只读错误（网格缩略图仍可用）。测试隔离：`#[cfg(test)]` 的 `plugins_file_path()` 覆盖 + 临时 profile（`target/verify/p4-wfx-*`，`include_bytes!` 安装 samplefs fixture，data/cache 在临时目录），不碰真实配置。测试/检查：`cargo test -p nohrs-pages --lib -- explorer::wfx` **13 passed**（5 旧 + 8 新：混合 roots/列表/错误/is_directory、缓存/代次/invalidate+shutdown、open Done/Navigate/错误、导航映射含 OpenLocally、预览/图标像素与维度（含半透明预乘）、全部写入/传输拒绝且树不变）；`cargo clippy -p nohrs-pages --lib -- -D warnings` 干净；debug app 真机（pid 3208，已停止；真实 release pid 17332 未触碰）：`\\` 列表/侧栏出现 `Sample FS`（蓝图标）与 `Uninstaller64`/`测试文件系统` 并存（`p4n-13-roots-fixed-icon.png`）；`\\Sample FS` 列出 `docs`、`logo.bin 4B`、`readme.txt 42B`、modified 2026/01/01 08:00、guest icon（`p4n-14-wasm-root-list.png`）；双击 `docs` 导航到 `插件 > Sample FS > docs`，列出 `guide.txt 128B`、`notes.md 64B`（`p4n-16-wasm-docs.png`）；网格视图 `readme.txt` 显示 2×2 红绿蓝白预览图（`p4n-15-wasm-grid.png`）；新建文件夹被拒且不创建（`p4n-17`/`p4n-18`）；WFX `测试文件系统` 列表/自定义图标仍正常（`p4n-06`/`p4n-12`）。**限制/未做**：写入/传输/下载/删除/重命名/新建目录/上传回写全部只读；F3 与列表预览对 WASM 文件不可用（只读错误；错误提示在 footer 很快被 reload 清掉——既有 `file_ops`/`navigation` 行为）；`execute(Properties)` 未接；无 WASM fs 的内容列；debug profile 保留 `samplefs` enabled（备份 `target/verify/p4-fsapp-plugins.toml.bak`）。**release 重建部署与真机**：`cargo build -p nohrs --bin LumaFiles --release` 1m13s → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4n`、`userdata/plugins.toml.bak-p4n`；sha256 `4ded0c51716e…` 与 target/release 一致）；真实 `plugins.toml` 追加 `[[wasm]] id="samplefs" path='D:\BoBO\prime-files\plugins\samplefs' enabled=true`（保留 linecount/textpeek/uninstaller64）；真实 app（pid 38692）侧栏“插件”显示 `Uninstaller64`、`Sample FS`（`p4n-release-before.png`）；点击 `Sample FS` 进入 `插件 > Sample FS`，列出 `docs` 文件夹、`logo.bin 4B`、`readme.txt 42B`（蓝色 guest icon、modified 2026/01/01 08:00；`p4n-release-wasm-root.png`）；选中 `docs` 回车进入 `插件 > Sample FS > docs`（面包屑/标签页 docs），列出 `guide.txt 128B`、`notes.md 64B`（`p4n-release-wasm-docs.png`）；真实 app 保持运行（主窗口 `DeepSeek`）。


> 2026-12-22 P4-o（WASM viewer 绘制 **image 文档** + `plugins/pixpeek` 示例）：`explorer/wasm_viewer.rs` 现在接受 `WasmDocument::Image`（不再只 Text/Table；Paged 仍回落）；窗口用 `wfx::rgba_image`（改为 `pub(crate)`；RGBA 预乘 alpha + R/B→BGRA，供 GPUI `RenderImage`）与 `img(ImageSource::Render(Arc::new(render))).max_w_full().max_h_full().object_fit(ObjectFit::Contain)` 在可滚动区域居中按自然尺寸绘制；尺寸/字节数不合法时显示 “The viewer returned an invalid image document.”。示例 `plugins/pixpeek`（`viewer-plugin` world；`[viewer] detect='EXT="PIX"'`、`use_in=["viewer","quick_view"]`；`.pix` 演示格式：`width: u16 LE, height: u16 LE, width*height RGBA`；`open` 读全文件 ≤4MiB、限制 ≤16M 像素，返回 `image` 文档；`thumbnail` None、session 其它方法桩）；`samples/pattern.pix` 为 96×96 渐变+棋盘图（36,868B）。`noh plugin test-view --dir plugins/pixpeek --file …/pattern.pix` 输出 `document  image 96x96 (36864 rgba bytes)`（此前 8×8 样例输出 `document image 8x8 (256 rgba bytes)`）。debug 真机（pid 6228，已停止；debug `plugins.toml` 加 `pixpeek`）：在 `p4-pix-files` 选中 `pattern.pix` 按 F3 → `LumaFiles_WasmViewer_WinClass` 窗口标题 `Lister - [D:\BoBO\prime-files\target\verify\p4-pix-files\pattern.pix]`、头部 `WASM viewer · pixpeek · 2/2`，居中显示 96×96 渐变/棋盘图；在窗口内按 F2 重载后仍正常（`target/verify/p4o-debug-wasm-image.png`）；`p4o-debug-before.png` 可见列表 `pattern.pix 260B→修改为 36,868B` 前状态（调试目录用）；`noh plugin test-view` 正常。测试/检查：`cargo check -p nohrs-pages --lib` 通过；未新增 i18n 键（仅错误文本英文静态串，待需时 i18n 化）；**release 重建部署与真机**：`cargo build -p nohrs --bin LumaFiles --release` 47.52s → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4o`、`userdata/plugins.toml.bak-p4o`；sha256 `061d57564299…` 与 target/release 一致）；真实 `plugins.toml` 追加 `[[wasm]] id="pixpeek" path='D:\BoBO\prime-files\plugins\pixpeek' enabled=true`（保留 linecount/textpeek/samplefs/uninstaller64）；真实 app（pid 35140）选中 `target/verify/p4-pix-files/pattern.pix` 按 F3 → 窗口 `LumaFiles_WasmViewer_WinClass`（hwnd 3671394）标题 `Lister - [D:\BoBO\prime-files\target\verify\p4-pix-files\pattern.pix]`、头部 `WASM viewer · pixpeek · 2/2`，居中显示 96×96 渐变/棋盘图（`target/verify/p4o-release-wasm-image.png`）；`Esc` 关闭窗口后真实 app 主窗口保持运行。


> 2026-12-22 P4-p（WASM viewer `thumbnail` 接入慢缩略图 + PixPeek 缩略图）：`explorer/wasm_viewer.rs` 新增 `thumbnail(file, edge) -> Option<RenderImage>`：按 `[[wasm]]` 顺序取启用的 viewer（`resolve_path`/`files`/`has_kind("viewer")`），`WasmViewer::open` → `detect_string`（manifest 覆盖/guest）→ `DetectExpr` → `matches_path(file,false)` → `viewer.thumbnail(file, edge, edge)` → `wfx::rgba_image`（RGBA 预乘→BGRA）；失败/None 继续下一个，全部无则 None；blocking，只在缩略图 worker 调用。`explorer/viewer_thumb.rs`：去掉“没有 WLX 插件就提前返回”的限制；在 WLX `[[viewer]]` 之后、文件类型图标之前调用 `super::wasm_viewer::thumbnail(path, edge)`（顺序：自定义图 → Shell → WLX → WASM viewer → 类型图标；WLX 先于 WASM）。`plugins/pixpeek` 的 `thumbnail` 改为解码并返回 `.pix` 图像（示例中忽略请求尺寸，返回原图）。实测：debug profile 含 WLX fixture `zzthumb`（对所有文件给图），故 debug 网格两个文件都显示 zzthumb 的测试图，WASM 缩略图被 WLX 遮蔽（符合顺序；`p4p-debug-grid-thumb.png` 仅说明这一点）；**release 真实 profile（无 WLX viewer）**：构建 47.81s → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4p`；sha256 `c2840c66fdd8…` 与 target/release 一致；真实 `plugins.toml` 已有 pixpeek/samplefs/linecount/textpeek/uninstaller64）；真实 app（pid 25532）切到网格视图，`pattern.pix` 显示 PixPeek 返回的 96×96 渐变/棋盘缩略图，`hello.txt` 仍为通用文档图标（`textpeek.thumbnail` 返回 None）——`target/verify/p4p-release-grid-thumb.png`。检查：`cargo check -p nohrs-pages --lib` 通过；`fmt`；未新增 i18n。**未做**：`use_in`（quick_view/thumbnail 的声明仍未分派，WASM 缩略图目前只要 enabled viewer + detect 匹配就询问，不检查 `use_in`）；list 视图缩略图配置；paged 绘制/`render_page`；WASM viewer 自身的列表预览面板（走 materialize，与 fs 类似未接）。


> 2026-12-22 P4-q（`noh plugin dev` 无需重启：content 重建热加载）：`explorer/wasm_content.rs` 的 `Slot` 增加 `fingerprint: Fingerprint { wasm 路径, len, modified }`；`open` 改为先 `files(path)` 解析组件、比较缓存 slot 的指纹：相同则复用，不同（`noh plugin dev`/`cargo build` 重写 `dist/<id>.wasm` 后的 mtime/长度变化，或同 id 路径变化）则用新组件打开，替换缓存并对旧 `ContentPlugin` 调 `shutdown()`（避免泄漏旧 guest）；`fields` 不再直接返回缓存的字段，而是经 `open` 检查指纹后再取（设置页重新进入即可看到新字段）；`value` 每次经 `open` 同样检查。测试辅助 `open_with_base(id, path, base)` 让单测用临时目录作 data/cache，不触碰真实 profile；新增 `a_rebuilt_component_reopens_and_shuts_the_old_host_down`（复制 `linecount.wasm` 到临时插件，同文件复用 `Arc::ptr_eq`；`set_modified(+5s)` 模拟重建后得到新宿主、旧宿主 `is_shut_down()`、新宿主未关；`invalidate` 清理）——`cargo test -p nohrs-pages --lib -- explorer::wasm_content` **3 passed**。行为：`noh plugin dev` 后 content 列/F3 无需重启即可拾取（F3 本就每次新开宿主；列/设置经指纹重开）；新登记 `[[wasm]]` 在下次列刷新/F3/进入设置时生效；WASM fs 根列表仍缓存，需设置保存或重启；`noh plugin dev` 输出 note 改为 `content columns and F3 viewers pick up rebuilds; a new plugin shows up on the next column refresh, F3 or settings visit; WASM fs roots still need an app restart`，`docs/cli.md` §8.6 同步。未做：文件监听（fs watcher）自动刷新已显示列/正在打开的设置页——需用户触发刷新/重新进入；watchdog、权限；真实 app 重建部署验证见下（若已部署）。


> 2026-12-22 P4-r（viewer `use_in` 分派：F3 / thumbnail）：`PluginManifest::viewer` 新增 `ViewerManifest::allows(place)`——`use_in` 为空表示宿主默认（仅 `"viewer"`，即 F3）；非空时大小写不敏感匹配 `"viewer"` / `"quick_view"` / `"thumbnail"`。`explorer/wasm_viewer.rs`：`open_document`（F3）仅考虑 `allows("viewer")` 的 viewer；`thumbnail` 仅考虑 `allows("thumbnail")` 的 viewer（WLX `[[viewer]]` 不在此列，仍走原 TC 路径）。`quick_view` 声明已解析但应用尚无 quick-view 面板，暂不分派。示例更新：`plugins/pixpeek/plugin.toml` `use_in = ["viewer", "quick_view", "thumbnail"]`（F3 与缩略图均可用；其他已启用 viewer 若不声明 thumbnail 则不会被询问缩略图）；`textpeek` 仍 `["viewer","quick_view"]`（只用于 F3，thumbnail 本就返回 None）。测试：`crates/nohrs-plugin-host/src/manifest.rs` 新增 `viewer_use_in_defaults_to_viewer_only_and_honours_the_list`（空 → 仅 viewer；列表含大小写混合 quick_view/thumbnail → 不用于 F3、可用于 quick_view/thumbnail）。**未做**：quick_view 面板、thumbnail 的 `use_in` 对 WLX `[[viewer]]` 生效（WFX/TC 旧模型不含 use_in）；docs/wasm-plugins.md 同步。真实 release app 未为 P4-r 单独重建（缩略图/F3 分发逻辑改动小；上次 release 仍为 P4-p）。


> 2026-12-22 P4-s（**fs 传输与变更：WASI streams 落地**）：WIT `fs-provider` 增 `use host.{progress}; use wasi:io/streams@0.2.0.{input-stream, output-stream};` 与 `get-file` / `put-file` / `transfer-within` / `delete` / `make-dir` / `remove-dir` / `set-attrs` / `set-times`（`%from`/`%move` 转义；`put-file size` 为结果文件总大小 `offset + 源字节`；`overwrite` 管 offset 0 的替换，`offset>0` 续写已有文件）；world `fs-plugin` 增 `import wasi:io/streams@0.2.0`。新增 `crates/nohrs-plugin-host/wit/deps/io.wit`：wasmtime-wasi 52.0.0 的 `wasi:io@0.2.12` WIT、仅把包版本改为 `0.2.0`（所有项 upstream `@since(0.2.0)`），来源写在文件头与 `bindings_fs.rs`；四个示例的 `wit/` 与模板生成物同步（`wit/deps/io.wit`）。`bindings_fs`：`with: { "wasi": wasmtime_wasi::p2::bindings::sync }`；`WasmFsPlugin::open` 用 `add_to_linker_sync` + 仅 `lumafiles:plugin/host`、`types` 的 per-interface linker（不再调用 `FsPlugin::add_to_linker`，避免 WASI 重复注册；见源码注释）。宿主 API（`src/fs.rs`）：`get_file(remote, offset) -> Vec<u8>`（`MemoryOutputPipe` 经 `DynOutputStream` 入 ResourceTable + 每传输新建 `Progress`；offset 续传；`offset+返回长度 ≤ MAX_TRANSFER_BYTES=64 MiB`）；`put_file(remote, data, overwrite, offset)`（`MemoryInputPipe`/`DynInputStream`；传 `size=Some(offset+len)`）；`transfer_within(from,to,move_file,overwrite)`、`delete`、`make_dir`、`remove_dir`、`set_attrs(WasmFsAttrs)`、`set_times(Option<WasmTimestamp>×3)`；`WasmFsCapabilities` 13 位全部填充。`Progress::report` 仍恒 `true`（无取消）。**示例 `plugins/samplefs`**：改为实例内 `Mutex` 内存状态（默认树不变：`\docs` 目录、`\readme.txt` 42B、`\logo.bin` 4B RX、`\docs\guide.txt` 128B、`\docs\notes.md` 64B；`get-file` 返回真实字节并可 offset 续传；`put-file` 支持 overwrite/offset/新文件、上报 progress；transfer/delete/mkdir/rmdir/attrs/times 全实现，改动在实例生命周期内出现在 listing）；声明全部 13 项能力；fixture 重建 **146,159B**。**CLI** `noh plugin test-fs` 新增 `--put <PATH> --input <FILE> [--overwrite]`（一覧前）、`--get <PATH> [--out <FILE>]`（一覧后）、`--offset <N>`；输出 `put … <- N bytes from …`、`get … -> N bytes`、`out … (N bytes)`；坏组合在加载前拒绝；`docs/cli.md` §8.10、SDK §3.4 已更新。**模板** `templates/fs/lib.rs.tmpl` 更新为完整 SampleFS，scaffold 为三种模板都生成 `wit/deps/io.wit`；实测 `noh plugin new demo --kind fs` 生成后 `cargo build --target wasm32-wasip2 --release` 成功，`noh plugin test-fs --put '\demo-upload.txt' --input … --get '\demo-upload.txt' --path '\'` 列出 4 项、上传 11B、下载 11B。**测试**：`cargo test -p nohrs-plugin-host` → 15 unit（含 P4-r `allows` 测试）+ 12 content + 4 fs（`fs_plugin.rs`：原切片扩展全部 caps；`get-file` 字节/续传/缺文件/目录/坏路径；`put-file` 新建/列表/`exists`/覆盖/offset 续写/越界/大小上限；transfer copy/move、目录生命周期含非空拒绝、attrs、部分 timestamps、shutdown 后调用） + 1 viewer + 1 doctest 全通过（本机复跑时 2 个 manifest 单测因使用临时目录 `target/verify/p4-fsio-tmp` 作 TEMP 出现环境性失败，换回 `target/tmp` 复验通过：`--lib` 15 passed、`--test fs_plugin` 4 passed）；`cargo test -p nohrs-cli --test plugin_wasm` **9 passed**（含 `test_fs_gets_and_puts_files_through_wasi_streams`）；CLI lib `plugin` 32 passed；`cargo test -p nohrs-pages --lib -- wasm_root` 5 passed；host `clippy --all-targets -D warnings`、CLI lib/tests clippy 干净；`plugins/linecount` `cargo check --target wasm32-wasip2` 通过（新依赖不影响其他 world）。**未接主界面**：`explorer/wfx.rs` 仍对 WASM 根硬编码 `WASM_READ_ONLY`，传输/写入/删除/重命名/新建/上传回写/F3/列表预览尚未调用上述宿主 API；sockets/http 与网络权限未链接；传调整体内存缓冲 ≤64MiB、无流式分块/取消；`execute(Properties)` 未接。手工 CLI 实测：`noh plugin test-fs --dir plugins/samplefs --put '\upload.txt' --input plugins/samplefs/samples/readme.txt --get '\upload.txt' --out target/verify/p4s-downloaded.txt --path '\'` → caps 列出 13 项；`put \upload.txt <- 11 bytes`；entries 4（含 `upload.txt 11 B`）；`get \upload.txt -> 11 bytes`、`out … (11 bytes)`，下载文件与输入逐字节一致（输出 `target/verify/p4s-testfs-transfer.out`）。**release 重建部署与真机（P4-r/P4-s）**：`cargo build -p nohrs --bin LumaFiles --release` 1m06s → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4s`；sha256 `99505da0868f…` 与 target/release 一致；真实 `plugins.toml` 保持不变：pixpeek/samplefs/linecount/textpeek/uninstaller64）；真实 app（pid 22568）启动正常，点击侧栏 `Sample FS` 以网格视图列出 `docs`、`logo.bin`、`readme.txt`（guest 2×2 预览正常）——新的 146,159B SampleFS 组件（含 WASI streams/全 13 项能力）与 P4-s 宿主兼容（`target/verify/p4s-release-samplefs.png`）；主界面仍为只读浏览（传输/写入只在 CLI/host API 验证）。


> 2026-12-22 P4-t（**WASM fs 主界面读写/传输接入**）：`crates/nohrs-pages/src/explorer/wfx.rs` 去掉 `WASM_READ_ONLY`/`ensure_tc_root`，改为调用 P4-s 宿主 API：`materialize` = `get_file(path,0)` → 与 WFX 相同缓存布局（`open_cache_dir()/root.id/cache_key/download_name`；失败清理旧副本），列表预览面板与 F3 因而可用（`OpenedPlugin::Local(materialize)`）；`upload_back` = 读本地文件 → `put_file(path, bytes, overwrite=true, 0)`（预检 ≤64 MiB）；`create_folder` = `make_dir(child)`；`rename`：文件 `transfer_within(old,new,true,false)`，目录 = 递归 `make_dir` + 逐文件 `transfer_within(move)` + `remove_dir`；`delete_paths`：文件 `delete`、目录自底向上 `delete`+`remove_dir`，**先整体解析校验再执行**；`transfer`/`copy_or_move_within`/`upload_to`/`download_from`：同根文件 `transfer_within`（保留旧编号/覆盖/剪切源不变语义），同根目录递归复制/移动；本地↔WASM、WASM↔WASM 跨根经临时下载+上传；move 成功后删源（WASM→本地 cut 删 WASM 源；本地→WASM cut 删本地源）；拒绝把 WASM 目录复制/移动到自身子孙。`plugin_for` 仍拒绝 WASM 根（不给 TC bridge）；`content_value` 仍 None（WASM fs 无内容列）；`kill_transfer_bridges` 跳过；`invalidate_roots()`（设置保存/启停/重启）开新实例（SampleFS 内存态复位属插件设计）。`#[cfg(test)] TEST_PLUGINS_FILE` 同时重定向 `open_cache_dir()` 到 scratch profile，测试不碰真实缓存。**测试**：`cargo test -p nohrs-pages --lib -- explorer::wfx` **19 passed**（5 原 TC + 14 WASM：materialize/OpenLocally/upload_back、新建/重命名文件+目录、删除文件/目录/树/混合/预校验、同根复制/移动/覆盖/取消/自身子孙、本地↔WASM 复制/剪切文件+目录、WASM↔WASM、本地路径隔离）；`clippy -p nohrs-pages --lib -D warnings` 干净。**debug 真机**（`cargo build -p nohrs --bin LumaFiles`，`target\debug\LumaFiles.exe`；profile 含 samplefs/pixpeek/linecount；测试后已停止）：新建文件夹/重命名（`p4t-06`/`p4t-08`）、预览面板 readme 文本（`p4t-05-readme-preview.png`）、粘贴本地 `hello.txt` 到 WASM（`p4t-11`）、剪切 1.0MB `big.txt` 到 WASM 且本地源消失（`p4t-13-cut-pasted-big-file.png`）、WASM→本地复制/剪切（`p4t-14/15/17`）、删除文件与含内容文件夹（`p4t-18…23`）、复制 `docs` 目录为 `docs (2)` 且内容完整（`p4t-20/21`）、WFX 根回归（`p4t-24-wfx-root.png`）、F3 readme 下载成功但环境内 WLX viewer 失败回落内建预览（`p4t-25-f3-readme.png`；未观察到 WLX/WASM 窗口）。**限制**：SampleFS 每宿主实例内存态，invalidate/重启复位；取消只在文件/项之间，单次 `get_file`/`put_file` 中途无法取消（宿主 `Progress::report` 恒 true）；`upload_back` 仅单测（samplefs Open→Done 不产生 OpenLocally；预览面板对插件文件不可保存）；隐藏源标签剪切后不自动刷新（既有行为）；`set_attrs`/`set_times` 未接 UI；无新 i18n 键。release 部署与真机见 P4-u 段。

> 2026-12-22 P4-u（**viewer `paged` 文档窗口绘制 + `plugins/pagepeek` 示例**）：`explorer/wasm_viewer.rs` 引入本地 `ShownDocument { Text, Table, Image, Paged(PagedDocument) }`（`OpenedWasm.document` 类型就地替换，`lister.rs` 调用无需改）；`open_document` 遇 `WasmDocument::Paged { page_count, page_width, page_height }` 时在会话仍打开时对每页 `render_page(i, page_width, page_height)`（`render_pages`；≤32 页、声明页尺寸非零且 ≤16M 像素、单页非零 ≤16M 像素且 `rgba.len()==w*h*4`、总页字节 ≤128 MiB；超出 32 页 warn 丢弃并在头部显示实际渲染页数；`page_count==0`/渲染错误/像素非法 → warn 跳过该插件继续回落下一插件/内建）；完成后 `shutdown`。`syntax`/`total_rows` 从 `ShownDocument` 移除（窗口未用）；RGBA→预乘 BGRA 的 `premultiply_bgra` 本地 helper（Image/Paged/thumbnail 共用；`wasm_viewer` 不再调用 `wfx::rgba_image`，与 P4-t 并发解耦）。窗口：标题栏仍 `Lister - [<path>]` 并随 N/P/F2 更新；非分页头部不变 `WASM viewer · <id> · <i>/<n>`；分页 `WASM viewer · <id> · <i>/<n> · page <p>/<pages>`（1 基，`<pages>`=实际渲染页数；loading 追加 ` …`）；键：`PageDown`/`Down` 下一页、`PageUp`/`Up` 上一页（首页/末页夹住不循环；仅 Paged 消费；loading 中忽略；带 Ctrl 不消费）；N/P/F2 每次加载重置 `page=0` 并换新页面；Esc 关闭；失败保持旧文档（既有行为）；页面用 `img(ImageSource::Render(Arc::new(render))).max_w_full().max_h_full().object_fit(ObjectFit::Contain)` 居中按自然尺寸（不放大；320×200 在 1000×720 窗口居中）；缺页/坏像素提示。**示例 `plugins/pagepeek`**：`viewer-plugin` world，`detect='EXT="PAGES"'`、`use_in=["viewer","quick_view"]`、无 thumbnail；`open` 读 name 与 ≤1024B，空文件 `plugin-error::other`，否则返回 `paged-doc { page_count: 3, page_width: 320, page_height: 200 }`；`render_page(index,w,h)`：index≥3 → `not-supported`；按请求尺寸（`w==0||h==0||w*h>4M` 回退 320×200）生成不透明 RGBA 三套配色（1 深蓝+青斜纹、2 森林绿+黄棋盘、3 紫红+粉反斜纹；左上 `index+1` 个强调方块作页码，底部 3 个 pip）；`rows_at` 空、`search` None、`set_options` no-op、`thumbnail` None；`samples/demo.pages` 829B；fixture `tests/fixtures/pagepeek.wasm` **104,020B**（sha256 `ce68222a…e1680a`）；`README.md`。**测试**：`cargo test -p nohrs-pages --lib -- explorer::wasm_viewer::tests` **7 passed**（预乘 BGRA 通道数学、RGBA 尺寸校验、非分页头部（含 loading）、分页头部/loading/夹页、翻页夹取）；`cargo test -p nohrs-plugin-host --test viewer_paged` **1 passed**（空文件拒绝；open→Paged 3/320×200；content 同；render 0..2 320×200、全 alpha 0xff、两两像素不同；自定义 160×100；index 3 拒绝；rows_at/search/set_options/close_session/shutdown）；`--test viewer_plugin` 1 passed 回归；CLI `noh plugin test-view --dir plugins/pagepeek --file plugins/pagepeek/samples/demo.pages` → `document  paged 3 pages, 320x200`；pagepeek wasm `cargo clippy --release --target wasm32-wasip2 -- -D warnings` 干净；`clippy -p nohrs-pages --lib -D warnings` 干净。`docs/wasm-plugins.md` 同步；`tests/README.md` 可补 pagepeek fixture。**限制**：eager 渲染（F3 worker 先渲染全部页，窗口持有 RGBA；超 32 页不渲染）；每帧当前页 RGBA 重新转换；不放大、无缩放/滚动；paged `search` 未接；UI 仅 debug 真机验证（见 P4-t 之后 release 段）；release 重建部署与真机见下。


> 2026-12-22 P4-t/P4-u release 部署与真机：`cargo build -p nohrs --bin LumaFiles --release` **54.77s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p4t`；sha256 `c1e61d0eb794…` 与 target/release 一致）；真实 `plugins.toml` 追加 `[[wasm]] id="pagepeek" path='D:\BoBO\prime-files\plugins\pagepeek' enabled=true`（保留 linecount/textpeek/pixpeek/samplefs/uninstaller64；`plugins.toml.bak-p4t` 备份含该追加）。真实 app（pid **30496**）：
> - **paged 真机**（release，hwnd 3213974，`target/verify/p4-paged-files/{demo.pages,hello.txt}`）：选 `demo.pages` 按 F3 → 窗口标题 `Lister - [D:\BoBO\prime-files\target\verify\p4-paged-files\demo.pages]`，头部 `WASM viewer · pagepeek · 1/2 · page 1/3`，居中显示 320×200 深蓝+青斜纹第 1 页（1 个强调方块、第 1 个 pip 青色）——`p4u-release-page1.png`；`PageDown` → 头部 `page 2/3`，森林绿+黄棋盘第 2 页（2 方块、第 2 pip 黄）——`p4u-release-page2.png`；再 `PageDown` → `page 3/3`，紫红+粉反斜纹第 3 页（3 方块、第 3 pip 粉）——`p4u-release-page3.png`；再 `PageDown` 仍 `page 3/3`（截图 sha 与 page3 相同，首尾夹住）——`p4u-release-page3-clamped.png`；`F2` 重载回 `page 1/3`（截图 sha 与 page1 相同）——`p4u-release-after-f2.png`；`N` → `hello.txt`（标题跟随），textpeek 显示 `1 one … 5 five`，头部 `WASM viewer · textpeek · 2/2`（无 page 后缀，翻页键不干扰文本）——`p4u-release-next-text.png`；`Esc` 关闭 viewer，主窗口保持运行。
> - **WASM fs 写主界面真机**（release）：点侧栏 `Sample FS` → 列表 `docs`、`logo.bin 4 B`、`readme.txt 42 B`（`p4t-release-samplefs.png`）；点 `+ 新建文件夹` → 对话框默认名 `新建文件夹` → 点 `确定` → 列表新增 `新建文件夹` 文件夹且被选中（`p4t-release-newfolder.png` → `p4t-release-created-folder.png`；经 WASM `make_dir`）；选中 `readme.txt`（`p4t-release-readme-preview.png`；真实 profile 右侧打开了“标签页”侧栏，预览面板未显示在截图里——预览文本在 debug 已由 `p4t-05-readme-preview.png` 验证）。真实 app 当前保持运行（SampleFS 实例内存中多了 `新建文件夹`）。
> - **未能真机观察**：F3 readme 在 debug 因环境 WLX 失败回落到内建预览（未观察到 WLX/WASM viewer 窗口，但 `materialize` 成功即下载成功）；`upload_back` 仅单测；取消/断点续传 UI、sockets/http 未做。release 真机验证覆盖：paged 三页/夹页/F2/N/文本回归（release）与 Sample FS 浏览/新建文件夹（release）、预览/新建/重命名/删除/复制/移动/剪切文件+目录（debug，见 P4-t）。

> 2026-12-22 P4-v（**P4 端到端最小闭环总验收**，目标达成）：复核并汇总 [wasm-plugins.md](wasm-plugins.md) §8 对照表——3 个 WIT world（content/viewer/fs）×（宿主 + CLI `new/build/dev/test/test-view/test-fs/pack/install` + Rust 模板/示例 + 注册/设置 + 主界面/CLI）+ 真机（debug + release）+ 文档 + 推送，全部可复现：content 列（linecount `Lines`）、viewer F3 文本（textpeek）/图像（pixpeek）/分页（pagepeek，三页/翻页/夹页/F2/N）、缩略图（pixpeek，慢缩略图管线）、fs `\\\Sample FS` 浏览/导航/图标/预览/F3 下载/新建/重命名/删除/复制/移动/剪切（samplefs 实例内读写）、`noh plugin dev` 重建 content 列/F3 免重启、WASI streams 传输（`get-file`/`put-file`/transfer/delete/mkdir/rmdir/attrs/times；CLI `--put/--get/--out/--offset/--overwrite`）。**最终验证基线（2026-12-22）**：`cargo test -p nohrs-plugin-host` → 15 unit + 12 content + 4 fs + 1 viewer_paged + 1 viewer_plugin + 1 doctest **全部通过**（`target/verify/p4v-host-tests.log`）；`cargo test -p nohrs-cli --lib -- plugin` 32、`--test plugin_wasm` 9；`cargo test -p nohrs-pages --lib`：`explorer::wfx` 19、`explorer::wasm_viewer::tests` 7、`explorer::wasm_content` 3、`settings::plugins` 13 均通过；`cargo clippy -p nohrs-plugin-host --all-targets -- -D warnings`、`-p nohrs-cli --lib --tests -- -D warnings`、`-p nohrs-pages --lib -- -D warnings` 干净（修复 `viewer_paged.rs` 的 `chunks_exact` clippy 告警为 `as_chunks::<4>()` 后复跑）；`cargo fmt --check` 干净。真实 release app 最新 release（sha256 `c1e61d0eb794…`）验收时为 pid 30496；验收后重新启动为 pid 37932（`D:\SoftDir\Luma`，标题 DeepSeek，Responding）。**未做（§6，超出最小闭环）**：sockets/http 与网络权限、中途取消/进度 UI、`set_attrs`/`set_times`/`execute(Properties)` UI、WASM fs 内容列；viewer `quick_view`/内建预览面板/F3 查找/paged 缩放、table 真实 guest；content `set`/edit_fields/fulltext/detect 过滤；watchdog/签名/权限授权；`.lfp` 安装真机截图。这些作为后续可选增量记录，不影响本轮目标完成判定。


> 2026-12-22 P4.5-a（**guest 看门狗：epoch 超时，死循环不再挂住调用线程**）：新增 `crates/nohrs-plugin-host/src/watchdog.rs`——每个宿主插件持有自己的 wasmtime `Engine` + 后台 ticker 线程（`nohrs-plugin-watchdog`，每 **20 ms** `engine.increment_epoch()`）；`Config::epoch_interruption(true)` 仅在启用超时时设置；每次 guest 调用前 `Store::set_epoch_deadline(ceil(limit/20ms))`（至少 1 tick），调用后恢复空闲 deadline；`HostOptions` 新公开字段 `call_timeout: Option<Duration>`，`HostOptions::new(...)` 默认 `Some(DEFAULT_CALL_TIMEOUT)` = **10 s**（`DEFAULT_CALL_TIMEOUT` 从 crate 根重导出），新增 `with_call_timeout(Duration)` / `without_call_timeout()`；`call_timeout: None` 时不装 epoch、不起线程（调用与 shutdown 无界，文档注明）。超时只把 wasmtime `Trap::Interrupt` 映射为新 `HostError::Timeout(String)`（`#[error("plugin timed out: {0}")]`，消息含操作名/超时值/被看门狗停止）；其他 trap 仍 `HostError::Wasm` 保持原行为。超时后实例 poison：`ContentPlugin`/`WasmViewer`/`WasmFsPlugin` 的 `is_poisoned()` 为真，后续调用快速返回 `HostError::Timeout`（"earlier call was interrupted…"），`shutdown` 跳过 guest 并停 ticker；`shutdown`/viewer session drop 用 **250 ms** 预算（`guard_call_with_limit`）；`open` 失败会 drop watchdog 不留线程；`drop` 再兜底 `stop()`。覆盖：三宿主的 instantiate/init/detect-string/shutdown 及全部 guest 调用（content fields/get/fulltext/set(不入 guest)/dir_changed；viewer open/content/rows_at/render_page/search/set_options/thumbnail/close_session；fs root_name/capabilities/list+listing.next/get_file/put_file/transfer_within/delete/make_dir/remove_dir/set_attrs/set_times/execute/disconnect/preview/icon）；`fs.list` 的预算包住 `list` + 全部 `next` 批次（整次列表共享预算，不是每批）。**应用侧**：`explorer/wasm_content.rs` 的 `value` 与 `explorer/wfx.rs` 的 `with_wasm_plugin` 在 `HostError::Wasm(_)` 之外对 `HostError::Timeout(_)` 也驱逐缓存宿主，下一次调用重新打开（`wasm_viewer` 每次 F3 新开宿主，超时 warn 后回落下一插件/内建）；超时消息经列 `PluginError::Other` 显示。**CLI**：`noh plugin test` 的 `HostOptions` 字面量改为 `call_timeout: Some(DEFAULT_CALL_TIMEOUT)`（此前 lfp-sign 暂设 None），循环 guest 不再无限挂起。**测试**：新增 `tests/guest_hang/`、`tests/guest_hang_viewer/`、`tests/guest_hang_fs/` 与 fixture `hang.wasm`（61,200B）/`hang_viewer.wasm`（64,853B）/`hang_fs.wasm`（99,821B）；`tests/watchdog.rs` **13 passed**（三宿主所有方法逐一 hang→Timeout→poison→快速失败→有界 shutdown→重开正常；`fields` 正常；正常/慢调用在预算内成功；`without_call_timeout` 路径；tick 取整单测在 watchdog.rs）；`cargo test -p nohrs-plugin-host` **48 全通过**（unit 16 + content 12 + fs 4 + viewer_paged 1 + viewer_plugin 1 + watchdog 13 + doctest 1）；`clippy -p nohrs-plugin-host --all-targets -- -D warnings` 干净；`cargo doc` 干净。**CLI 真跑**：`target/verify/p4-watchdog-cli/` 建临时 `hang` 插件，`noh plugin test --dir … --file target/verify/p4-pix-files/hello.txt` → `fields 3` 后 `Loop` 的 `value error: plugin timed out: \`content::get\` ran longer than 10s and was stopped by the watchdog; drop and reopen the plugin`，`Sleep`/`Value` 立即 `an earlier call was interrupted…`；exit 1，总耗时 16.45s（含进程收尾）；输出 `target/verify/p4-watchdog-cli.out`。**限制**：只在 wasm 循环回边/函数入口检查，精度约 +0–20 ms；guest 阻塞在宿主回调/WASI 调用中不会被中断（直到该调用返回）；超时后必须丢弃重开（应用已驱逐缓存）；未做 fuel/指令预算、取消令牌；默认 10s 对所有调用统一（未来 SFTP 大文件可 `.with_call_timeout` 调大）。

> 2026-12-22 P4.5-b（**.lfp 完整性校验 + Ed25519 发布者签名 + 信任库 + 安装提示**）：新增 workspace crate `crates/nohrs-plugin-package`（lib `nohrs_plugin_package`；纯 Rust 依赖：`ed25519-dalek 2.2`（fast/std/zeroize）、`sha2 0.10`、`getrandom 0.2`、`toml 0.9`、`zip 2`（仅 deflate）、`serde`、`thiserror`；`Cargo.lock` 增约 125 行、未升级既有版本）。**包格式 v1**：payload 为原打包集合（`plugin.toml`、`component.wasm`、可选 `README.md`/`LICENSE`/`icon.png`/`i18n/*.toml`）；`META-INF/checksums.sha256` 恒写——规范 UTF-8：每个 payload 一行按归档名排序的 `<64位小写hex>  <归档名>\n`（两空格+结尾换行），覆盖全部 payload 且不含 `META-INF`；`META-INF/signature.ed25519`（可选，64 字节原始 Ed25519，签名消息 `b"lumafiles-lfp-v1\0" || checksums.sha256 的精确字节`）；`META-INF/signer.pub`（可选，64 位小写 hex 公钥 + 换行；与签名同时出现；仅用于验证/计算指纹，信任只来自 TrustStore）；仅允许这三个 `META-INF` 名；校验拒绝错误哈希、列而缺失、未列 payload、损坏行、非规范排序/格式；**无任何 `META-INF` 的旧包 → `Unsigned`（兼容，警告）**；有 checksums 无签名 → `ChecksumsOnly`；签名有效但密钥不在信任库 → `SignedUntrusted{fingerprint}`；在信任库 → `SignedTrusted{name,fingerprint}`；从签名包剥离 checksums → `MissingCompanion`（信任不可剥离）；从 checksums-only 包剥离全部 META-INF 会退化为旧式 `Unsigned`（仍警告；`--require-signature` 拒绝）——接受旧包的固有取舍。指纹 = `SHA-256(32 字节公钥)` 小写 hex；短形式前 16 位。**信任库**：`<active config dir>/trusted-keys.toml`（`[[key]] name/public_key/fingerprint`；CLI 默认与 Settings 用同一 `paths::active_config_dir()`，portable 模式一致）；文件缺失=空库；损坏/指纹不匹配/重复=硬错误（fail closed）；`--trusted-key <PUB>` 为临时信任、不写库；相关命令支持 `--config-dir`。**密钥**：`noh plugin keygen [--out PRIVATE_KEY_FILE] [--force]`（默认 `plugin-signing.key`/`.pub`，32 字节种子 64 hex，Unix 0600，Windows 依赖用户目录 ACL；拒绝覆盖需 `--force`）。**CLI**（`crates/nohrs-cli/src/plugin.rs`、`src/plugin/package.rs`、`component.rs`）：`pack [--sign PRIVATE_KEY]`（恒写 checksums；输出 `checksums N files -> …` / `unsigned …` 或 `signed <full fp> (Ed25519; v1)`）；`verify <FILE> [--trusted-key PUB]… [--config-dir DIR] [--require-signature]`（打印 `checksums … ok`、`signature valid: trusted "name" (fp)` / `untrusted (fp)` / `none (checksums only…)` / `none (unsigned…)` 与 warning）；`trust <PUB> [--name]`、`untrust <FINGERPRINT|≥8 hex 前缀|NAME>`、`keys`；`install <FILE> [--install-dir DIR] [--plugins-file FILE] [--require-signature] [--trusted-key PUB]… [--config-dir DIR]`（未签名/不受信任默认仍安装但打印 warning；`--require-signature` 要求受信任有效签名，否则 exit 1；篡改/坏签名/坏包拒绝且不触碰已装插件与 `plugins.toml`）；`pack/install` 改用共享 crate；注册/`installed`/`registered` 行不变，安装后 note 改为 content 列/F3 下次使用拾取、fs 根/已打开设置页需保存或重启。**Settings**（`crates/nohrs-pages/src/settings/plugins.rs`）：`install_package(package, install_root, &TrustStore)` 委托 `unpack_package`（校验后同一内存字节解包；staging+备份交换；失败不留残目录/保留旧版；`META-INF` 不安装）；`InstalledPackage.status: TrustStatus`；后台任务从 `trusted_keys_path(active_config_dir)` 加载信任库（损坏→错误 toast）；安装状态消息新增 3 个 key（9 语言 + pt，`locales/translations.json`、生成的 `strings/extra.rs`、`docs/i18n.md` 已重生成，1223 keys）：受信任→正常色 `Pacote instalado: {id}. Assinatura válida: {name} ({fingerprint}).`；不受信任/未签名→警告色（error=true）`… Assinado, mas o publicador não é confiável …` / `… O pacote não é assinado …`；`{fingerprint}` 为 16 hex 短形式；不新增设置页密钥管理 UI（用 CLI `trust/untrust/keys`）。**测试**：`cargo test -p nohrs-plugin-package` **19 unit + 11 integration = 30 passed**（校验向量/往返、篡改 payload/checksum/signature/signer、缺失/多余/不安全/重复/畸形元数据、legacy/ChecksumsOnly/trusted/untrusted、密钥生成/解析/覆盖、信任库加载保存校验、原子解包/替换、安装布局无 META-INF）；CLI `--lib --test plugin_wasm --test plugin_package` → **118 lib + 5 plugin_package + 9 plugin_wasm passed**（未签名警告、legacy、trusted/untrusted、临时 `--trusted-key`、trust/untrust/keys、篡改不破坏已装、`--require-signature`、keygen 往返；原 `plugin_wasm` 安装测试加 `--config-dir` 不读真实 profile）；pages `settings::plugins` **15 passed**（13 原 + 2 新：状态消息/篡改拒绝旧插件完好/不受信任仍安装并告警）；core `i18n` **9 passed**；`clippy -p nohrs-plugin-package --all-targets -D warnings`、CLI lib/tests、pages lib 干净；rustfmt 干净（Windows 并发测试偶发 staging 重命名 access-denied → 对瞬态 PermissionDenied/共享冲突重试 20 次）。**CLI 实测**（`target/verify/p4lfp-cli.out`）：keygen → 公钥 `29cf11af…`、指纹 `b31992a0…`；`pack --sign` signed；verify untrusted 警告；`trust … --name BoBO` → `trusted BoBO (full)` / `keys count 1`；verify trusted；install trusted 成功（`installed linecount 0.1.0`）；unsigned 包 verify 警告、install 成功但 warn、`--require-signature` 拒绝 exit 1；**篡改 `component.wasm` 后 verify/install 均 `refused checksum mismatch … expected eeea7469… got 6084e409…` exit 1**，已安装的 `install/linecount/dist/linecount.wasm` 仍为原哈希 `eeea7469…`（旧版完好）；`--trusted-key` 临时信任 verify → `trusted "publisher"`。**限制/未做**：无吊销/过期/轮换/密钥服务器；单 Ed25519 签名、无 Windows Authenticode；私钥为明文 hex 文件（Unix 0600，无 Windows 密码保护）；无额外 zip-bomb 配额；损坏信任库阻断安装/校验；UI toast 只在安装当下提示、不持久化到条目（设置页无密钥管理界面）；**`.lfp` 安装真机（设置页文件选择器/toast）尚未手动验证**（由 15 个 settings 单测与 CLI 端到端覆盖；后续可补真机截图）；**release 部署与真机（P4.5）**：`cargo build -p nohrs --bin LumaFiles --release` **1m21s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p45`；sha256 `e526540dda88…` 与 target/release 一致；真实 `plugins.toml` 不变）；真实 app（pid **34908**）F3 `demo.pages` 仍正常显示 `WASM viewer · pagepeek · 1/2 · page 1/3`（`p45-release-paged.png`），`Esc` 后 `Sample FS` 正常列出 `docs`/`logo.bin`/`readme.txt`（`p45-release-samplefs.png`）——看门狗与 `.lfp` 新 crate 未回归内容列/F3/fs；**未做真机**：设置页 `.lfp` 安装的选择器/toast（settings 15 单测 + CLI e2e 覆盖）；真实 app 中挂起插件的 UI 表现（host 48 tests + CLI `noh plugin test` 实跑覆盖超时/快速失败/退出码，应用侧对 `Timeout` 驱逐缓存）。`noh plugin test` 的 CLI `HostOptions` 改为默认 10 s（原暂设 None）；`install` 的 note 更新为 content 列/F3 下次使用拾取、fs 根/已打开设置页需保存或重启。


> 2026-12-22 P4.5-c（**WASM fs 传输字节进度 + 中途取消/暂停**）：宿主 `src/host.rs`：`Progress` 从单元结构改为持有 `Mutex<Box<dyn FnMut(u64, Option<u64>) -> bool + Send>>`；`HostProgress::report` 查表转发给 reporter 并返回其 bool（`describe` 仍为非阻塞 no-op）；`HostState` 可附加看门狗 `host_hold` 标志。`src/error.rs` 新增 `HostError::Cancelled`（`Display` 恰为 `cancelled`）。`src/fs.rs` 新增 `get_file_with_progress(remote, offset, on_progress: F)` / `put_file_with_progress(remote, data, overwrite, offset, on_progress: F)`，`F: FnMut(u64, Option<u64>) -> bool + Send + 'static`；原 `get_file`/`put_file` 委托并传恒 `true` 的 reporter（行为不变）。reporter 收到的 `done/total` 是 guest `progress.report` 的**原值**（累计字节；下载从 offset 起、上传 guest 得到 `size=offset+len`）；返回 `false` 即请求取消——guest 返回 `PluginError::Aborted` **或忽略 false 仍返回 Ok** 都映射为 `HostError::Cancelled`（get 不返回部分字节）；`get-file`/`put-file` 的 `Aborted` 一律 `Cancelled`，其余 guest 错误保持原 `Plugin` 映射；`Cancelled` **不 poison**，之后同一实例仍可正常调用。**暂停不触发看门狗**：`watchdog.rs` 增 `Arc<AtomicBool> host_hold` 与 `Watchdog::host_hold()`；ticker 在 hold 期间跳过 `increment_epoch`；`Progress::report` 执行 reporter 时用 `HostHoldGuard` 置位（返回/展开自动清除），仅 FS store 在创建时附加该标志（content/viewer 无 hold）；因此 reporter 内阻塞（wfx `TransferProgress::wait()` 暂停）不扣 `call_timeout`。**SampleFS**（`plugins/samplefs`，fixture 重建 **146,217B**，sha256 `be1caacb…f448964`）：`REPORT_CHUNK/READ_CHUNK=16 KiB`、`WRITE_CHUNK=4096`（WASI blocking-write 上限）；`get-file` 先报 `(offset, Some(total))`、每 4 KiB 写、每 16 KiB/尾/最终 `(total, Some(total))` 上报并检查返回值；`put-file` 先报 `(offset,size)`、每读 16 KiB 上报 `(offset+received,size)`，false 立即 `Aborted`；上传在内存缓冲、EOF+size 校验后才提交——**取消的覆盖保留旧内容/旧大小，取消的新上传不产生条目**；取消的下载不返回字节。**内容 wfx**：新增 `wasm_progress_callback(&Arc<TransferProgress>, limit)`（'static+Send）：按 guest 累计 `done` 取差 `add_bytes`、每文件 total 加入 board 的 total（单文件结束恰为 size/size，文件夹为已见文件之和）、clamp 到实际上传长度/64 MiB；随后 `board.wait()`——Paused 阻塞、Cancel（含暂停中取消）→ false；`wasm_read_file`/`wasm_write_file` 改收 `Option<&Arc<TransferProgress>>`：Some→with_progress，None（预览/materialize/upload_back）→普通 API；`transfer`/`upload_to`/`download_from`/`copy_or_move_within` 及内部 helpers 改 `Option<&Arc<TransferProgress>>`（`file_ops.rs`/测试的 `Some(&arc)` 调用不变）；`with_wasm_plugin` 把 `Cancelled` 映射为裸 `"cancelled"` 并**保留缓存宿主**（Wasm/Timeout 仍驱逐）；`wasm_transfer_error` 保持裸 `"cancelled"` 不被包成 `"path: cancelled"`，其他错误仍带路径；下载仍收齐全部字节后才写本地文件；文件夹下载可能留下已建目录/先前完成文件；同根 copy/move（`transfer-within`）无字节进度；**限速 `throttle()` 仍未接入 WASM 传输**（既有行为）；跨根 move 计下载+上传两段字节（进度条可能两次到 100%）。**CLI**：`noh plugin test-fs --put/--get` 改用 with_progress，在 `put`/`get` 行后打印 `progress  put \big.bin: 129 reports, 2097152/2097152 bytes`（报数、累计/总字节）。**测试**：`cargo test -p nohrs-plugin-host` **52 passed**（16 unit + 12 content + **8 fs** + 1 viewer_paged + 1 viewer_plugin + 13 watchdog + 1 doctest）；新增 4 个 fs 测试：`samplefs_get_file_reports_byte_progress_and_cancels_mid_file`、`samplefs_put_file_reports_byte_progress_and_cancels_without_committing`、`samplefs_get_file_blocks_while_the_progress_callback_is_paused`、`samplefs_pause_and_cancel_beyond_the_call_timeout_stay_under_control`（300ms 超时、暂停 900ms 后恢复→完整字节不 poison；再暂停 600ms 并取消→Cancelled，插件仍可用；临时去掉 hold 会得到 Timeout，验证有效）；`cargo test -p nohrs-pages --lib -- explorer::wfx` **23 passed**（新增 4：回调字节映射/暂停取消；文件与文件夹字节进度；`Cancelled`→`"cancelled"` 且保留宿主；24 MiB 上传从另一线程暂停/取消——暂停期间 done 不变、结果 `"cancelled"`、无部分条目、宿主保留、之后上传成功）；CLI **118 lib + 9 plugin_wasm + 5 plugin_package** 通过；host/pages/cli clippy `-D warnings` 干净；`cargo fmt --all -- --check` 干净。**CLI e2e**：2 MiB 随机文件 `--put '\big.bin' --input … --get '\big.bin' --out …` exit 0，输出与输入 SHA-256 一致（`5A66E918…86CD81`），两方向各 **129 reports / 2097152 bytes**。**限制**：进度/取消粒度取决于 guest 上报频率（SampleFS 16 KiB；从不上报的 guest 没有中途控制）；取消延迟 ≤ 约一个上报块；上传回滚由 guest 负责（SampleFS 原子，其他 guest 可能已部分写入）；同根 transfer-within 无字节进度；限速未接；暂停只在 reporter 执行期间 hold（guest 计算阶段仍受看门狗约束）。**release 部署与真机（P4.5-c）**：`cargo build -p nohrs --bin LumaFiles --release` **56.73s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p45c`；sha256 `3a94e531b5a7…` 与 target/release 一致；真实 `plugins.toml` 不变）；真实 app（pid **17388**）本地 `target/verify/p4-big-files/big64.bin`（64.0 MB）Ctrl+C → `Sample FS` Ctrl+V：约 0.6 s 后列表出现 `big64.bin 64.0 MB` 并被选中、底部 `已传输 1 个项目`（`p45c-release-paste-2.png`）——WASM 上传经 `put_file_with_progress` 成功；**未在真实 UI 捕捉到进度条/中途取消**（64 MiB 在内存 SampleFS 太快），该行为由 host 4 个新测试（含 300ms 预算下暂停 900ms 再恢复、暂停中取消、取消不 poison）、wfx 4 个新测试（24 MiB 上传跨线程暂停/取消）与 CLI 2 MiB 往返（129 reports/方向、SHA-256 一致）覆盖。真实 app 保持运行（SampleFS 内存含 `big64.bin`）。


> 2026-12-22 P4.5-d（**WASI sockets + `[permissions] sockets`：fs 插件出站 TCP 允许列表**）：权威 WIT `world fs-plugin` 在 `import host; import types;` 之外新增 9 个 WASI 导入：`wasi:io/error@0.2.0`、`wasi:io/poll@0.2.0`、`wasi:io/streams@0.2.0`、`wasi:clocks/monotonic-clock@0.2.0`、`wasi:sockets/network@0.2.0`、`wasi:sockets/instance-network@0.2.0`、`wasi:sockets/tcp@0.2.0`、`wasi:sockets/tcp-create-socket@0.2.0`、`wasi:sockets/ip-name-lookup@0.2.0`；新增 `crates/nohrs-plugin-host/wit/deps/clocks.wit` 与 `sockets.wit`（wasmtime-wasi 52.0.0 的 `wasi:clocks@0.2.12`/`wasi:sockets@0.2.12` WIT，仅把包版本及相关引用改为 `0.2.0`，来源与做法同 `io.wit`），同步到全部 `plugins/*/wit/deps/`；scaffold 的 content/viewer/fs 三个模板均生成 `wit/deps/{io,clocks,sockets}.wit`，fs 模板与 `plugins/samplefs` 的 `wit_bindgen::generate!` 在 `with:` 中为全部 9 个 WASI 接口写 `"…@0.2.0": generate`（只用 streams 的 guest 也必须全列，guest 无需额外 `wasi` 依赖）。新增 `tests/guest_socket/`（真实 fs world guest：`execute(path, verb::command("connect host:port"))` 经 `wasi:sockets` 建连、发 `ping\n` 并回传回复；`"bind"`/`"listen"` 探测绑定/监听；其余入口为空壳）与 fixture `tests/fixtures/socket_guest.wasm`（103,540B）；既有 `samplefs`/`hang_fs` fixture 未重建且通过。**Manifest**：`[permissions] sockets = [...]`，解析为 `Permissions { sockets: Vec<SocketRule> }`（公开导出 `Permissions`/`SocketHost`/`SocketPort`/`SocketRule`，`PluginManifest.permissions`）；规则写作 `host:port`：host = IPv4 字面量（`127.0.0.1`）、方括号 IPv6（`[::1]`）、具体 DNS 名（小写、忽略一个末尾点）或 `*`；port = `1..=65535` 或 `*`（例：`"127.0.0.1:2222"`、`"[::1]:22"`、`"sftp.example.com:22"`、`"127.0.0.1:*"`、`"*:22"`、`"*:*"`）。格式错误（空条目、缺端口、port 0/超界/非数字、未加括号的 IPv6、scheme/路径、空白等）以及 **`*.example.com:22` 这类通配域名在 manifest 加载时即拒绝**，报 `HostError::Manifest`（消息含 `permissions.sockets[<i>]` 与原值）——wasmtime 的 `socket_addr_check` 只看到解析后的 `SocketAddr`，无法按域名后缀匹配；需要任意地址时用 `*`。省略或空列表 = 无任何 socket 访问；未知的 `[permissions]` 键（如旧 `network`、`edit_fields`）按未知字段容错忽略，但 `sockets` 条目即使写在非 fs 清单上也会校验。**运行时**（`src/sockets.rs` + `src/fs.rs`）：`WasmFsPlugin::open` 通过 `SocketAllowlist::resolve` 对具体主机名用 `ToSocketAddrs` **解析一次**，得到该实例的 IP 快照（DNS 变化需重开；解析不出任何地址时 `open` 失败为 `HostError::Manifest`，不静默拒绝所有连接）；把 `socket_addr_check` 交给 `SocketAllowlist::allows`，并按“有无规则”设置 `allow_tcp`/`allow_ip_name_lookup`（任一规则 → TCP 与 WASI 名字解析开、UDP 恒关；无规则 → TCP/UDP/名字解析全关）。`socket_addr_check` 只在**连接时**按解析后的 IP/port 匹配：只有 `TcpConnect` 到允许的已解析 IP:port 通过（IPv4-mapped IPv6 `::ffff:a.b.c.d` 按对应 IPv4 比较；host/port 各自可 `*`）；未绑定 socket 发起 connect 时 wasmtime 内部的隐式 bind（未指定地址、port 0）放行，**显式 bind（真实地址）、`TcpListen`、`TcpAccept` 与所有 UDP 用途一律拒绝**；有规则时启用的名字解析本身不做主机过滤（guest 可查任意名字，但连接仍按解析 IP 受允许列表限制）。`wasi:http` 未链接、UDP 接口未导入；WASI 预挂载仍只有 `/data`、`/cache`。**CLI**：`noh plugin test-fs` 在 `wasm` 行后新增 `sockets   (none)` 或规范化规则列表（如 `sockets   127.0.0.1:2222, sftp.example.com:22, [::1]:*`）；坏规则在 manifest 加载阶段 `refused`（exit 1），打开时解析失败打印 ``error     invalid plugin manifest: invalid `permissions.sockets`: cannot resolve socket rule …``（exit 1）。**测试/检查**：`tests/socket_perms.rs` 11 项（真实 guest + 本机 `TcpListener`；覆盖精确地址放行并回传回复、`127.0.0.1:*` 任意端口、`*:22` 任意地址+固定端口、主机名规则在 open 时解析后放行 loopback IP、主机名规则下 guest 自己解析并按名字连接、IP 规则下 guest 用名字连接、无权限/空列表拒绝且 listener 不被触达、错端口拒绝、错主机拒绝、有连接权限时 bind/listen 仍拒）；`cargo test -p nohrs-plugin-host` **76 passed**（29 unit + 12 content + 8 fs + 11 socket_perms + 1 viewer_paged + 1 viewer_plugin + 13 watchdog + 1 doctest；`p4-net-all-tests.log`）；CLI lib **119**、`plugin_wasm` 9、`plugin_package` 5；package 38；pages `settings::plugins` 16；`clippy -p nohrs-plugin-host --all-targets -- -D warnings` 与 `fmt --check` 干净。**限制/未做**：仅 fs 的出站 TCP 白名单（无入站/listen、无 UDP、无 HTTP、无 Unix socket）；不支持的域名通配；匹配粒度为 open 时解析的 IP 快照，IP 轮换/DNS 变化需重开插件；名字解析不受主机过滤；无运行时改规则/用户授权提示/撤销 UI（权限完全由 `[permissions] sockets` 声明）；应用界面尚无网络插件实测（仅宿主/CLI/示例）。**release 部署与真机（P4.5-d）**：与 P5-a-1 同一次 release 构建（`cargo build -p nohrs --bin LumaFiles --release` **1m13s**）部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p45d`；sha256 `2cc69453efd9…` 与 target/release 一致；真实 `plugins.toml` 不变）；真实 app（pid **25412**）打开 `Sample FS`（无 `[permissions] sockets` → 网络默认拒绝）正常列出 `docs`/`logo.bin`/`readme.txt`（`p45d-release-samplefs.png`）——原有 fs 插件不受 sockets 改动影响；`noh plugin test-fs --dir plugins/samplefs` 输出新增 `sockets   (none)`（由 CLI 单测/实现保证；未单独保存输出）。**真机未做**：应用内真实网络 fs 插件（如 SFTP）连接（主机/TCP 仅由 `socket_perms.rs` 11 个本地 TcpListener 测试与 guest 夹具覆盖）；真实 app 未触发权限拒绝 UI（无网络插件/无新 UI 文案）。


> 2026-12-22 P5-a-1（**已安装插件登记表 + `noh plugin list/uninstall/update/rollback`**）：新增 `crates/nohrs-plugin-package/src/installed.rs`（公开 `InstalledRegistry`/`InstalledPlugin`/`PreviousInstall`/`InstalledSignature`、`installed_registry_path`、`INSTALLED_REGISTRY_FILE`/`INSTALLED_REGISTRY_VERSION`、`backup_dir`、`sha256_file`、`describe_recorded_signature` 等；`PackageError::Registry`）。**登记表位置**：`<install root>/installed.toml`，默认 `<config>/plugins/wasm/installed.toml`；`--install-dir DIR` 时改为 `DIR/installed.toml`（相对路径先转绝对）；`--config-dir` 同时移动默认安装根、`plugins.toml`、`trusted-keys.toml`；Settings 固定写 `<active config>/plugins/wasm/installed.toml`。**格式 v1**：`version = 1` + 每包一个 `[[plugin]]`：`id`、`version`、`source`（CLI 为绝对 `.lfp` 路径或 `https://` URL，P5-a-2 起；Settings 为 `settings:<绝对 .lfp 路径>`）、`sha256`（所装 `.lfp` 文件本身的 64 位小写 hex SHA-256，不是解包目录哈希）、`signature`（`trusted` | `untrusted` | `checksums-only` | `unsigned`，安装/更新/回滚时的信任快照）、可选 `fingerprint`（已签名时完整 64 hex）与 `signer`（受信任时的发布者名）、`installed_at`（Unix 秒）、`install_dir`（解包目录，通常 `<install root>/<id>`）、可选 `previous = { version, sha256, source, backup_dir = "<id>.prev", signature?, fingerprint?, signer? }`（仅成功 `update` 后存在）。缺失文件 = 空表；存在但 TOML 损坏、版本不是 1、字段非法/重复 id 等一律 `PackageError::Registry` **fail closed**：`list`/`install`/`uninstall`/`update`/`rollback` 全部在改动前 `refused … installed registry …` 退出 1（损坏的登记表绝不当作空表）；写入用同目录临时文件 + rename 原子替换，只存元数据。**`install` 接入**：先加载并校验登记表（损坏则拒绝，不碰安装目录）→ 校验/解包并写 `[[wasm]]` → 记录元数据，输出在 `registered` 后新增 `recorded  <id> in <registry path>`；重新安装是全新安装：清掉旧 `previous` 并删除其记录的 `<id>.prev`；元数据写失败打印 `refused   the plugin was unpacked and registered, but its metadata could not be recorded: …` exit 1。Settings 的 `wasm_install_package` 改走 `install_managed_package`（先读登记表再解包，`source = settings:<绝对路径>`，保存登记表后才返回成功）；Settings 的“移除”仍只删 `plugins.toml` 的 `[[wasm]]` 条目（目录与元数据保留，`list` 显示 `unregistered managed`，用 CLI `uninstall` 清理）。**CLI 新命令**（`nohrs-cli/src/plugin.rs` 参数 + `src/plugin/package.rs` 实现，均支持 `--config-dir DIR`、`--install-dir DIR`、`--plugins-file FILE`）：① `noh plugin list`：打印 `root`/`registry`/`file`/`count`，按 `plugins.toml` 的 `[[wasm]]` 顺序逐条输出 `plugin    <id> <version>  enabled|disabled  managed`、`path`、`source`、`sha256`、`signature`（`trusted "<signer>" (<16 hex>)` / `untrusted (<16 hex>)` / `checksums-only (publisher not verified)` / `unsigned (no checksums)`）及有回滚点时 `previous  <ver> (backup <id>.prev)`；仅登记表有、`plugins.toml` 无条目的排在其后，显示 `plugin    <id> <version>  unregistered  managed`；未登记的 dev/手工条目显示 `plugin    <id>  -  enabled|disabled  managed: no (dev/unmanaged)`、`source -`/`sha256 -`/`signature none (not recorded)`；空表打印 `plugins   (none)` 且 exit 0。② `noh plugin uninstall <ID> [--purge]`：只接受登记表中的托管条目；dev/未登记、元数据 `install_dir` 不是托管目录、`[[wasm]]` 条目指向别处、托管目录/备份目录不是目录或经符号链接/junction 解析到安装根之外、`--purge` 的 data/cache 解析到根外均拒绝。把 `<id>` 与 `<id>.prev` 先改名到安装根内的隐藏回收名，只删 `plugins.toml` 中匹配 id 的 `[[wasm]]` 条目并重写、从登记表移除；任一写入失败把目录移回并恢复 `plugins.toml`/登记表，失败则插件保持已安装。输出 `removed   <dir> (<id> <ver>)`（目录已不在时 `(already absent)`）、必要时 `removed   <id>.prev (rollback backup)`、`unregistered <id> from <plugins.toml>`（或 `(no entry in …)`）；默认保留并打印 `kept data <root>/data/<id>`、`kept cache <root>/cache/<id>`（含 host KV/缓存）；`--purge` 递归删除两者并打印 `purged data/cache …`（不存在则 `(not present)`）；最后 `note      restart LumaFiles or save the Settings page so it drops the cached plugin root/host for <id>`。目录/回收站清理失败会 `warning   could not delete/purge …; remove it by hand` 并 exit 1。③ `noh plugin update [<ID>] [--from FILE_OR_URL] [--check] [--require-signature] [--trusted-key PUB]...`（P5-a-2 起追加 `--from` 的 HTTPS URL、记录 URL 更新与 `--check`，详见下方 P5-a-2）：只接受托管条目；包来源为 `--from`（本地 `.lfp` 或 `https://` URL）或登记的 `source`（去掉 `settings:` 前缀；本地路径或 `https://` URL）。按 `install` 同规校验完整性/签名/信任（`--require-signature` 与可重复的临时 `--trusted-key` 生效）；要求包 id 与 `<ID>` 相同、版本为**点分隔纯数字**且严格更新（`0.2.0 > 0.1.0`，`1.0 == 1.0.0`；相等打印 `up to date <id> <ver> (nothing changed)` exit 0；更旧、预发布/非数字版本、错 id、篡改、不满足签名要求或不存在的记录来源均 `refused` exit 1 且不写盘）。先把新包校验并解到安装根内的隐藏 staging，再把现有 `<id>` 改为 `<id>.prev`（旧备份被替换，只保留一个回滚点）、staging 换入 `<id>`，登记表写入新元数据与 `previous`（保留被替换版本的版本/sha256/source/签名信息），清掉被替换的旧备份；`plugins.toml` 不重写（其 `[[wasm]]` 若存在必须指向托管目录）。任一阶段失败会撤回换目录并保留原版本与旧备份。成功输出 `updated   <id> <old> -> <new>`、``backup    <root>/<id>.prev (rollback with `noh plugin rollback <id>`)`` 与 `note …`（content 列/F3 下次使用拾取；WASM fs 根与已打开设置页需保存设置或重启）。④ `noh plugin rollback <ID>`：只接受托管且记录有 `previous` 的条目；要求 `<root>/<id>.prev` 存在、是安装根内的真实目录、其 `plugin.toml` 解析后的 id/version 与记录的 previous 一致、且含 `dist/<id>.wasm`；否则 `refused` exit 1 且不动当前版本。先把当前 `<id>` 移到隐藏名、把 `<id>.prev` 换回 `<id>`，登记表恢复为 previous 的版本/sha256/source/签名信息并把 `previous` 清空（`installed_at` 更新；手写 previous 无签名状态时按 `checksums-only` 恢复，绝不当作 trusted），随后删除被换下的较新目录；登记表写失败会把两边移回。成功输出 `rolled back <id> <from> -> <to>`、`signature <…>`、``backup    none (rolled-back version removed; use `noh plugin update <id> --from <FILE>` to roll forward)`` 与 `note …`；回滚是单向的：回滚点被消耗，再执行 rollback 报 `has no previous version to roll back to`；要前滚用 `update --from` 重装较新包。**测试/检查**：`cargo test -p nohrs-plugin-package` **38 passed**（27 unit：installed.rs 新增 8 个登记表解析/校验/原子写/保留 previous 元数据用例 + 既有 19；11 integration）；`nohrs-cli` lib **119**（新增命令参数解析）、`plugin_wasm` 9、`plugin_package` 5、新增端到端 `tests/plugin_dist.rs` **14**（真实 `noh` 子进程：install 记录元数据与 list；签名 install/update/rollback 保留信任元数据；等版本/更旧/错 id/篡改/坏版本/不满足 `--require-signature` 拒绝且文件不变；省略 `--from` 用记录来源及非 HTTPS URL 拒绝（P5-a-2 起 HTTPS/仓库已支持，见下）；多次 update 只留一个备份且备份是紧邻的上一版；uninstall 保留/清除 data+cache 与备份；unregistered managed 可列可卸；dev/未托管/未知 id 拒绝；损坏登记表被五命令一致拒绝；rollback 缺 previous/缺备份/错备份拒绝；自定义 `--install-dir/--plugins-file`；`--trusted-key` 与 `--require-signature`；help 列出新命令/开关）；`nohrs-pages --lib -- settings::plugins` **16 passed**（15 原 + Settings 安装写 `settings:` 元数据及坏登记表拒绝）；`clippy -p nohrs-plugin-package --all-targets -- -D warnings`、`clippy -p nohrs-cli --lib --tests -- -D warnings`、`clippy -p nohrs-pages --lib -- -D warnings` 干净；`fmt --check` 干净。**限制/未做**：P5-a-1 当时未做、已由 P5-a-2 补齐的有 HTTPS/仓库下载、`update --check` 与 `repo`/`search`（见下）；仍无后台自动更新/通知、无版本固定/渠道；无权限差异比较（更新不重新提示权限）；只保留一个回滚点，rollback 不可前滚/不可多级；`list` 显示的是**安装时记录的**信任状态，之后 `trust/untrust` 改变信任库不会回写旧记录；CLI 无法感知运行中的 LumaFiles，卸载/更新/回滚后需重启或保存设置以清掉缓存的宿主/根；`plugins.toml` 与登记表/目录分属不同写入，Settings 在目录+登记表写成功而 `plugins.toml` 保存失败时会留下 `unregistered managed` 条目（可 `uninstall`），CLI `install` 写登记表失败时可能已解包并登记 `[[wasm]]`（按 refused 提示重试/清理）；Settings 没有 list/update/rollback/uninstall 管理 UI，只有 CLI；Settings 的“移除”不删托管目录/元数据。**release 部署与真机（P5-a-1）**：同一次 release（sha256 `2cc69453efd9…`，pid 25412，`.bak-p45d`）；真实 `plugins.toml` 未被测试修改（临时 trusted-keys/备份已清理）。CLI 真机/端到端（scratch `target/verify/p5a1-e2e`，输出 `target/verify/p5a1-cli.out`）：`pack` v1 `linecount 0.1.0`（33,883B）与 v2 `0.2.0`（33,880B，checksums-only）；`install v1 --config-dir …` → `installed linecount 0.1.0`、`registered`、`recorded linecount in …/installed.toml`；`list` → count 1、managed、source v1、sha256 `87b16cb3…`、signature checksums-only；`update linecount --from …/linecount-0.2.0.lfp` → `updated linecount 0.1.0 -> 0.2.0`、`backup …/linecount.prev`；list 显示 0.2.0/sha `d7603366…`/`previous 0.1.0 (backup linecount.prev)`；`rollback linecount` → `rolled back linecount 0.2.0 -> 0.1.0`，list 回到 0.1.0/sha `87b16cb3…`/无 previous；建 `data/linecount/kv/a`、`cache/linecount/b` 后 `uninstall linecount --purge` → `removed … (linecount 0.1.0)`、`unregistered … from …plugins.toml`、`purged data …`、`purged cache …`，list `count 0 / plugins (none)`，仅剩空 `data/`、`cache/`、`installed.toml`。**真机未做**：通过 Settings 在真实 profile 安装 `.lfp` 并核对 `installed.toml`（由 `settings::plugins` 16 项单测——含 Settings 托管安装记录元数据——与 CLI 端到端覆盖；真实 profile 未被测试污染）；未在真实 app 中运行 `list/update/rollback/uninstall` 后重启验证（CLI 不感知运行中的 app，文档已注明需重启/保存设置）。

> 2026-12-22 P5-a-2（**HTTPS URL 安装/更新 + `update --check` + 轻量仓库索引/搜索**）：新增 `nohrs-plugin-package` 的 `fetch.rs`（`pub mod fetch`）与 `repository.rs`（`pub mod repository`），无新 crate 依赖，下载走系统 `curl`。**Fetch**：`validate_https_url` 只接受绝对 `https://` URL（超过 4096 字符、缺 host、含 `user:pass@` 凭据、空白/控制字符、反斜杠、非法端口如 0/超 65535/非数字、`http://`/`ftp://`/`file://`/相对路径一律拒绝并给具体原因；允许 IPv6 方括号与 query/fragment）。`SystemCurl` 实现 `CurlRunner` trait（测试可注入假 runner；真实程序可通过 `NOHRS_CURL` 覆盖，Windows 下 `.cmd`/`.bat` 经 `cmd.exe /D /C` 调用），固定参数为 `--proto =https --proto-redir =https --tlsv1.2 --fail --location --silent --show-error --globoff --max-time N --max-filesize N --output <file> --url <url>`；每次下载默认上限 `DEFAULT_MAX_DOWNLOAD_BYTES=128 MiB`、`DEFAULT_DOWNLOAD_TIMEOUT_SECONDS=120 s`（`FetchLimits` 可另行传入，非正数拒绝）。临时目录在系统 temp 下（`noh-plugin-download-<pid>-<nanos>-<attempt>`，内含 `download.lfp`），由 `TempDownload` 的 `Drop` 删除；下载前先删旧目标文件，curl 失败/空文件/超限/异常时也清理，不会把部分字节当包；`FetchError::CommandFailed` 带 curl 退出码与单行化 stderr，缺少 curl 时 `FetchError::Spawn` 提示 `install curl or pass a local .lfp file`。真实 HTTPS 冒烟测试 `real_https_download_smoke` 标 `#[ignore]`（手动 `--ignored` 运行通过，`target/verify/p5a2-real-https.out`）。**仓库索引**：`index.toml` v1（`version` 可省略，缺省=1，仅支持 1；`[[plugin]]` 字段 `id`/`name?`/`version`/`description?`/`sha256?`/`url`，未知字段拒绝）：`id` 为 `[a-z0-9_]{1,32}` 且索引内唯一；`version` 非空且无首尾空白（不解析 semver）；`name` 空则显示为 id；`sha256` 可选、必须是 64 位小写 hex；`url` 可为绝对 `https://` URL 或相对路径。相对 `url` 对本地索引按其所在目录解析、对 HTTPS 索引按索引 URL 所在目录解析；相对路径不能为空/含 `.`、`..`、空段、`?query`、`#fragment`、前导 `/`，HTTPS 索引下还禁止反斜杠，本地索引下禁止绝对/盘符路径；协议相对 `//` 拒绝。索引本身不签名/不认证：可选 `sha256` 仅用于下载后、校验/解包前的一致性检查，不匹配即拒绝，包自身的 checksums/Ed25519 签名仍照常验证；索引无 `sha256` 时给 warning 后继续。**仓库列表**：`<config>/plugins/repositories.toml`，`[[repo]] name/source`（未知字段拒绝）；名称 1–32 字符 `[A-Za-z0-9_-]`、首字符为字母或数字、区分大小写、重复拒绝；`source` 为 `https://` URL 或本地绝对 `index.toml` 路径。`repo add <NAME> <SOURCE>` 对本地目录规范化为 `<目录>/index.toml`、本地文件必须存在；HTTPS 仅校验 URL 并原样保存（不抓取）；同名已存在则拒绝，需先 `repo remove`；保存用临时文件 + rename 原子写。列表缺失=空；存在但 TOML 损坏/条目非法 fail closed。**无缓存**：`repo refresh` / `search` / `install --repo` 每次重新读取本地索引或把 HTTPS 索引下载到临时文件（用完即删）。**CLI**：① `noh plugin install <FILE_OR_ID> [--repo NAME]`：无 `--repo` 时参数含 `://` 即按 URL 处理（仅 https）、否则为本地 `.lfp`；`--repo` 时参数必须是插件 id（路径/URL 直接拒绝），按 `<config>/plugins/repositories.toml` 找仓库、加载索引、按 id 查条目并解析包位置，先打印 `repo      <name> <source>`、`entry     <id> <version>  <解析后位置>`，远端包再打印 `download  <url> (N bytes)`，随后有索引 sha 时打印 `sha256    <hex> (matches repository index)`、无则 `warning   the repository index lists no sha256 for <id>; the package's own checksums and signature are still verified`；索引 sha 不匹配在 verify/unpack 前 `refused`（`… does not match the sha256 recorded in the index: expected …, got …; nothing was installed`）。之后与本地安装完全相同的 `package`/`plugin`/`checksums`/`signature`/warning/`installed`/`registered`/`recorded` 流程，`--require-signature`/`--trusted-key` 同样生效；登记表 `source` 记录解析后的包位置（本地条目=绝对路径，远端/绝对 HTTPS 条目=请求的 URL，不是最终重定向 URL；`--repo` 的索引 URL 不写入 source）。未知仓库/条目、缺失本地包、下载失败/篡改/校验失败均 `refused` exit 1 且不安装、不留临时文件。② `noh plugin update [<ID>] [--from FILE_OR_URL] [--check] [--require-signature] [--trusted-key PUB]...`：无 `--check` 时 `<ID>` 必填；`--from` 为本地 `.lfp` 或 `https://` URL（非 https scheme 在运行 curl 前 `refused`）；省略 `--from` 时用登记 `source` 去掉 `settings:` 前缀——本地路径（必须存在）或 `https://` URL（每次重新下载）。远端候选先打印 `download  <url> (N bytes)`，之后 `package  <URL 或绝对路径>` 与正常校验/版本比较；`--from <https URL>` 成功更新后新 `source` 记录该 URL，`--from <本地>` 记录绝对路径，`previous.source` 保留被替换版本的旧来源；相等版本仍会下载/校验后打印 `up to date <id> <ver> (nothing changed)` exit 0，更旧/错 id/篡改/签名不合格/下载失败 `refused` exit 1 且不写盘。③ `noh plugin update --check`：可对全部托管插件（省略 id）或指定 `<ID>`；`--from` 只能与 `<ID>` 同用（`--from --check` 无 id 直接 `refused`）；按 `update` 同规解析候选并校验 checksums/签名/信任（`--require-signature`、`--trusted-key` 生效），要求包 id 与已装 id 一致；版本更高→`check     <id> <installed> -> <available>  update available`，相等或更旧→`check     <id> <installed>  up to date`（不降级），失败→`check     <id> <installed>  cannot check: <原因>`；末尾汇总 `checked   N managed plugin(s): U update available(s), X up to date, Y failed`（1 用单数，0/≥2 用复数；空登记表先打印 `check     (no managed plugins)` 再 `checked   0 managed plugins: 0 updates available, 0 up to date, 0 failed`）。全部选中插件都检查成功即 exit 0（即使有可用更新），任一失败 exit 1；未知 id、损坏登记表/信任库、`--from` 无 id 是 `refused` exit 1。`--check` 不写配置/安装目录、不调用 `save`、临时下载逐个丢弃；**不打印 `download`/`package`/`signature` 行、只比较版本**，也不做仓库索引 sha 校验；`--check` 下的 `--plugins-file` 仅为对称接受但不读取。④ `noh plugin repo add <NAME> <SOURCE>` / `repo list` / `repo remove <NAME>` / `repo refresh [NAME]`：`add` 输出 `added     repository <name> -> <source>` 与 `file      <repositories.toml>`；`list` 输出 `file`/`count` 及每条 `repo      <name>  <source>`（空则 `repos     (none)`，缺失列表不创建文件）；`remove` 输出 `removed   repository <name> (<source>)` 与 `file`；`refresh` 逐个加载并校验索引（含每条 `url` 可解析），成功 `repo      <name>  N entry|entries  <source>`，失败 `error     repo <name>: <reason>`，全部成功 exit 0、任一失败 exit 1；无仓库时 `refresh` 打印 `repos     (none)` exit 0，未知名称 `refused` exit 1；不改写仓库列表、不缓存、不安装。⑤ `noh plugin search [QUERY] [--repo NAME]`：未配置仓库 `refused` exit 1；未知 `--repo` `refused` exit 1；查询按空白分词，所有词都必须在 `id`/`name`/`description` 拼接文本中大小写不敏感地出现（无查询=全部）；每个加载成功的仓库先打印 `repo      <name>  <source>`，随后每条匹配 `plugin    <id> <version>  <显示名>  [<description>]  (repo <name>)`（description 空则省略该段）；加载失败的仓库打印 `error     repo <name>: <reason>` 并跳过；无匹配在至少一个仓库加载成功时打印 `plugins   (no matches)` exit 0；只要至少一个所选仓库加载成功即 exit 0（即使其他仓库失败或无匹配），全部所选仓库失败（或没有仓库可加载）exit 1；不写配置/不缓存，HTTPS 索引每次抓取到临时文件后删除。**测试/检查**：`cargo test -p nohrs-plugin-package` **49 passed + 1 ignored**（`fetch.rs` 12 项 + 手动真实 HTTPS 1 项 ignored、`repository.rs` 10 项 + 既有 27；另有 11 integration 通过；`p5a2-package-test.out`、`p5a2-real-https.out`）；`nohrs-cli` lib **120**（新增参数解析）、`plugin_wasm` 9、`plugin_package` 5、`plugin_dist` 14、新增 `tests/plugin_remote.rs` **14**（假 curl shim + 本地 HTTPS 替身：非 https/坏 URL 不运行 curl；HTTPS 安装/下载行/记录 URL source；篡改/404/缺 curl/签名与 `--trusted-key`/`--require-signature`；记录 URL 更新、`--from` URL/本地、`source`/`previous` 保留、等/旧版本；`--check` 全量/单个/本地/URL/`--from`/签名要求/失败/空登记表/不写盘/无临时残留；repo add/list/remove 校验与原子写、坏列表拒绝、refresh/search 过滤与每仓错误/退出码、本地与 HTTPS 索引安装、索引 sha 匹配/不匹配/缺失、`--repo` 拒绝路径；`repo_root` 等）——`p5a2-cli-test.out`；`target/verify/p5a2-cli.out` 为本地仓库端到端记录（`repo add/list/refresh/search` → `install --repo`（含 sha 匹配命中与缺失 warning）→ `list` → `update --check`（up to date／`update available`）→ `update linecount`（用记录来源）→ `--check linecount` → `repo remove` → 无仓库 `search` 拒绝；临时目录最终无残留）；`clippy -p nohrs-plugin-package --all-targets -- -D warnings`、`clippy -p nohrs-cli --lib --tests -- -D warnings` 干净、`cargo fmt --all -- --check` 干净（`p5a2-clippy-package.out`、`p5a2-clippy-cli.out`、`p5a2-fmt.out`）。**限制/未做**：依赖系统 `curl`（TLS 证书校验/CA、重定向、`--max-time`/`--max-filesize` 都由 curl 负责；无代理/认证/自定义 CA/重试/独立超时或大小 CLI 开关，仅 `NOHRS_CURL` 可换程序）；重定向必须仍是 HTTPS；登记的 `source` 是**请求的 URL**而非最终跳转地址；无索引缓存，每次 `search`/`refresh`/`install --repo` 都重新下载索引；索引不签名、不受信任（`sha256` 仅一致性检查，不能证明索引可信；包的 checksums/签名仍校验）；无 GitHub release/仓库发现、无 `user/repo`/git clone/zip 安装、无 semver 范围/预发布解析、无后台自动更新/通知、无降级、无多仓库回退（`install --repo` 必须指定仓库）；`--check` 只有手动触发、只比较版本不显示签名状态、不读取仓库索引、不自动执行更新；Settings UI 仍不提供仓库/检查/更新；本轮**未重建 release**（仅 CLI/package；真实 app 仍为 pid 25412、sha256 `2cc69453efd9…`，无新真机验证）。

> 2026-12-22 P5-a-3（**Settings 管理 UI：已安装 WASM 插件的元数据 / 更新 / 回滚 / 卸载**）：`crates/nohrs-plugin-package/src/managed.rs`（新，~1300 行含测试；从 CLI 逻辑抽出、CLI 侧暂保留并行实现）：`compare_versions`、`same_location`、`check_inside_install_root`、`ensure_recorded_dir`、`verify_rollback_backup`、`update_installed`（`UpdateOutcome{registry, record, previous_version, new_version, warnings}`）、`rollback_installed`（`RollbackOutcome{registry, record, from_version, to_version, warnings}`）、`RemovedManagedDirs`/`remove_managed_dirs`（begin/restore/finish 可撤销卸载移动）；`package.rs` 仅把 `rename_with_retry` 改 `pub(crate)`。`crates/nohrs-pages/src/settings/plugins.rs`（+~1690 行）：`Action::{UninstallWasm, RollbackWasm, UpdateWasm}`；`State` 增 `managed: InstalledRegistry`、`managed_trouble`、`rollback_ready: HashSet<String>`、`managed_busy: Vec<String>`、`confirm_uninstall`；`load()` 同时读 `plugins.toml` + `<config>/plugins/wasm/installed.toml` 并校验 `.prev` 备份；`install_managed_package` 返回 `ManagedInstallOutcome{package, registry}` 使卡片安装后立即显示托管信息；同一时间只允许一个托管操作，忙时禁用 WASM 卡片控件。**卡片展示**：托管行第二行 `版本 2.0.0 · 来源：<path or https URL> · 受信任的签名：BoBO（46e545dd00b1808e） · 上一版本：1.0.0`；`settings:<abs>` 前缀显示为本地路径；未受信任→`⚠ 不受信任的签名：<short fp>`、仅校验和→`⚠ 未签名（仅校验和）`、旧包→`⚠ 未签名（旧版包）`；仅当 `<id>.prev` 通过校验才显示上一版本与 `回滚`；未托管开发行显示 `未托管（开发）`；仅在登记表存在而无 `[[wasm]]` 的残留显示虚拟行 `<path> · 未在 plugins.toml 中登记` + 操作；登记表损坏显示 `无法读取已安装插件登记表：{error}` 且 dev 行仍可列。**新按钮**（既有 停用/启用、查看字段、移除 之后）：`更新…`、`回滚`（仅备份有效时）、`卸载`。**卸载**：沿用既有两击确认（首击变 `确认?`，状态 `再次单击以确认`），仅托管；校验规范化路径在 `<install root>/<id>` 内；先把 `<id>`/`<id>.prev` 移到 root 内隐藏 trash，原子改写 `plugins.toml` 仅移除匹配条目、删登记项，失败恢复目录与旧配置；成功后删 trash；默认保留 `data/<id>`、`cache/<id>`（UI 不做 purge）。**回滚**：同 CLI 校验备份目录/id/版本/`dist/<id>.wasm`；当前移开、备份换回、清 `previous` 并恢复旧 source/sha/签名元数据；登记写入失败两者还原；单向（前滚用 `更新…`）。**更新**：文件选择器选本地 `.lfp`；从 `<config>/trusted-keys.toml` 载入信任（同安装），共享 `verify_package` 验 checksums+签名；拒绝错 id/相同（already up to date）/更旧/非点分数字版本/篡改/`[[wasm]]` 指向他处（均在任何写盘前）；在 root 内隐藏 `.update-<id>-<suffix>` staging、旧 `.prev` 移开、current→`<id>.prev`、staged→`<id>`、写登记（`previous` 保留旧元数据；新 `source = settings:<abs picked path>`）；登记失败撤销；成功后删旧备份；`plugins.toml` 不改（路径不变）。**成功后**：`wasm_content::invalidate()`、`wfx::invalidate_roots()`、`cx.refresh_windows()`；更新/回滚清理该行字段缓存并在启用时重跑 `wasm_read`；卸载清理。**状态文案**：`插件已更新：{id} {old} → {new}`、`插件已回滚：{id} {from} → {to}`、`插件已卸载：{id} {version}`，错误 `无法更新/回滚/卸载 {id}：{error}`；更新选择器标题 `选择用于更新 {id} 的 .lfp 包…`。**i18n**：+20 key（9 语言；共 **1243 keys**，`strings/extra.rs` 与 `docs/i18n.md` 已重生成；65 keys in plugins.rs 无遗漏；i18n check/generate/index --check 通过）。**测试**：`cargo test -p nohrs-plugin-package` → **55 passed + 1 ignored**（手动 HTTPS smoke）+ 11 integration（`managed` 新增版本排序、v1→v2 更新+回滚、二次更新替换备份、错 id/相同/更旧/非数字/篡改拒绝且盘不变、备份校验拒绝、remove/restore/finish 保留 data/cache）；`cargo test -p nohrs-pages --lib -- settings::plugins` **22 passed**（16 原 + 6 新：元数据/签名格式、托管路径分类、卸载事务+刷新+拒绝、更新/回滚+拒绝+刷新、GPUI 卡片行/登记损坏行、两击确认防误触）；CLI `120 + 14 + 5 + 14 + 9` 通过（CLI 未改）；core `i18n` 9；package all-targets / CLI lib+tests / pages lib clippy 干净；fmt `--all -- --check` 干净。**真机/UI（便携 debug profile `target/verify/p5a3-ui`，与真实 profile 隔离；测试后已停止）**：Settings → 插件 滚动到原生 WASM 插件卡片，`linecount 2.0.0` 行显示 `版本 2.0.0 · 来源：D:\…\pkgs\linecount-2.0.0.lfp · 受信任的签名：BoBO（46e545dd00b1808e） · 上一版本：1.0.0`，按钮 `更新…`/`回滚`/`卸载` 可见（`target/verify/p5a3-04-plugins-wasm.png`）；点击 `回滚` 后卡片变为 `版本 1.0.0 · 来源：…linecount-1.0.0.lfp · 受信任的签名：BoBO…`，`回滚` 消失、`上一版本` 消失（`p5a3-05-after-rollback.png`）；同时 CLI `noh plugin list --config-dir …/userdata` 显示 `linecount 1.0.0 enabled managed`、source v1.0.0、signature trusted "BoBO"、无 previous，`linecount.prev` 已移除（回滚真实生效）。**未完成真机**：UI `卸载` 两击确认/执行与 `更新…` 文件选择器流程（截图 `p5a3-06-confirm-uninstall.png` 仍显示未进入确认态，未继续；由 settings 6 项新测试 + CLI e2e 覆盖）；真实 profile 的 `.lfp` 安装仍待验证（便携 profile 与 CLI 覆盖）。**限制**：Settings 仅支持本地 `.lfp` 更新选择器，无 URL/仓库/`--check`/purge UI；回滚仅在页面加载/操作后计算就绪，外部删除 `.prev` 后需点击时才报错；CLI `package.rs` 与新 `managed.rs` 逻辑暂并存（可选 DRY 重构）；**release 部署与真机（P5-a-3）**：`cargo build -p nohrs --bin LumaFiles --release` **1m12s** → 部署 `D:\SoftDir\Luma`（备份 `LumaFiles.exe.bak-p5a3`；sha256 `ca870754e0d1…` 与 target/release 一致；真实 `plugins.toml` 不变）；真实 app（pid **2580**）运行正常。便携 release 克隆 profile（`target/verify/p5a3-ui`，已停 app）→ 设置 → 插件：`linecount 1.0.0` 行显示 `版本 1.0.0 · 来源：…linecount-1.0.0.lfp · 受信任的签名：BoBO（46e545dd00b1808e）` 与 `更新…`/`卸载` 按钮，`安装插件包 (.lfp)…` 按钮可见（`target/verify/p5a3-release-02-plugins.png`）——release 构建下托管元数据 UI 正常。**真机未完成**：点击 `安装插件包 (.lfp)…` 后自动化会话中未出现文件选择器窗口（未安装任何包；真实 profile 与便携 fixture 均未被安装动作改变），`卸载` 两击确认/执行与 `更新…` 选择器未在真机走通；这些路径由 settings 22 tests（含 6 新）与 CLI `plugin_dist`/`plugin_remote` 端到端覆盖。


> 2026-12-22 P5-b 评估（**TS/Python 模板与临时面板**，未开工，仅结论与依据）：本机工具链探测（2026-12-22）：Python **3.12.10**、Node **v24.14.0**、npm **11.15.0** 已装；`componentize-py`、`jco`、`componentize-js`、`cargo-component`、`wasm-tools` 均未安装。包生态可用（`pip index`/`npm view` 查询）：`componentize-py 0.26.0`（PyPI）；`@bytecodealliance/jco 1.44.0`（解包约 0.86 MB）；`@bytecodealliance/componentize-js 0.25.1`（解包约 **77.7 MB**）。**结论**：① TS 模板：Node/npm 已具备，增加 `componentize-js`+`jco` 开发依赖（~78 MB）与 npm 构建脚本，产出 wasm32-wasip2 组件；`noh plugin new --lang ts` 需生成 `package.json`/`tsconfig`/`src`、`build` 改为 `npm run build` 并把产物复制到 `dist/<id>.wasm`；WIT 共享方式与 Rust 模板相同；预计中等工作量（脚手架+构建检测+测试夹具，无宿主/WIT 改动）。② Python 模板：需 `pip install componentize-py`（PyPI 有 wheel，内置 wasmtime/组件化工具链），`new --lang python` 生成 `app.py`/`pyproject`/`build` 脚本，`build` 调 `componentize-py`；WIT 共享与 guest `with` 映射需按生成器要求验证；预计中等偏上（Python 绑定对 WIT 资源/blob/progress 的支持需逐一验证，watchdog/流式语义同样适用）。③ 临时面板类（compare/search、`FsLinksToLocalFiles`/`FsGetLocalName`、拖出资源管理器）：WIT 目前**没有** compare/search 运算符或本地路径映射接口；`use_in = quick_view` 已解析但应用无 quick-view 面板/内嵌渲染组件（现有 WASM viewer 渲染在独立窗口、F3 路径）。需先扩展 WIT 与应用 UI（输入/结果面板、比较对话框、路径映射安全边界），属于独立大切片，预计 ≥ 数个迭代，建议在 TS/Python 模板之前或之后单独立项。④ 建议顺序：**P5-b-1 TS 模板**（环境现成、风险低、可先 PoC）→ **P5-b-2 Python 模板** → **P5-b-3 quick_view/临时面板与拖出**（先补 WIT 与 UI 设计）。TS/Python 模板均不改变宿主/WIT（除可能补 guest 兼容性），因此不影响已交付的 P4.5/P5-a 安全边界（无网络/权限放宽）。真实产出需另开实现轮并做 `noh plugin new/build/test` 真机验证；本轮仅评估，未新增模板代码。


> 2026-12-22 P4.5/P5-a 总验收（目标收尾）：P4.5 加固（P4.5-a 看门狗、P4.5-b `.lfp` 校验/签名/信任库、P4.5-c 传输进度/暂停/取消、P4.5-d sockets 权限）与 P5-a 分发（P5-a-1 登记/list/uninstall/update/rollback、P5-a-2 HTTPS URL/仓库/search/`--check`、P5-a-3 Settings 管理 UI）均已提交推送并验证；P5-b 仅完成评估（TS/Python 模板与临时面板，见上段与 wasm-plugins §11）。最终已推送提交 `5482b98`；最新 release sha256 `ca870754e0d1…`、真实 app pid **2580**（备份 `.bak-p5a3`）。测试基线汇总：package 55 passed + 1 ignored 手动 HTTPS + 11 integration；host 76；CLI 120 lib + 9 plugin_wasm + 5 plugin_package + 14 plugin_dist + 14 plugin_remote；pages settings::plugins 22（另有 wfx 23、wasm_viewer 7、wasm_content 3 等既有基线）；core i18n 9（1243 keys × 9 语言）；package/host/CLI/pages clippy `-D warnings` 干净、fmt `--all -- --check` 干净。真机：便携 profile Settings 元数据/回滚已验证（`p5a3-04/05`）、release 下卡片显示已验证（`p5a3-release-02`）；**明确未做**：HTTP outgoing 与 UDP/监听、`set_attrs`/`set_times`/`execute(Properties)` UI、Settings `.lfp` 文件选择器/卸载两击/更新选择器的真实交互验证（自动化未走通，逻辑由 22 settings 单测与 CLI e2e 覆盖）、真实 profile `.lfp` 安装回归、CLI/managed DRY 重构、P5-b 模板与临时面板实现。以上作为 P5-b 及后续可选增量记录；本轮目标（P4.5 加固、P5-a 分发升级、P5-b 评估）验收完成。


## 11. 跨平台
- 整套 TC 兼容层只在 Windows 上可用：`tc/` 在所有平台编译（非 Windows 是拒绝一切的 stand-in），Windows 固有的 `engine` / `win` 模块放在 `#[cfg(windows)]` 下；其他平台的设置页不显示“添加 TC 插件”。
- WASM 原生插件全平台可用；它们的 `Surface` 一律是 `Rendered`。

---

## 12. 设置页“插件”（对应截图）

`SettingsSection` 新增 `Plugins`，排在 `Integrations` 之后，内容放在 `settings/plugins.rs`。

> 2026-12-19 实现进度：入口与内容插件（WDX）的最小管理已可用——`plugins.toml` 的 `[[content]]` 列表、`添加内容插件…`（选 .wdx64 或 PE 头为 x64 的 .wdx，原地引用）、启用/停用、`查看字段`（后台线程经桥接进程读取）、移除；`查看字段` 显示字段数与字段名。`Visualizador (WLX)` / `Sistema de arquivos (WFX)`、从 Total Commander 导入、安装插件包目前只是占位（分别等 P2、P3、P1）；列表的崩溃计数/禁用状态与列集等其余 P1 内容尚未接入设置页。

> 2026-12-19 P1 插件列：`[ui] plugin_columns = ["<plugin-id>:<Field Name>", …]` 让启用的内容插件字段成为文件列表的额外列（`explorer/plugin_column.rs`）。值经 `nohrs_plugins::host::ContentHost`（一插件一桥接，跨请求复用）在后台线程读取：可见行先快问；字段答 `Delayed`（如目录总大小）的行再慢问一次，慢问期间显示 `…`；空值显示空白，读不到显示 `-`。点击插件列头按该列排序（有数字的按数字，否则忽略大小写按文本；还没读到或读不到的排最后，值到达后自动重排；`FolderOrder` 的文件夹分组仍先生效；排序仅在当前文件夹生效，不写入文件夹视图记忆）。设置 → 插件里每个插件的字段变成开关芯片，写回 `ui.plugin_columns`，进入该页会自动读取每个插件的字段（不重开已禁用插件；手动「查看字段」才清除崩溃禁用状态）。仍是 P1 余项：自动/推荐列集、按插件字段搜索、重命名模板、per-field 单位选择、检测字符串过滤（`detect` 仍未解析使用）。

> 2026-12-20 P2-a WLX 桥接最小闭环：协议新增 `LoadViewer` / `ViewerOpen` / `ViewerClose`、`Payload::ViewerOpened { window, title }` 与 `BridgeError::NotAViewerPlugin` / `ViewerAnsiOnly`；`PROTO_VERSION` 1→2（协议不兼容变更：新宿主遇旧桥接会在握手时明确报版本不匹配，而不是等到未知调用；宿主与桥接一起构建、一起发布）。桥接进程新增 `wlx_sdk.rs`（按官方 `listplug.h` 2.13 写 `ListDefaultParamStruct` 等）与 `viewer.rs`：一个专用线程创建并持有**顶层框架窗** `LumaTcbridgeViewer`（`LumaFiles — <文件名>`），依次 `ListSetDefaultParams`、`ListGetDetectString`，收到打开命令后 `ListLoadW(框架窗, 文件, show_flags)`，泵该线程消息；`WM_SIZE` 把插件子窗铺满客户区，`WM_CLOSE` 经通道交回该线程调 `ListCloseWindow` 后再 `DestroyWindow` 框架窗；挂起/关闭超时后宿主可杀桥接。宿主新增 `TcViewerPlugin`（`open` / `detect_string` / `open_window(file, ViewOptions, owner)` / `close_window` / `plugin_state` / `pid` / `ping` / `kill_bridge` / `shutdown`）与 `viewer::ViewOptions` + `lcp_*` 常量（§3.3 的 `Viewer` / `ViewerSession` trait 未按原样落地：当前宿主 API 就是这两个类型，等 WASM 原生查看器进来时再抽 trait；`Surface::NativeChild` 也不再需要——窗口是桥接进程自己的顶层窗，宿主只传 owner）。目录会自动补尾 `\`（`DirSizeCalcCharts` 要求）。CLI 新增 `noh plugin view <wlx64> --file … --seconds N [--owner HWND] [--dark]`（`docs/cli.md` §8.1）。实测见 `docs/plugin-compat.md` 的 P2-a 表：`slister`（看 `manual.pdf`，1/292 页）与 `DirSizeCalcCharts`（看 `D:\BoBO\InputFlow`，目录大小条形图）真实渲染成功，截图 `target/verify/p2-slister.png`、`p2-dirsizecalc-charts.png`；× 关闭与 `--seconds` 到期关闭都正常、桥接进程随后退出；32 位 `Imagine.wlx` 与非查看器 `DirSizeCalc.wdx64` 被正确拒绝。**未做（P2-b / P2-c）**：F3/菜单接入、`N`/`P`、Esc、按 detect 选插件、`lcp_darkmode` 的实测、`ListLoadNextW` / `ListSearchTextW` / `ListSendCommand` 暴露、`ListGetPreviewBitmapW` 缩略图、查看器卡死隔离实测。

> 2026-12-20 P2-b（F3，实测见 `docs/plugin-compat.md`）：快捷键表新增 `Ver no visualizador`（id `view_in_viewer`，默认 `f3`）；`explorer/lister.rs` 实现 F3——无选中项时只弹通知 “Selecione um arquivo ou pasta para ver.”（不改状态栏：分栏底栏的状态位会被筛选框和计数挤成省略号）；有选中项时后台线程按 `[[viewer]]` 顺序求值 detect（新 `nohrs_plugins::detect`：EXT/SIZE/`[n]`/FIND/FINDI/FORCE/MULTIMEDIA/比较/`!`/`&`/`|`/括号，含单测；`MULTIMEDIA` 按官方恒真；非法字符串按空串=尝试所有文件并记 warn）、第一个匹配且 `ListLoadW` 成功的胜出，owner=主窗口、居中、`lcp_darkmode` 跟随主题；无匹配/都失败/配置读不了时回退 `LumaPreview.exe` 并以通知说明；胜出会话存进程级槽位，下一次 F3 先关旧窗口（桥接退出）。设置页新增 “Visualizador (WLX)” 组（列表、停用/启用、移除、`Adicionar plugin de visualizador…`，PE x64 检查、原地引用）；`plugins.toml` 新增 `[[viewer]]`（与 `[[content]]` 共用 id 命名空间）。debug 实测：选中 manual.pdf F3 → slister 窗口渲染第 1/292 页；选中 album 文件夹 F3 → DirSizeCalcCharts 条形图；选中 sample.png F3 → 插件不匹配/失败后回退 LumaPreview 显示图片；Alt+F4 关窗与主程序退出时桥接清理正常。**仍未做**：Lister 菜单栏与 `1`–`7` 模式、`N`/`P`/Esc/空格/Backspace/搜索/复制/全选/换行/适应窗口、`4` 回插件、手动 FORCE、`builtin_first`、缩略图与预览面板嵌入、非法 detect 的设置页标红、`lcp_darkmode` 实测、查看器卡死隔离实测。

> 2026-12-20 P2-c（TC Lister 壳子 + 菜单/键盘 + 事件通道 + 看门狗；实测见 `docs/plugin-compat.md`）：协议 v3。`Request::ViewerOpen` 增 `frame` / `icon` / `plugins`（`Vec<ViewerMenuEntry{id,label,current}>`）/ `labels`（`Box<ViewerLabels>`，21 个菜单与帮助文案，宿主用 `t!` 从 9 语言翻译表取；`translations.json` 从 1172 增至 1187 键）；`Event` 增 `ViewerCommand{command}` 与 `ViewerBounds{frame}`；`TcViewerPlugin::open_window` 第 4 参 `ViewerWindowSetup`，新增 `subscribe_events()`；`ViewerEvent::{Command, Bounds}`。桥接 `viewer.rs`：原生菜单栏（文件/编辑/选项/插件/编码/帮助；插件菜单列已启用插件并勾选当前项；无 `ListSearchTextW` 时查找置灰）、`WM_COMMAND` 与键盘统一到命令 id、`WH_KEYBOARD_LL` 钩子（仅前台属本进程时生效、查找窗/关于框/文本框让键；装不上退回消息泵）、Finder 弹窗（STATIC+EDIT，Enter→`ListSearchTextW(lcs_findfirst=1)`、Esc 取消）、`ListSendCommand`（`lc_copy=1` / `lc_newparams=2` / `lc_selectall=3`）、`ListSearchTextW` 导出探测、深色标题栏（DWM attr 20）、`Lister - [path]` 标题与默认 900×620 居中（`ViewerFrame` 记忆）、`ExtractIconExW` 宿主 exe 图标、隐藏创建到 `ListLoadW` 成功后才 `ShowWindow`（不闪白）、`WM_EXITSIZEMOVE`/打开后/关闭前上报 `ViewerBounds`。宿主 `lister.rs`：`OpenPlan`/`open_session`（force 跳过 detect；prefer 优先当前插件；`N/P/Space/Backspace` 走 `step_file` 循环、`Reload`/`CyclePlugin`/`SwitchPlugin`/`UseBuiltin` 走 watcher 串行重开或回退 `LumaPreview`；`LAST_FRAME` 本次会话记忆窗口位置大小；F3 的 `ListLoadW` 超时 8 秒 → `kill_bridge` 只杀桥接、下一个候选或内置预览接管）。测试夹具 `nohrs-tcbridge-fixture` 增 WLX 导出（`ListLoadW` 挂 120 秒、`ListGetDetectString` 空串；P2-d 起改为仅文件名含 `hang` 时挂起，并新增 `ListGetPreviewBitmapW`）用于卡死隔离与缩略图实测。**本轮未做/未实测**：查找弹窗未用真实导出 `ListSearchTextW` 的 WLX 实测（本机三个 WLX 均未导出）；`Ctrl+C/Ctrl+A/W/F` 只实现了接线，未做剪贴板与换行/适应窗口观感实测；`F2`/`F1` 帮助框、浅色主题未实测；`builtin_first`/`viewer_policy`、缩略图与预览面板嵌入、编码菜单切内置编码、`lcp_darkmodenative`、窗口位置跨 app 重启持久化。

> 2026-12-20 P2-d（查看器缩略图 `ListGetPreviewBitmapW` + 预览面板 `在查看器中打开 (F3)` 按钮；实测见 `docs/plugin-compat.md`）：协议 v4（`Loaded.preview_bitmap`、`ViewerThumbnail` → `Thumbnail`、`NoPreviewBitmap` / `NoThumbnail`）。桥接探测并调用 `ListGetPreviewBitmapW`，把 `HBITMAP` 读成顶向下 32 位 BGRA（base64 回传，补 alpha，删位图）；宿主 `TcViewerPlugin::preview_bitmap_supported()` / `thumbnail(file, w, h)`，超时只杀桥接。页面 `explorer/viewer_thumb.rs` 按插件 mtime 缓存 detect/能力探测，匹配后开 6 秒看门狗的短命桥接取图；`thumbnails.rs` 慢路径在 Shell 无图后调用（预览面板 / Quick Look / 网格自动受益；图标不走）。预览面板无内置预览分支新增按钮（i18n 1187→1188 键），点击走 `view_in_viewer`。夹具增 `ListGetPreviewBitmapW` 测试图，`ListLoadW` 改为仅文件名含 `hang` 时挂起。实测：`plugin-thumb.xyz` 的 Quick Look 显示夹具棋盘缩略图 + 按钮；点击按钮触发 F3 回退 `LumaPreview.exe`（`p2d-preview-quicklook.png`、`p2d-f3-button2.png`）。**未做/未测**：真实 WLX 均未导出缩略图函数；独立磁盘缓存/缓存键未接；缩略图函数挂起看门狗未单独注入；`use_in`、WebView2/Chromium WLX 未测。

> 2026-12-20 P3-a（WFX 桥接只读列目录 + CLI `noh plugin fs`；实测见 `docs/plugin-compat.md`）：协议 v5（`LoadFs`/`FsLoaded`/`FsList`/`FsEntries`、`NotAFileSystemPlugin`/`FileSystemAnsiOnly`）。`fs_sdk.rs` 按 `fsplugin.h` 2.1 翻译 `FsDefaultParamStruct`（272 字节，接口 2.10）与 `WIN32_FIND_DATAW`（592 字节，偏移有单测）；`fs.rs` 做 `FsInitW`（无界面占位回调）、`FsSetDefaultParams`、`FsGetDefRootName`、`FsFindFirstW/NextW/Close`（空目录=`INVALID_HANDLE_VALUE`+`ERROR_NO_MORE_FILES`、过滤 `.`/`..`、上限 10 万条、必 `FsFindClose`）；`bridge.rs` 增 `Option<FsPlugin>` 与 `LoadFs`/`FsList`；宿主 `TcFsPlugin::{open,root_name,list}`（`Kind::Fs`，超时只杀桥接）；`plugins.toml` 新增 `[[fs]]`；CLI `noh plugin fs`。实测：`Uninstaller64.wfx64` 根 170 条（中文正常）、`davplug.wfx64` 根 2 条；`\Quick connection` 无凭据界面挂起 30 秒被看门狗杀桥接；32 位 `envvar.wfx`、`DirSizeCalc.wdx64` 负例被拒。**P3 余项**：主界面接入（侧边栏/路径/浏览/图标/列/刷新）、传输与文件操作、`FsExecuteFileW`、凭据、`FsContent*`、`FsGetPreviewBitmapW`、后台传输、真实 WebDAV 服务器与 `tc-plugins`。

> 2026-12-20 P3-b（WFX 只读浏览接入主界面；实测见 `docs/plugin-compat.md`）：`explorer/wfx.rs` + `navigation.rs`（`read_folder_with_expand` 分流、`parent_location`）+ `view/sidebar.rs`（“插件”组，位于常用目录后、此电脑前）+ `view/header.rs`（`插件 > 根名 > …`）+ `places.rs`/`state.rs`（虚拟地点排除、tab 名“插件”）+ 防护（`lister.rs` F3 / `navigation.rs` Enter/双击通知、`preview.rs` 预览消息、`plugin_column.rs` 跳过 WDX 列；VCS/云/监视靠 `Path::is_dir()` 跳过）。根列表按应用运行缓存（首次渲染探测一次，短命桥接）；每次列目录后台线程 `TcFsPlugin::open`→`list`（20s 超时只杀桥接，无会话复用）。`FsEntry` → `FileEntryDto`（`attributes&0x10`、`size`、FILETIME→Unix 秒）；路径 `\\\` / `\\\根名[\子目录]`。夹具新增 WFX 导出（`LumaFixture`：`子目录`/`Deeper\leaf.txt`、`Empty Folder` 空目录、Unicode、`.`/`..`、未知路径 error 2）；CLI 结果 `p3b-fixture-cli.out`。debug 验证侧边栏两根本、点击进入、子目录 Enter、空目录、真实 `Uninstaller64` 170 条、F3 防护、Alt+Q 预览消息、Alt+Up 回根列表；release 真实 app 以 Ctrl+B 打开侧边栏，浏览 `Uninstaller64`（170 条、大小/修改时间列有值），F3 与预览按钮均为防护提示且不起查看器桥接。真实 `userdata/plugins.toml` 增 `[[fs]] uninstaller64 enabled=true`、`[[fs]] webdav enabled=false`；`config.toml` 仅 `sidebar_visible=false→true`；备份 `.bak-p3b`。**P3-b 余项**：打开/下载插件文件与预览、全部写操作（`FsPutFileW`/`FsRenMovFileW`/`FsDeleteFileW`/`FsMkDirW`/`FsRemoveDirW`）、`FsExecuteFileW`、凭据/连接 UI（`FsSetCryptCallbackW`）、`FsContent*`/`FsGetPreviewBitmapW`/后台传输/`FsDisconnectW`、设置页 `[[fs]]`、根列表刷新、会话复用、搜索/网格/空间图在插件路径的验证。

```text
插件
├─ 文件系统插件（WFX）  用来访问特殊的磁盘分区、外部设备或网络服务。        [配置]
├─ 查看器插件（WLX）    用来查看图像、电子表格、数据库等特殊格式的文件。    [配置]
├─ 内容插件（WDX）      用来显示文件信息，用于自定义列、文件搜索和重命名。  [配置]
└─ [从 Total Commander 导入…]   [安装插件包…]
```

点“配置”后进入该类插件的列表页：

| 列 | 说明 |
|---|---|
| 启用 | 复选框 |
| 名称 | 显示名；TC 插件取文件名，WASM 插件取 `plugin.toml` 里的 name |
| 类型 | `TC` / `原生` |
| 版本 | 取 DLL 的版本资源或 `plugin.toml` |
| 检测字符串 / 根名 | 可以编辑，解析失败时标红并显示原因 |
| 状态 | 正常 / 未启动 / 已崩溃 n 次 / 已禁用（原因） / 文件缺失 |

按钮：添加…、移除、上移、下移（调整优先级）、**插件设置**（见下文）、打开插件目录、查看日志。

“插件设置”按钮的行为：
- TC 文件系统插件：对插件根 `\` 调用 `FsExecuteFile` 的 `properties` 动作（TC 用户在网上邻居里对插件按 Alt+Enter 也是这个效果）。
- TC 查看器、内容插件：没有统一的设置入口。在 `tc_ini_dir` 下找 `<dll 文件名>.ini`，找到就用默认编辑器打开，找不到则按钮置灰并提示“该插件没有提供设置”。
- WASM 插件：如果插件导出了 `configure`，按它返回的表单描述绘制设置对话框。

> 2026-12-20 P3-c（设置页管理 `[[fs]]` + 字段 chips；实测见 `docs/plugin-compat.md`）：`settings/plugins.rs` 第三张卡改为“文件系统插件 (WFX)”（`Sistema de arquivos (WFX)`）：每行路径、根名（`root_name` 为空显示“Raiz: nome do plugin”）、字段读取状态/摘要（`Campos carregados (n): …`）、停用/启用、查看字段、移除；字段 chips 选中态复用 `plugin_columns` 与 `Action::Column`（过滤 FullText/空名），点击写回 `[ui] plugin_columns`；`添加 WFX 插件…` 走 PE x64 校验、`next_id`、`FsPlugin{root_name:"",enabled:true}`；添加/开关/移除成功后调用 `wfx::invalidate_roots()` + `cx.refresh_windows()`，侧边栏根与当前插件目录热刷新。`State` 增 `fs_readings/fs_reading`，字段在后台线程以一次性 `TcFsPlugin::open`+`content_fields()` 读取（禁用插件不自动探测，按钮可按需读；移除后丢弃迟到结果）；点击“查看字段”可重读。真实 app 设置页显示 `uninstaller64` 根名“插件自带的名称”、3 个字段、列 chips `Registry Key`/`Hotfix` 选中（对应追加的 `plugin_columns`）；`webdav` 禁用行保持可管理。i18n `locales/translations.json` 新增 13 键、总数 1206 keys × 9 语言，`i18n_generate/check/index` 与 `nohrs-core` i18n 测试通过。


---

## 13. 安全
- TC 原生插件是**完全信任的本机代码**，没有沙箱。首次启用时必须弹出提示：“此插件以原生代码运行，拥有与你相同的权限。只安装你信任来源的插件。”用户确认后，把文件的 SHA-256 记入 `plugins.toml`。**文件哈希变化后**（插件被更新或替换），下次加载前要求重新确认（提示强度见 §17 Q6）。
- 桥接进程与主进程同一权限运行，**不**提权。插件需要管理员权限时自己处理（大多数插件不需要）。
- 管道的访问控制和令牌按 §5.2 执行，防止其他进程冒充桥接进程注入回应。
- WASM 插件按 `docs/plugin-permissions.md` 执行。

---

## 14. 性能预算（release 构建，PR 中贴出中位数）

| 指标 | 门槛 |
|---|---|
| 桥接进程冷启动到握手完成 | ≤ 150 ms |
| 单次内容字段取值的 IPC 额外开销（插件本身耗时不计） | ≤ 0.5 ms |
| 1 000 行 × 3 个插件列，首屏可见的 40 行全部出值（插件本身很快的情况） | ≤ 100 ms |
| 插件文件系统列出 10 000 项的 IPC 额外开销 | ≤ 80 ms |
| 任意插件卡死时，LumaFiles 主窗口仍然可以操作 | 必须满足 |
| 前台线程上任何一次插件相关调用 | ≤ 4 ms（只允许入队和读缓存） |

---

## 15. 里程碑

| 阶段 | 内容 | 验收要点 |
|---|---|---|
| **P0 技术验证** | 桥接进程骨架、管道协议、握手、Job Object、崩溃后自动重启；加载一个真实的 64 位 WDX 并在命令行打印字段（新增 `noh plugin probe <dll>`）；Spike S1 延后到 P2 开工前（2026-12-19 记录，P0 只交付桥接进程/协议/CLI probe） | probe 能打印字段和值；杀掉桥接进程后自动重启；S1 的 a–e 项结论在 P2 开工前补上 |
| **P1 内容插件** | `nohrs-plugins` 的配置、注册表、检测字符串；TC 内容插件全套接入；列集；批量重命名占位符；搜索“插件”页；设置页的内容插件部分；从 TC 导入内容插件 | 至少 3 个真实 64 位 WDX 在列、重命名、搜索里都能用；延迟字段、按需字段的行为与 TC 一致 |
| **P1.5** | 修改字段值 | |
| **P2 查看器插件** | 查看器窗口（§9.1）、缩略图、设置页的查看器部分、导入查看器插件；预览面板嵌入（取决于 S1 结论） | 至少 3 个真实 WLX（含一个 WebView2 类插件）；`N` / `P` / 搜索 / 复制可用；插件卡死不影响主窗口 |
| **P3 文件系统插件** | 插件路径、侧边栏入口、浏览、复制进出、删除、新建、重命名、打开（三种结果）、凭据、插件列 | 至少 2 个真实 WFX（一个本地类，例如插件管理器；一个网络类，例如 SFTP） |
| **P3.5** | 后台传输、自定义图标、预览图 | |
| **P4 WASM 原生插件** | `nohrs-plugin-host` 加三个 world、Rust 模板、三个示例插件、`noh plugin new/build/dev` | 三个示例插件分别能作为列、查看器、文件系统使用 |
| **P5** | TS / Python 模板；临时面板类插件；拖出到 Windows 资源管理器；2.12 的比较和搜索运算符；`.lng` 字段名翻译 | |
| **P6 压缩包插件（WCX）** | Q5 确认列入路线图，**本期不做**。届时另写设计文档：对齐 TC 压缩包插件接口；与内置的 zip 浏览（`explorer/archive.rs`）合并为统一的“压缩包提供者”；同样放在桥接进程里运行，只支持 64 位 | 本文的各个 trait 不为 WCX 预留任何接口，避免空接口 |

**兼容性测试清单**（每个阶段选用其中对应类型的插件，结果写进 [`docs/plugin-compat.md`](./plugin-compat.md)，表格已建好）：
- 文件系统：tc-plugins（插件管理器，用它的 64 位版本，<https://github.com/naderi/tc-plugins>）。
- 查看器：AKFont（x64）；wlx-edge-viewer（用 64 位版本，Chromium 内核，<https://github.com/rg-software/wlx-edge-viewer>）；wlx-multidoc-viewer（<https://github.com/rg-software/wlx-multidoc-viewer>）；TorrentLister_WLX（WebView2，<https://github.com/mikinko/TorrentLister_WLX>）。
- 内容：SVNdetails（x64）；MSWord_WDX（<https://github.com/CoderX40/MSWord_WDX>）。
- 工具：WDX Test 64（<https://totalcmd.net/plugins/wdxtest64>），用来对照同一个 WDX 在 TC 中的取值结果。

---

## 16. 禁止事项与未决处理

- **禁止**在主进程里 `LoadLibrary` 任何第三方插件 DLL，哪怕只是为了读取版本信息（版本资源用 `GetFileVersionInfoW` 读取，它不执行 DLL 代码）。
- **禁止**在 gpui 前台线程上做任何管道读写、文件头读取或插件调用。
- **禁止**读写用户真实的 TC 配置文件（导入功能只读）。
- **禁止**凭记忆手写 TC SDK 的常量值和结构体布局（§5.3）。
- **禁止**为了兼容某个插件而在主进程中加入针对它的特殊处理；需要特殊处理的，写进桥接进程的 `quirks.rs`，并按插件文件名加 SHA-256 匹配。
- 桥接进程 crate 不得依赖 `nohrs-core` 及以上（§2.1）。
- 新增界面文案一律使用 `t!`，9 种语言补齐。
- 遇到本文没有规定的情况：选改动最小、行为最保守的做法，写进 PR 的“未决问题”，**不要**扩大改动范围。

---

## 17. 待 BoBO 确认

| # | 问题 | 结论 |
|---|---|---|
| Q1 | WASM 插件的公开包名：`lumafiles:plugin@0.2.0`，还是沿用 `nohrs:plugin` | 未确认，按默认：`lumafiles:plugin`（面向插件作者的是产品名；内部 crate 名不变） |
| Q2 | 打开文件时查看器的顺序 | ✅ **已确认：一律插件优先**，图片、PDF、音视频、3D 不例外（§9.4） |
| Q3 | 是否支持 32 位插件 | ✅ **已确认：只支持 64 位**。不构建 x86 桥接；32 位 DLL 拒绝加载并提示原因（§5.1） |
| Q4 | 是否支持只有 ANSI 函数的老插件 | ✅ 随 Q3 确定：**不支持**（§5.7） |
| Q5 | 压缩包插件（WCX） | ✅ **已确认：列为 P6**，本期不做（§15） |
| Q6 | TC 原生插件的安全提示时机 | 未确认，按默认：首次启用和哈希变化时都提示 |
| Q7 | 是否在 P1 就提供“从 Total Commander 导入” | 未确认，按默认：是。导入时遇到 32 位插件，列出来并标记“不支持（32 位）”，不导入 |
